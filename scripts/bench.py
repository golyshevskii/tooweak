"""
Times `tooweak check` on generated pytest projects and prints a Markdown table, one row per load.

Every load has `MODULES` modules of `FUNCTIONS` small functions, five mutations each;
`docs/performance.md` says what each load stands for.

Usage: `python scripts/bench.py --tooweak target/release/tooweak [--jobs N]... [--load NAME]...
[--verdicts DIR]`. With `--verdicts`, every run saves its verdicts file and output in `DIR` as
`<load>-jobs<N>-<repeat>.verdicts`, `.stdout` and `.stderr`, and the script fails when the repeats of one load
wrote different verdicts. The script builds a virtual environment with uv once, with the pytest and
pytest-xdist versions the end-to-end tests pin.
"""

from __future__ import annotations

import argparse
import os
import re
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

MODULES = 6
FUNCTIONS = 4
PACKAGES = ["pytest==9.2.0", "pytest-xdist==3.9.0"]
LOADS = ["fast", "slow-start", "survivors", "xdist", "shared", "hot"]
# In the `times:` line of stderr or, up to 0.8.1, in the last line of stdout.
TIMES = re.compile(
    r"^(?:times: |checked \d+ mutations: .*; )baseline (?P<baseline>[\d.]+)s, (?P<mapped>\d+) mapped runs? (?:\(\d+ in fast mode\) )?(?P<mapped_time>[\d.]+)s, "
    r"(?P<confirmations>\d+) confirmation runs? (?P<confirmation_time>[\d.]+)s, total (?P<total>[\d.]+)s",
    re.MULTILINE,
)

KEYED = re.compile(r"(.+ TWK\d{3}) (.+)")

FUNCTION = """
def f{n}(a, b):
    if a < b:
        return a + b
    return a - b
"""

STRONG = """
def test_f{n}():
    assert f{n}(1, 2) == 3
    assert f{n}(2, 1) == 1
    assert f{n}(2, 2) == 0
"""

WEAK = """
def test_f{n}():
    f{n}(1, 2)
"""

SLOW_FIXTURE = """
import time

import pytest


@pytest.fixture(scope="session", autouse=True)
def service():
    time.sleep(0.5)
"""

SHARED = """
@pytest.mark.parametrize("k", range(5))
def test_slow_weak_f{n}(k):
    time.sleep(0.05)
    f{n}(1, 2)
    f{n}(2, 1)
"""

HOT = """
def helper(x):
    if x > 0:
        return x + 1
    return x - 1
"""

HOT_TESTS = """
import time

import pytest

from bench.hot import helper


@pytest.mark.parametrize("k", range(40))
def test_hot(k):
    time.sleep(0.05)
    helper(k)
    helper(-k)
"""

UNRELATED = """
import time

import pytest


@pytest.mark.parametrize("n", range(40))
def test_unrelated(n):
    time.sleep(0.05)
"""


def venv(cache: Path) -> Path:
    python = cache / "bin" / "python"
    if not (cache / "ready").exists():
        subprocess.run(["uv", "venv", "--seed", "--quiet", "--python", "3.13", str(cache)], check=True)
        subprocess.run([str(python), "-m", "pip", "install", "--quiet", *PACKAGES], check=True)
        (cache / "ready").write_text("")
    return python


def project(root: Path, load: str, python: Path) -> None:
    command = [str(python), "-m", "pytest", "-q"]
    if load == "xdist":
        command += ["-n", "2"]
    quoted = ", ".join(f'"{part}"' for part in command)
    (root / "pyproject.toml").write_text(
        '[project]\nname = "bench"\nversion = "0"\n\n[tool.pytest.ini_options]\npythonpath = ["src"]\n'
        f'testpaths = ["tests"]\n\n[tool.tooweak]\npytest = [{quoted}]\n'
    )
    package = root / "src" / "bench"
    tests = root / "tests"
    package.mkdir(parents=True)
    tests.mkdir()
    (package / "__init__.py").write_text("")
    (tests / "conftest.py").write_text(SLOW_FIXTURE if load in ("slow-start", "xdist") else "")
    if load == "survivors":
        (tests / "test_unrelated.py").write_text(UNRELATED)
    if load == "hot":
        (package / "hot.py").write_text(HOT)
        (tests / "test_hot.py").write_text(HOT_TESTS)
    for module in range(MODULES):
        numbers = range(module * FUNCTIONS, (module + 1) * FUNCTIONS)
        (package / f"m{module}.py").write_text("".join(FUNCTION.format(n=n) for n in numbers))
        imports = f"from bench.m{module} import {', '.join(f'f{n}' for n in numbers)}\n"
        bodies = "".join((WEAK if load == "survivors" and n % 2 else STRONG).format(n=n) for n in numbers)
        if load == "shared":
            imports = "import time\n\nimport pytest\n\n" + imports
            bodies = "".join(SHARED.format(n=n) for n in numbers) + bodies
        (tests / f"test_m{module}.py").write_text(imports + bodies)


