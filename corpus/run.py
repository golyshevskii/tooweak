"""
Runs a Linux build of `tooweak` on a set of corpus records and saves the outcome of each.

Usage: `python corpus/run.py BINARY {reference,random,full} [--out DIR] [--no-repeat]`, BINARY as
`corpus/build.py` makes it. The commit of this checkout, which must be clean, chooses the random set.
Each record runs in its own container without a network, on a tree reset to its head and rid of caches:

    TOOWEAK_VERDICTS=... tooweak check --diff <base> --jobs 1

Five containers run at once. A set has `SET_LIMITS` seconds from the first start: at the limit the
runs still going are stopped and the set runs once more, failing only if it misses twice. A record
whose outcome or verdicts differ from `corpus/baseline/1` or `corpus/accepted` runs once more, into
`repeat/`, within the same limit.

Each record leaves `<name>.json`, `.verdicts`, `.findings` (key and fingerprint of each finding),
`.stdout` and `.stderr`; `run.json` sums up. Outcomes: `contentful` (a mutation checked and answered),
`empty` (none checked), `no answer` (exit 2), `stopped` (killed at the limit).

Exit code: 0 when the set fit its limit, 1 when it did not twice, 2 on an error.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

from boxes import HERE, IMAGE, LIMITS, OFFLINE, Failed, docker, hold, must
from prepare import key
from records import SETS, Invalid, Record, chosen, load, results

SET_LIMITS = {"reference": 120.0, "random": 600.0, "full": None}
AT_ONCE = 5
SUMMARY = re.compile(r"^checked (?P<checked>\d+) mutations: .* total (?P<total>[\d.]+)s$", re.MULTILINE)
FINDING = re.compile(
    r"^(?P<path>.+):(?P<line>\d+): (?P<rules>TWK\d{3}(?:, TWK\d{3})*) the tests passed with (?:this|each) change\n"
    r"  - (?P<before>.*)\n(?P<after>(?:  \+ .*\n)+)",
    re.MULTILINE,
)
SCRIPT = """
rm -rf /work/out && mkdir /work/out
cd /work/tree
test "$(cat /work/ready 2>/dev/null)" = "$3" || { echo "not prepared: run corpus/prepare.py" >&2; exit 97; }
find . -path ./.git -prune -o -type d \\( -name __pycache__ -o -name .pytest_cache -o -name .hypothesis -o -name .mypy_cache \\) \
  -prune -exec rm -rf {} + || { echo "cannot remove the caches of earlier runs" >&2; exit 98; }
{ git reset -q --hard "$2" && git clean -fdq && test "$(git rev-parse HEAD)" = "$2" \
  && changed=$(git status --porcelain) && test -z "$changed"; } || { echo "the tree differs from the head" >&2; exit 98; }
