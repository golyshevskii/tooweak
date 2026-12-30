"""
Reports a run of `corpus/run.py` against the baseline, and the baseline's own metrics.

- `python corpus/report.py RUN` prints a Markdown report of the run against `corpus/baseline/1`
  and `corpus/accepted`, when it exists. Exit code 2 when a record is missing from the run or a
  baseline run, 1 when a confirmed transition blocks. A transition counts only when the repeat shows
  it too; a mutation whose verdict differed between the baseline runs is shown apart.
- `python corpus/report.py RUN RUN RUN RUN...` prints the stability of four or more runs of one build.
- `python corpus/report.py baseline` writes `corpus/baseline/metrics.md` and `unstable.txt` from the
  two baseline runs `1` and `2`.

`corpus/README.md` says what blocks and what `explanations.txt` and `labels.txt` are for. A label is
`<repository> <path:line:column> <rule> <fingerprint> <useful|noise|equivalent>`.
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import math
import sys
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.append(str(HERE.parent / "scripts"))

from compare import label, read, section
from records import Invalid, load, results, slug

SECTIONS = ("Blocks", "Explained", "Improvements", "Unconfirmed", "Unstable in the baseline", "Needs a human")
KINDS = ("noticed", "missed", "unknown", "unexecuted")
REASONS = ("collect", "unfinished", "not-run", "timeout", "not-compiled")


@dataclass
class Side:
    """What one run left for one record."""

    outcome: str | None = None
    seconds: float | None = None
    verdicts: dict[str, str] | None = None
    findings: dict[str, str] = field(default_factory=dict)
    binary: str | None = None

    def counts(self) -> list[int]:
        kinds = [verdict.split()[0] for verdict in (self.verdicts or {}).values()]
        return [kinds.count(kind) for kind in KINDS]

    def measures(self) -> list[int]:
        """Return the mutations without an answer by reason in `REASONS` order, then those noticed by a collect error."""
        verdicts = list((self.verdicts or {}).values())
        return [verdicts.count(f"unknown {reason}") for reason in REASONS] + [verdicts.count("noticed collect")]


def side(directory: Path | None, repository: str) -> Side | None:
    if directory is None or not (results(directory) / f"{slug(repository)}.json").is_file():
        return None
    base = results(directory) / slug(repository)
    item = json.loads(base.with_suffix(".json").read_text(encoding="utf-8"))
    if item["verdicts"] and not base.with_suffix(".verdicts").is_file():
        raise FileNotFoundError(f"{repository}: no verdicts in {results(directory)}")
    verdicts = None
    if base.with_suffix(".verdicts").is_file():
        verdicts = {label(key): verdict for key, verdict in read(base.with_suffix(".verdicts")).items()}
    findings = {}
    if base.with_suffix(".findings").is_file():
        for line in base.with_suffix(".findings").read_text(encoding="utf-8").splitlines():
            place, rule, fingerprint = line.split()
            findings[f"{place} {rule}"] = fingerprint
    if verdicts is not None and set(findings) != {key for key, verdict in verdicts.items() if verdict == "missed"}:
        raise ValueError(f"{repository}: the findings are not the missed verdicts in {results(directory)}")
    return Side(item["outcome"], item["seconds"], verdicts, findings, item["binary"])


def lines(path: Path) -> list[list[str]]:
    if not path.is_file():
        return []
    return [line.split() for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def useful(repository: str, key: str, fingerprint: str | None, labels: list[list[str]]) -> str | None:
    for item in labels:
        if item[0] == repository and f"{item[1]} {item[2]}" == key and item[3] == fingerprint:
            return item[4]
    return None


def unstable(baseline: Path, repository: str) -> dict[str, tuple[str, str]]:
    """Return the mutations whose verdicts differ between the two baseline runs, with both verdicts."""
    first, second = side(baseline / "1", repository), side(baseline / "2", repository)
    if first is None or second is None or first.verdicts is None or second.verdicts is None:
        return {}
    keys = sorted(first.verdicts.keys() | second.verdicts.keys())
    return {
        key: (first.verdicts.get(key, "gone"), second.verdicts.get(key, "gone"))
        for key in keys
        if first.verdicts.get(key) != second.verdicts.get(key)
    }


def kind(before: str | None, after: str | None) -> str | None:
    if before == after:
        return None
    if after is None:
        return "Blocks"
    if before is None:
        return "Needs a human"
    return (section(before, after) or "Needs a human").replace("Improvement", "Improvements")


def against(
    old_dir: Path,
    run: Path,
    used: Path,
    repositories: list[str],
    shaky: dict[str, set[str]],
    labels: list[list[str]],
    explanations: list[list[str]],
) -> dict[str, list[str]]:
    """Return the lines of each section for the run against the record files in `old_dir`."""
    found: dict[str, list[str]] = {name: [] for name in SECTIONS}
    explained: dict[tuple[str, ...], list[int]] = {}
    for repository in repositories:
        old, new, repeat = side(old_dir, repository), side(used, repository), side(run / "repeat", repository)
        if new is None:
            continue
        if old is None:
            found["Needs a human"].append(f"- {repository}: not in the accepted build\n")
            continue
        changes: list[tuple[str, str | None, str | None, str | None, str | None]] = []
        if (old.outcome if old else None) != new.outcome:
            before = old.outcome if old else "absent"
            name = (
                "Blocks"
                if before == "contentful"
                else "Improvements"
                if new.outcome == "contentful"
                else "Needs a human"
            )
            changes.append((name, None, before, new.outcome, repeat.outcome if repeat else None))
        if old.verdicts is not None and new.outcome != "stopped":
            new_verdicts = new.verdicts or {}
            for key in sorted(old.verdicts.keys() | new_verdicts.keys()):
                before, after = old.verdicts.get(key), new_verdicts.get(key)
                name = kind(before, after)
                if name is not None:
                    stopped = repeat is None or repeat.outcome == "stopped"
                    again = "-" if stopped else (repeat.verdicts or {}).get(key)
                    changes.append((name, key, before, after, again))
        for name, key, before, after, again in changes:
            where = f"{repository} {key}" if key else repository
            text = f"- {where}: {before or 'absent'} -> {after or 'gone'}"
            if key in shaky.get(repository, set()):
                found["Unstable in the baseline"].append(text + "\n")
            elif repeat is None or again == "-":
                found["Unconfirmed"].append(text + ", not repeated\n")
            elif again != after:
                found["Unconfirmed"].append(text + f", the repeat gave {again or 'gone'}\n")
            elif name == "Blocks" and (match := explanation(repository, key, explanations)) is not None:
                lost = (
                    useful(repository, key, old.findings.get(key) if old else None, labels) == "useful"
                    if key and before == "missed"
                    else False
                )
                counts = explained.setdefault(tuple(match), [0, 0])
                counts[0] += 1
                counts[1] += lost
            else:
                found[name].append(text + "\n")
    for match, (count, lost) in explained.items():
        found["Explained"].append(
            f"- {match[0]} {match[1]} {match[2]}: {count} mutations, {lost} useful findings lost: {' '.join(match[3:])}\n"
        )
    return found


def explanation(repository: str, key: str | None, explanations: list[list[str]]) -> list[str] | None:
    """Return the first explanation that covers a blocked mutation, or a whole record when `key` is None."""
    path, rule = (key.split()[0].rsplit(":", 2)[0], key.split()[1]) if key else ("*", "*")
    for item in explanations:
        if fnmatch.fnmatch(repository, item[0]) and fnmatch.fnmatch(path, item[1]) and fnmatch.fnmatch(rule, item[2]):
            return item
    return None


def share(part: int, whole: int) -> str:
    return f"{part}/{whole}"


def pair(old: object, new: object) -> str:
    return str(new) if old == new else f"{old} -> {new}"


def compare_report(
    run: Path,
    baseline: Path,
    accepted: Path | None = None,
    labels: Path = HERE / "labels.txt",
    explanations: Path = HERE / "explanations.txt",
    holdout: frozenset[str] = frozenset(),
) -> tuple[str, bool]:
    """Return the Markdown report of a run and whether a confirmed transition blocks."""
    if not (baseline / "1").is_dir():
        raise FileNotFoundError(f"no baseline at {baseline / '1'}: take it as corpus/README.md says")
    summary = json.loads((run / "run.json").read_text(encoding="utf-8"))
    used = run / summary["used"]
    repositories = summary["records"]
    for repository in repositories:
        for directory in (used, baseline / "1", baseline / "2"):
            if side(directory, repository) is None:
                raise FileNotFoundError(f"{repository}: no result in {directory}")
    if accepted is not None and not accepted.is_dir():
        raise FileNotFoundError(f"no accepted build at {accepted}")
    known, reasons = lines(labels), lines(explanations)
    for item in reasons:
        if len(item) < 4:
            raise ValueError(f"{explanations}: no reason in {' '.join(item)!r}")
    shaky = {repository: set(unstable(baseline, repository)) for repository in repositories}
    attempts = ", ".join(f"{item['seconds']} s" for item in summary["attempts"])
    text = f"# tooweak on the corpus: {summary['set']} set, {summary['version']}, {summary['binary'][:12]}\n\n"
    text += f"Time: {attempts}{'' if summary['limit'] is None else f', limit {summary["limit"]:.0f} s'}.\n\n"
    text += (
        "| record | outcome | checked | noticed / missed / unknown / unexecuted | no answer | findings | seconds |\n"
    )
    text += "|---|---|---|---|---|---|---|\n"
    both, others = [0.0, 0.0, 0], [0.0, 0]
    labeled = {"base": [0, 0], "run": [0, 0]}
    unlabeled = 0
    rules: dict[str, list[int]] = {}
    marks: dict[tuple[str, str], list[str | None]] = {}
    held: dict[str, list[str | None]] = {name: [] for name in repositories if name in holdout}
    for repository in repositories:
        old, new = side(baseline / "1", repository) or Side(), side(used, repository) or Side()
        old_counts, new_counts = old.counts(), new.counts()
        checked = [sum(counts[:3]) for counts in (old_counts, new_counts)]
        text += (
            f"| {repository} | {pair(old.outcome, new.outcome)} | {pair(*checked)} | "
            f"{pair(' / '.join(map(str, old_counts)), ' / '.join(map(str, new_counts)))} | "
            f"{pair(share(old_counts[2], checked[0]), share(new_counts[2], checked[1]))} | "
            f"{pair(old_counts[1], new_counts[1])} | {pair(old.seconds, new.seconds)} |\n"
        )
        if old.outcome == new.outcome == "contentful" and old.seconds is not None and new.seconds is not None:
            both[0] += old.seconds
            both[1] += new.seconds
            both[2] += 1
        elif new.seconds is not None:
            others[0] += new.seconds
            others[1] += 1
        for name, item in (("base", old), ("run", new)):
            for key, fingerprint in item.findings.items():
                found = useful(repository, key, fingerprint, known)
                if name == "run":
                    marks.setdefault((repository, key.rsplit(":", 1)[0]), []).append(found)
                    if repository in held:
                        held[repository].append(found)
                    counts = rules.setdefault(key.split()[1], [0, 0, 0])
                    counts[0] += found == "useful"
                    counts[1] += found is not None
                    counts[2] += 1
                if found is not None:
                    labeled[name][0] += found == "useful"
                    labeled[name][1] += 1
                elif name == "run":
                    unlabeled += 1
    text += (
        f"\nTime on the {both[2]} records contentful on both sides: {both[0]:.1f} s -> {both[1]:.1f} s; "
        f"{others[1]} other records took {others[0]:.1f} s.\n"
        f"Useful findings: {share(*labeled['base'])} labeled in the baseline, {share(*labeled['run'])} labeled "
        f"in this run, {unlabeled} unlabeled.\n"
    )
    text += weighted(rules)
    rest = [line for line in marks.values() if "useful" not in line]
    text += (
        f"Useful lines: {share(len(marks) - len(rest), len(marks))}, "
        f"{sum(None in line for line in rest)} of the others with an unlabeled change.\n"
    )
    text += held_out(held)
    text += measures(used, repositories)
    blocks = False
    for title, old_dir in (("the baseline", baseline / "1"), ("the accepted build", accepted)):
        if old_dir is None:
            continue
        found = against(old_dir, run, used, repositories, shaky, known, reasons)
        blocks = blocks or bool(found["Blocks"])
        text += f"\n## Against {title}\n"
        for name in SECTIONS:
            text += f"\n### {name} ({len(found[name])})\n" + ("\n" + "".join(found[name]) if found[name] else "")
    return text, blocks


def measures(used: Path, repositories: list[str]) -> str:
    """Return the table of the run's mutations without an answer by reason and its time per checked mutation."""
    text = (
        f"\n| record | no answer | {' / '.join(REASONS)} | noticed collect | s per checked mutation |\n"
        "|---|---|---|---|---|\n"
    )
    total = [0] * (len(REASONS) + 4)
    seconds, timed, over, answered = 0.0, 0, 0, 0
    for repository in repositories:
        item = side(used, repository) or Side()
        counts, reasons = item.counts(), item.measures()
        checked = sum(counts[:3])
        each = "-"
        if checked:
            answered += 1
            over += counts[2] * 10 > checked
            if item.seconds is not None:
                each = f"{item.seconds / checked:.2f}"
                seconds += item.seconds
                timed += checked
        text += (
            f"| {repository} | {share(counts[2], checked)} | {' / '.join(map(str, reasons[:-1]))} | "
            f"{share(reasons[-1], counts[0])} | {each} |\n"
        )
        for index, value in enumerate([*reasons, counts[0], counts[2], checked]):
            total[index] += value
    *reasons, noticed_collect, noticed, unknown, checked = total
    each = f"{seconds:.1f}/{timed} = {seconds / timed:.2f}" if timed else "-"
    return (
        text + f"| all | {share(unknown, checked)} | {' / '.join(map(str, reasons))} | "
        f"{share(noticed_collect, noticed)} | {each} |\n"
        f"\nRecords with more than 10% of their checked mutations without an answer: {share(over, answered)}.\n"
    )