def measure(tooweak: Path, load: str, jobs: int, python: Path, verdicts: Path | None = None) -> dict[str, float]:
    """
    Run `tooweak check` on a fresh project of `load` and return its times and the counts of its verdicts.

    With `verdicts`, the path to keep the verdicts file at; stdout and stderr are saved next to it.
    """
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryDirectory() as own:
        root = Path(directory)
        project(root, load, python)
        path = verdicts or Path(own) / "verdicts"
        path.unlink(missing_ok=True)
        args = [str(tooweak), "check"] + (["--jobs", str(jobs)] if jobs > 1 else [])
        environment = {**os.environ, "TOOWEAK_VERDICTS": str(path)}
        done = subprocess.run(args, check=False, cwd=root, capture_output=True, text=True, env=environment)
        if verdicts is not None:
            verdicts.with_suffix(".stdout").write_text(done.stdout)
            verdicts.with_suffix(".stderr").write_text(done.stderr)
        if not path.is_file():
            sys.exit(f"{load}: {tooweak} wrote no verdicts file (exit {done.returncode}):\n{done.stderr}")
        kinds = [keyed(line)[1].split()[0] for line in path.read_text().splitlines()]
    match = TIMES.search(done.stderr) or TIMES.search(done.stdout)
    if match is None:
        sys.exit(f"{load}: no times (exit {done.returncode}):\n{done.stdout}\n{done.stderr}")
    counts = {kind: float(kinds.count(kind)) for kind in ("noticed", "missed")}
    checked = float(len(kinds) - kinds.count("unexecuted"))
    return {"checked": checked, **counts, **{key: float(value) for key, value in match.groupdict().items()}}


def keyed(line: str) -> tuple[str, str]:
    """Split a verdicts line into its key, `path:line:column RULE`, and its verdict."""
    match = KEYED.fullmatch(line)
    return (match[1], match[2]) if match else (line, "unreadable")


def mismatch(load: str, runs: list[str]) -> str | None:
    """Return where the verdicts files of the repeats of `load` first differ, or None."""
    verdicts = [dict(keyed(line) for line in run.splitlines()) for run in runs]
    for number, other in enumerate(verdicts[1:], 2):
        for key in sorted(verdicts[0].keys() | other.keys()):
            first, then = verdicts[0].get(key, "absent"), other.get(key, "absent")
            if first != then:
                return f"{load}: repeat {number} differs at {key}: {first} in repeat 1, {then} in repeat {number}"
    return None


def positive(text: str) -> int:
    number = int(text)
    if number < 1:
        raise argparse.ArgumentTypeError(f"{text} is not at least 1")
    return number


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[1])
    parser.add_argument("--tooweak", type=Path, required=True)
    parser.add_argument("--jobs", type=positive, action="append")
    parser.add_argument("--load", choices=LOADS, action="append")
    parser.add_argument("--repeat", type=positive, default=3)
    parser.add_argument("--cache", type=Path, default=Path(tempfile.gettempdir()) / "tooweak-bench-venv")
    parser.add_argument("--verdicts", type=Path)
    options = parser.parse_args()
    if options.verdicts is not None:
        options.verdicts.mkdir(parents=True, exist_ok=True)
    python = venv(options.cache.resolve())
    print(
        "| load | jobs | checked | noticed | missed | baseline s | mapped runs | mapped s | confirmations "
        "| confirmation s | total s | total / baseline |"
    )
    print("|---|---|---|---|---|---|---|---|---|---|---|---|")
    for load in options.load or LOADS:
        for jobs in options.jobs or [1]:
            files = [
                None
                if options.verdicts is None
                else options.verdicts.resolve() / f"{load}-jobs{jobs}-{repeat}.verdicts"
                for repeat in range(1, options.repeat + 1)
            ]
            runs = [measure(options.tooweak.resolve(), load, jobs, python, file) for file in files]
            if options.verdicts is not None:
                differs = mismatch(f"{load} --jobs {jobs}", [file.read_text() for file in files if file is not None])
                if differs is not None:
                    sys.exit(differs)
            median = {key: statistics.median(run[key] for run in runs) for key in runs[0]}
            print(
                f"| {load} | {jobs} | {median['checked']:.0f} | {median['noticed']:.0f} | {median['missed']:.0f} "
                f"| {median['baseline']:.1f} | {median['mapped']:.0f} | {median['mapped_time']:.1f} "
                f"| {median['confirmations']:.0f} | {median['confirmation_time']:.1f} | {median['total']:.1f} "
                f"| {median['total'] / median['baseline']:.0f}x |",
                flush=True,
            )


if __name__ == "__main__":
    main()