left=$(git ls-files --others --ignored --exclude-standard | grep -Ev '(^|/)_?version\\.py$')
test -z "$left" || { echo "ignored paths left in the tree:" $left >&2; exit 98; }
export PATH=/work/venv/bin:$PATH VIRTUAL_ENV=/work/venv
start=$(date +%s.%N)
code=0
TOOWEAK_VERDICTS=/work/out/verdicts tooweak check --diff "$1" --jobs 1 > /work/out/stdout 2> /work/out/stderr || code=$?
echo "$code $start $(date +%s.%N)" | awk '{printf "%d %.2f\\n", $1, $3 - $2}' > /work/out/exit
"""


class Dirty(Exception):
    """A checkout whose commit does not stand for its code."""


def commit(path: Path) -> str:
    """Return the commit of the checkout at `path`, or raise `Dirty` when files differ from it."""
    status = subprocess.run(
        ["git", "-C", str(path), "status", "--porcelain"], capture_output=True, text=True, check=True
    ).stdout
    if status.strip():
        changed = ", ".join(line[3:] for line in status.splitlines())
        raise Dirty(f"uncommitted changes in {path}: {changed}")
    return subprocess.run(
        ["git", "-C", str(path), "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()


def outcome(code: int | None, stdout: str, verdicts: bool = True) -> str:
    """Return the outcome of a run from its exit code, None when it was stopped, its stdout and its verdicts file."""
    if code is None:
        return "stopped"
    if code == 2:
        return "no answer"
    if not verdicts:
        raise ValueError(f"exit {code} without a verdicts file")
    if stdout.startswith("nothing to check:"):
        return "empty"
    match = SUMMARY.search(stdout)
    if match is None:
        raise ValueError(f"exit {code} and no summary line")
    return "contentful" if int(match["checked"]) else "empty"


def findings(stdout: str, verdicts: str) -> list[str]:
    """Return `<key> <fingerprint>` of each printed change, the fingerprint hashing its line before and after."""
    printed = [(match, match["after"][4:-1].split("\n  + ")) for match in FINDING.finditer(stdout)]
    count = sum(len(changes) for _, changes in printed)
    missed = [line.removesuffix(" missed") for line in verdicts.splitlines() if line.endswith(" missed")]
    if count != len(missed):
        raise ValueError(f"{count} changes printed, {len(missed)} missed in the verdicts")
    lines = []
    for match, changes in printed:
        found, missed = missed[: len(changes)], missed[len(changes) :]
        place = f"{match['path']}:{match['line']}"
        rules = ", ".join(dict.fromkeys(one.split()[1] for one in found))
        if {one.split()[0].rsplit(":", 1)[0] for one in found} != {place} or rules != match["rules"]:
            raise ValueError(f"the finding at {place} is not {', '.join(found)}")
        for one, after in zip(found, changes, strict=True):
            text = f"{match['before']}\n{after}".encode()
            lines.append(f"{one} {hashlib.sha256(text).hexdigest()[:12]}")
    return lines


def run_image(binary: Path) -> tuple[str, str, str]:
    """Return the image with `binary` as `tooweak`, the executable's SHA-256 and the version it prints."""
    data = binary.read_bytes()
    if not data.startswith(b"\x7fELF"):
        raise Failed(f"{binary} is not a Linux executable: build one with corpus/build.py")
    sha = hashlib.sha256(data).hexdigest()
    tag = f"{IMAGE}-run:{sha[:12]}"
    with tempfile.TemporaryDirectory() as context:
        shutil.copy(binary, Path(context) / "tooweak")
        (Path(context) / "Dockerfile").write_text(f"FROM {IMAGE}\nCOPY --chmod=755 tooweak /usr/local/bin/tooweak\n")
        must("build", "-q", "-t", tag, context)
    version = must("run", "--rm", *OFFLINE, tag, "tooweak", "--version").strip()
    return tag, sha, version


def start(record: Record, tag: str) -> str:
    """Start the run of one record and return its container."""
    name = f"corpus-run-{record.slug}-{uuid.uuid4().hex[:6]}"
    must(
        "run",
        "-d",
        "--name",
        name,
        *LIMITS,
        "--memory",
        "1400m",
        *OFFLINE,
        "-v",
        f"{record.volume}:/work",
        tag,
        "bash",
        "-uo",
        "pipefail",
        "-c",
        SCRIPT,
        "run",
        record.base,
        record.head,
        key(record),
    )
    return name


def finish(record: Record, name: str, stopped: bool, out: Path, binary: str) -> dict[str, object]:
    """Save what the run of one record left and remove its container."""
    with tempfile.TemporaryDirectory() as scratch:
        copied = docker("cp", f"{name}:/work/out", scratch).returncode == 0
        files = {
            item: (Path(scratch) / "out" / item).read_text(encoding="utf-8", errors="replace")
            for item in ("exit", "stdout", "stderr", "verdicts")
            if copied and (Path(scratch) / "out" / item).is_file()
        }
    logs = docker("logs", name)
    status = docker("inspect", "-f", "{{.State.ExitCode}}", name).stdout.strip()
    docker("rm", "-f", name)
    if not stopped and (status != "0" or "exit" not in files):
        raise Failed(f"{record.repository}: the run failed with {status}: {logs.stderr.strip()[-600:]}")
    code, seconds = None, None
    if not stopped:
        code, seconds = int(files["exit"].split()[0]), float(files["exit"].split()[1])
    try:
        result = outcome(code, files.get("stdout", ""), "verdicts" in files)
    except ValueError as error:
        raise Failed(f"{record.repository}: {error}") from error
    result = save(record, out, result, code, seconds, binary, "verdicts" in files)
    for item in ("stdout", "stderr", "verdicts"):
        if item in files:
            (out / f"{record.slug}.{item}").write_text(files[item], encoding="utf-8")
    if "verdicts" in files and not stopped:
        found = findings(files.get("stdout", ""), files["verdicts"])
        (out / f"{record.slug}.findings").write_text("".join(f"{line}\n" for line in found), encoding="utf-8")
    return result


def save(
    record: Record, out: Path, result: str, code: int | None, seconds: float | None, binary: str, verdicts: bool
) -> dict[str, object]:
    """Write and return `<name>.json` of one record."""
    saved = {
        "repository": record.repository,
        "outcome": result,
        "exit": code,
        "seconds": seconds,
        "binary": binary,
        "verdicts": verdicts,
    }
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{record.slug}.json").write_text(json.dumps(saved, indent=1) + "\n", encoding="utf-8")
    return saved