def baseline_report(baseline: Path, labels: Path = HERE / "labels.txt", holdout: frozenset[str] = frozenset()) -> str:
    """Write `unstable.txt` of the two baseline runs and return their metrics in Markdown."""
    for number in ("1", "2"):
        if not (baseline / number).is_dir():
            raise FileNotFoundError(f"{baseline / number}: no baseline run")
    known = lines(labels)
    repositories = sorted(
        (json.loads(path.read_text(encoding="utf-8"))["repository"] for path in results(baseline / "1").glob("*.json")),
        key=str.lower,
    )
    text = (
        "| record | outcome | checked | noticed / missed / unknown / unexecuted | no answer | findings | seconds "
        "| same verdicts | useful |\n|---|---|---|---|---|---|---|---|---|\n"
    )
    unstable_lines = []
    held: dict[str, list[str | None]] = {name: [] for name in repositories if name in holdout}
    total = [0] * 9
    for repository in repositories:
        first, second = side(baseline / "1", repository) or Side(), side(baseline / "2", repository)
        if second is None:
            raise FileNotFoundError(f"{repository}: no result in {baseline / '2'}")
        counts = first.counts()
        checked = sum(counts[:3])
        keys = (first.verdicts or {}).keys() | (second.verdicts or {}).keys()
        shaky = unstable(baseline, repository)
        unstable_lines += [f"{repository} {key} {old} {new}\n" for key, (old, new) in shaky.items()]
        marks = [useful(repository, key, fingerprint, known) for key, fingerprint in first.findings.items()]
        if repository in held:
            held[repository] = marks
        good, marked = marks.count("useful"), sum(mark is not None for mark in marks)
        text += (
            f"| {repository} | {first.outcome}, {second.outcome} | {checked} | {' / '.join(map(str, counts))} | "
            f"{share(counts[2], checked)} | {counts[1]} | {first.seconds}, {second.seconds} | "
            f"{share(len(keys) - len(shaky), len(keys))} | {share(good, marked)} |\n"
        )
        for index, value in enumerate([*counts, checked, len(keys) - len(shaky), len(keys), good, marked]):
            total[index] += value
    text += (
        f"| all | | {total[4]} | {' / '.join(map(str, total[:4]))} | {share(total[2], total[4])} | {total[1]} | | "
        f"{share(total[5], total[6])} | {share(total[7], total[8])} |\n"
    )
    (baseline / "unstable.txt").write_text("".join(unstable_lines), encoding="utf-8")
    return text + (f"\n{held_out(held)}" if held else "")


