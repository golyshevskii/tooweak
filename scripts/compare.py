"""
Compares two verdicts files of `tooweak check` mutation by mutation and prints a Markdown report.

Usage: `python scripts/compare.py OLD NEW`, where both are files that `TOOWEAK_VERDICTS` named, or
both are directories with the same `*.verdicts` files, matched by name. A saved stdout of a run next to
its verdicts file, `<name>.stdout`, adds the run's time as an indicative row.

Exit code: 1 when a transition blocks (noticed to missed, an answer lost, an executed mutation no
longer executed), 2 when an input is missing or has a repeated key or an unreadable line, or the
directories hold different runs, else 0.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

from bench import SUMMARY

LINE = re.compile(
    r"(?P<path>.+):(?P<line>\d+):(?P<column>\d+) (?P<rule>TWK\d{3}) "
    r"(?P<verdict>noticed(?: collect)?|missed|unexecuted|unknown (?:timeout|collect|unfinished|not-run|not-compiled))"
)
SECTIONS = ["Blocks", "Improvement", "Needs a human"]


class Unreadable(ValueError):
    """An input the report cannot trust."""


def read(path: Path, prefix: str = "") -> dict[tuple[str, int, int, str], str]:
    """Return the verdict of every mutation in the file `path`, by key."""
    verdicts: dict[tuple[str, int, int, str], str] = {}
    try:
        text = path.read_text(encoding="utf-8")
    except UnicodeDecodeError as error:
        raise Unreadable(f"{path}: not UTF-8: {error}") from error
    for number, line in enumerate(text.splitlines(), 1):
        match = LINE.fullmatch(line)
        if match is None:
            raise Unreadable(f"{path}: unreadable line {number}: {line}")
        key = (prefix + match["path"], int(match["line"]), int(match["column"]), match["rule"])
        if key in verdicts:
            raise Unreadable(f"{path}: repeated key {match['path']}:{key[1]}:{key[2]} {key[3]}")
        verdicts[key] = match["verdict"]
    return verdicts


def runs(path: Path) -> list[Path]:
    """Return the verdicts files `path` stands for."""
    return sorted(path.glob("*.verdicts")) if path.is_dir() else [path]


def load(path: Path) -> dict[tuple[str, int, int, str], str]:
    """Return the verdicts of a file, or of every `*.verdicts` file of a directory, by key."""
    if not path.is_dir():
        return read(path)
    verdicts: dict[tuple[str, int, int, str], str] = {}
    for file in runs(path):
        verdicts.update(read(file, f"{file.stem} "))
    return verdicts


def seconds(path: Path) -> str:
    """Return `total (baseline)` summed over the saved stdouts of the runs, or `-` without any."""
    found = [
        match
        for file in runs(path)
        if file.with_suffix(".stdout").is_file()
        for match in [SUMMARY.search(file.with_suffix(".stdout").read_text(encoding="utf-8"))]
        if match is not None
    ]
    if not found:
        return "-"
    total = sum(float(match["total"]) for match in found)
    baseline = sum(float(match["baseline"]) for match in found)
    return f"{total:.1f} ({baseline:.1f})"


def section(before: str | None, after: str | None) -> str | None:
    """Return the section of a transition, or None when the verdict stayed the same."""
    if before == after:
        return None
    if before is None or after is None or before == "unexecuted":
        return "Needs a human"
    if after == "unexecuted":
        return "Blocks"
    old, new = before.split()[0], after.split()[0]
    if new == "unknown" and old != "unknown" or (old, new) == ("noticed", "missed"):
        return "Blocks"
    if (old, new) == ("unknown", "noticed"):
        return "Improvement"
    return "Needs a human"


def totals(verdicts: dict[tuple[str, int, int, str], str]) -> str:
    """Return `noticed / missed / unknown / unexecuted` counts."""
    kinds = [verdict.split()[0] for verdict in verdicts.values()]
    return " / ".join(str(kinds.count(kind)) for kind in ("noticed", "missed", "unknown", "unexecuted"))


def label(key: tuple[str, int, int, str]) -> str:
    return f"{key[0]}:{key[1]}:{key[2]} {key[3]}"


def same_runs(old_path: Path, new_path: Path) -> None:
    """Raise `Unreadable` unless two files, or two directories with the same, nonempty set of runs, are given."""
    if old_path.is_dir() != new_path.is_dir():
        raise Unreadable(f"{old_path} and {new_path} must be two files or two directories")
    if not (old_path.is_dir() and new_path.is_dir()):
        return
    old, new = ({file.name for file in runs(path)} for path in (old_path, new_path))
    if not old:
        raise Unreadable(f"{old_path} has no *.verdicts file")
    missing = [(new_path, name) for name in sorted(old - new)] + [(old_path, name) for name in sorted(new - old)]
    if missing:
        raise Unreadable(f"{missing[0][0]} has no run {missing[0][1]}")


def report(old_path: Path, new_path: Path) -> tuple[str, bool]:
    """Return the Markdown report and whether a transition blocks."""
    same_runs(old_path, new_path)
    old, new = load(old_path), load(new_path)
    keys = sorted(old.keys() | new.keys())
    found: dict[str, list[str]] = {name: [] for name in SECTIONS}
    for key in keys:
        before, after = old.get(key), new.get(key)
        name = section(before, after)
        if name is None:
            continue
        if before is None:
            change = f"added, {after}"
        elif after is None:
            change = f"removed, was {before}"
        else:
            change = f"{before} -> {after}"
        found[name].append(f"- {label(key)}: {change}\n")
    missed = [key for key, verdict in old.items() if verdict == "missed"]
    kept = sum(new.get(key) == "missed" for key in missed)
    same = sum(old[key] == new.get(key) for key in old)
    text = (
        f"# tooweak before/after: {old_path.name} -> {new_path.name}, {len(keys)} mutants\n\n"
        "| | before | after |\n|---|---|---|\n"
        f"| noticed / missed / unknown / unexecuted | {totals(old)} | {totals(new)} |\n"
    )
    if (old_time := seconds(old_path)) != "-" or seconds(new_path) != "-":
        text += f"| total s (baseline s), indicative | {old_time} | {seconds(new_path)} |\n"
    text += (
        f"\nSame verdict: {same}. Findings kept: {kept}/{len(missed)}. "
        f"Added {len(new.keys() - old.keys())}, removed {len(old.keys() - new.keys())}.\n"
    )
    for name in SECTIONS:
        text += f"\n## {name} ({len(found[name])})\n" + ("\n" + "".join(found[name]) if found[name] else "")
    return text, bool(found["Blocks"])


def main() -> None:
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} OLD NEW", file=sys.stderr)
        sys.exit(2)
    try:
        text, blocks = report(Path(sys.argv[1]), Path(sys.argv[2]))
    except (Unreadable, OSError) as error:
        print(error, file=sys.stderr)
        sys.exit(2)
    sys.stdout.write(text)
    sys.exit(1 if blocks else 0)


if __name__ == "__main__":
    main()