def attempt(records: list[Record], tag: str, binary: str, out: Path, limit: float | None) -> tuple[float, bool]:
    """Run the records, `AT_ONCE` at a time; return the seconds from the first start and whether the limit hit."""
    waiting, running = list(records), {}
    began = time.monotonic()
    over = False
    try:
        while waiting or running:
            while waiting and len(running) < AT_ONCE and not over:
                record = waiting.pop(0)
                running[start(record, tag)] = record
            time.sleep(0.5)
            over = limit is not None and time.monotonic() - began > limit
            for name, record in list(running.items()):
                inspected = docker("inspect", "-f", "{{.State.Running}}", name)
                state = inspected.stdout.strip()
                if inspected.returncode != 0 or state not in ("true", "false"):
                    raise Failed(f"{record.repository}: {inspected.stderr.strip() or state}")
                if state == "false" or over:
                    if over and state != "false":
                        docker("kill", name)
                    del running[name]
                    finish(record, name, over and state != "false", out, binary)
            if over:
                for record in waiting:
                    save(record, out, "stopped", None, None, binary, False)
                waiting = []
    finally:
        for name in running:
            docker("rm", "-f", name)
    return time.monotonic() - began, over


def differs(record: Record, out: Path, others: list[Path]) -> bool:
    """Whether a record's outcome or verdicts differ from those in any of the directories `others`."""

    def read(directory: Path, suffix: str) -> str | None:
        path = results(directory) / f"{record.slug}.{suffix}"
        return path.read_text(encoding="utf-8") if path.is_file() else None

    new = json.loads(read(out, "json") or "{}")
    return any(
        new.get("outcome") != json.loads(read(other, "json") or "{}").get("outcome")
        or read(out, "verdicts") != read(other, "verdicts")
        for other in others
    )


def confirm(
    records: list[Record],
    tag: str,
    binary: str,
    out: Path,
    used: Path,
    limit: float | None,
    others: list[Path],
    over: bool,
) -> list[Record]:
    """Run once more, within `limit`, the records that differ from `others`; none after a set missed its limit."""
    if over:
        return []
    repeated = [record for record in records if differs(record, used, others)]
    if repeated:
        attempt(repeated, tag, binary, out / "repeat", limit)
    return repeated


def main() -> None:
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    parser = argparse.ArgumentParser(description="Run a tooweak build on a set of corpus records.")
    parser.add_argument("binary", type=Path, help="a Linux tooweak executable, as corpus/build.py makes")
    parser.add_argument("set", choices=SETS)
    parser.add_argument("--out", type=Path, help="where to save the results, corpus/out/<time> by default")
    parser.add_argument(
        "--no-repeat", action="store_true", help="do not repeat the records that differ from the baseline"
    )
    options = parser.parse_args()
    try:
        held = hold()  # noqa: F841 -- kept open until the process exits
        records = load()
        source = commit(HERE.parent) if options.set == "random" else ""
        chosen_records = chosen(records, options.set, source)
        out = options.out or HERE / "out" / time.strftime("%Y%m%d-%H%M%S")
        if out.exists() and any(out.iterdir()):
            raise Failed(f"{out} is not empty")
        tag, sha, version = run_image(options.binary)
        limit = SET_LIMITS[options.set]
        attempts: list[dict[str, float | bool]] = []
        for number in ("1", "2"):
            seconds, over = attempt(chosen_records, tag, sha, out / number, limit)
            attempts.append({"seconds": round(seconds, 1), "over": over})
            print(f"attempt {number}: {seconds:.1f} s{' (over the limit)' if over else ''}", flush=True)
            if not over:
                break
        used = out / str(len(attempts))
        others = [path for path in (HERE / "baseline" / "1", HERE / "accepted") if path.is_dir()]
        repeated = []
        if others and not options.no_repeat:
            repeated = confirm(chosen_records, tag, sha, out, used, limit, others, bool(attempts[-1]["over"]))
        summary = {
            "set": options.set,
            "binary": sha,
            "version": version,
            "commit": source,
            "limit": limit,
            "attempts": attempts,
            "used": used.name,
            "records": [record.repository for record in chosen_records],
            "repeated": [record.repository for record in repeated],
        }
        (out / "run.json").write_text(json.dumps(summary, indent=1) + "\n", encoding="utf-8")
    except (Invalid, Dirty, Failed, ValueError, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        sys.exit(2)
    for repository in chosen_records:
        result = json.loads((used / f"{repository.slug}.json").read_text(encoding="utf-8"))
        print(f"{repository.repository}: {result['outcome']}, {result['seconds']} s")
    print(f"saved in {out}")
    if attempts[-1]["over"]:
        print(f"over the limit of {limit:.0f} s twice", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