def held_out(held: dict[str, list[str | None]]) -> str:
    """
    Return the useful share of the held-out records, `held` with the label of each finding, all and without the largest.

    One project can carry most of the findings, as autopep8 did, so the share is also given without it.
    """
    if not held:
        return ""

    def part(names: list[str]) -> str:
        labels = [mark for name in names for mark in held[name]]
        marked = [mark for mark in labels if mark is not None]
        good = marked.count("useful")
        text = "no share"
        if marked:
            low, high = interval(good, len(marked))
            text = f"{good / len(marked):.1%}, 95% interval {low:.1%} to {high:.1%} if they were independent"
        return f"{share(good, len(marked))}, {text}; {len(labels) - len(marked)} unlabeled.\n"

    text = f"Useful findings of the held-out records ({len(held)}): {part(list(held))}"
    largest = max(held, key=lambda name: len(held[name]))
    if len(held) > 1 and held[largest]:
        text += f"Without {largest}, which has the most: {part([name for name in held if name != largest])}"
    return text


def interval(part: int, whole: int) -> tuple[float, float]:
    """Return the 95% Wilson interval of a share. Findings of one project resemble each other, so the true one is wider."""
    z = 1.96
    value, spread = part / whole, z * z / whole
    middle = (value + spread / 2) / (1 + spread)
    half = z * math.sqrt((value * (1 - value) + spread / 4) / whole) / (1 + spread)
    return max(0.0, middle - half), min(1.0, middle + half)


def weighted(rules: dict[str, list[int]]) -> str:
    """
    Return the useful share of a run's findings, each rule weighed by all its findings.

    `rules` holds the useful, the labeled and all findings of each rule.
    """
    # The labels are not an even sample: some rules are labeled in full, so the plain share of the labeled
    # findings leans towards them.
    known = {rule: counts for rule, counts in sorted(rules.items()) if counts[1]}
    findings = sum(counts[2] for counts in known.values())
    value = "- (no label)"
    if known:
        useful_share = sum(good / marked * every for good, marked, every in known.values()) / findings
        parts = ", ".join(f"{rule} {share(good, marked)} of {every}" for rule, (good, marked, every) in known.items())
        value = f"{useful_share:.1%} ({parts})"
    every = sum(counts[2] for counts in rules.values())
    unlabeled = every - sum(counts[1] for counts in rules.values())
    return (
        f"Useful findings weighted by rule: {value}; {unlabeled} findings unlabeled, "
        f"{every - findings} of them of rules without a label, left out.\n"
    )


def stability_report(runs: list[Path]) -> str:
    """Return the mutations whose verdicts differ in any of at least four runs of one build, and each run's time."""
    if len(runs) < 4:
        raise ValueError("stability needs at least four runs: two in a row often agree by chance")
    summaries = [json.loads((run / "run.json").read_text(encoding="utf-8")) for run in runs]
    if len({(summary["binary"], *sorted(summary["records"])) for summary in summaries}) > 1:
        raise ValueError("the runs are not of one build on the same records")
    times: list[list[float]] = [[] for _ in runs]
    mutations, flips, differing = 0, 0, []
    for repository in summaries[0]["records"]:
        verdicts = []
        for index, (run, summary) in enumerate(zip(runs, summaries, strict=True)):
            item = side(run / summary["used"], repository)
            if item is None:
                raise FileNotFoundError(f"{repository}: no result in {run}")
            if item.outcome == "stopped":
                raise ValueError(f"{repository}: stopped at the limit in {run}")
            if item.verdicts is None:
                raise ValueError(f"{repository}: no verdicts in {run}")
            if item.binary != summary["binary"]:
                raise ValueError(f"{repository}: another build in {run}")
            times[index].append(item.seconds or 0.0)
            verdicts.append(item.verdicts)
        keys = sorted(set().union(*verdicts))
        mutations += len(keys)
        for key in keys:
            each = [found.get(key, "gone") for found in verdicts]
            if len(set(each)) > 1:
                flips += {"noticed", "missed"} <= {verdict.split()[0] for verdict in each}
                differing.append(f"- {repository} {key}: {', '.join(each)}\n")
    if len({tuple(each) for each in times}) < len(runs):
        raise ValueError("two runs took the same time on every record: one is given twice, or is a copy")
    seconds = [sum(each) for each in times]
    text = (
        f"{len(runs)} runs of one build, {mutations} mutations: {len(differing)} with verdicts that differ, "
        f"{flips} of them noticed <-> missed.\n"
    )
    if min(seconds) > 0:
        text += (
            f"Seconds summed over the records: {', '.join(f'{value:.1f}' for value in seconds)}; "
            f"the slowest is {max(seconds) / min(seconds) - 1:.1%} over the fastest.\n"
        )
    return text + ("\n" + "".join(differing) if differing else "")


def main() -> None:
    parser = argparse.ArgumentParser(description="Report a corpus run against the baseline, or the baseline itself.")
    parser.add_argument("run", nargs="+", help="a directory of corpus/run.py, four or more of them, or `baseline`")
    options = parser.parse_args()
    accepted = HERE / "accepted" if (HERE / "accepted").is_dir() else None
    try:
        if len(options.run) > 1:
            text, blocks = stability_report([Path(run) for run in options.run]), False
        else:
            holdout = frozenset(record.repository for record in load() if record.holdout)
            if options.run == ["baseline"]:
                text, blocks = baseline_report(HERE / "baseline", holdout=holdout), False
                (HERE / "baseline" / "metrics.md").write_text(text, encoding="utf-8")
            else:
                text, blocks = compare_report(Path(options.run[0]), HERE / "baseline", accepted, holdout=holdout)
    except (FileNotFoundError, KeyError, ValueError, Invalid) as error:
        print(f"error: {error}", file=sys.stderr)
        sys.exit(2)
    sys.stdout.write(text)
    sys.exit(1 if blocks else 0)


if __name__ == "__main__":
    main()
