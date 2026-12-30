from __future__ import annotations

import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from report import baseline_report, compare_report, stability_report
from report import held_out as held_out_text

SUMMARY = "checked {} mutations: x; total 1.0s\n"


def record(
    directory: Path,
    verdicts: dict[str, str] | None,
    result: str = "contentful",
    seconds: float | None = 10.0,
    findings: dict[str, str] | None = None,
    name: str = "owner-a",
) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    item = {
        "repository": name.replace("-", "/"),
        "outcome": result,
        "exit": 1,
        "seconds": seconds,
        "binary": "b" * 64,
        "verdicts": verdicts is not None,
    }
    (directory / f"{name}.json").write_text(json.dumps(item))
    if verdicts is not None:
        (directory / f"{name}.verdicts").write_text("".join(f"{key} {verdict}\n" for key, verdict in verdicts.items()))
        (directory / f"{name}.findings").write_text(
            "".join(f"{key} {(findings or {}).get(key, 'f' * 12)}\n" for key, v in verdicts.items() if v == "missed")
        )


def layout(
    tmp_path: Path,
    old: dict[str, str] | None,
    new: dict[str, str] | None,
    repeat: dict[str, str] | None = None,
    old_outcome: str = "contentful",
    new_outcome: str = "contentful",
    repeat_outcome: str = "contentful",
) -> tuple[Path, Path]:
    base = tmp_path / "baseline"
    record(base / "1", old, old_outcome)
    record(base / "2", old, old_outcome)
    run = tmp_path / "run"
    record(run / "1", new, new_outcome)
    if repeat is not None or repeat_outcome != "contentful":
        record(run / "repeat", repeat, repeat_outcome)
    (run / "run.json").write_text(
        json.dumps(
            {
                "set": "reference",
                "binary": "b" * 64,
                "version": "tooweak 0.1.5",
                "limit": 120,
                "attempts": [{"seconds": 50.0, "over": False}],
                "used": "1",
                "records": ["owner/a"],
            }
        )
    )
    return base, run


A = "src/a.py:2:5 TWK001"
B = "src/a.py:7:9 TWK005"


def test_a_confirmed_loss_of_a_finding_blocks(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed", B: "missed"}, {A: "missed", B: "missed"}, {A: "missed", B: "missed"})
    text, blocks = compare_report(run, base)
    assert blocks
    assert "### Blocks (1)\n\n- owner/a src/a.py:2:5 TWK001: noticed -> missed\n" in text


def test_a_change_the_repeat_does_not_show_is_unconfirmed(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "missed"}, {A: "noticed"})
    text, blocks = compare_report(run, base)
    assert not blocks
    assert "### Unconfirmed (1)\n\n- owner/a src/a.py:2:5 TWK001: noticed -> missed, the repeat gave noticed\n" in text


def test_a_change_without_a_repeat_is_unconfirmed(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "missed"})
    text, blocks = compare_report(run, base)
    assert not blocks
    assert "- owner/a src/a.py:2:5 TWK001: noticed -> missed, not repeated\n" in text


def test_a_vanished_mutation_blocks(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed", B: "missed"}, {A: "noticed"}, {A: "noticed"})
    text, blocks = compare_report(run, base)
    assert blocks
    assert "- owner/a src/a.py:7:9 TWK005: missed -> gone\n" in text


def test_a_record_that_stopped_being_contentful_blocks(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {}, None, new_outcome="empty", repeat_outcome="empty")
    (tmp_path / "run" / "repeat" / "owner-a.verdicts").write_text("")
    text, blocks = compare_report(run, base)
    assert blocks
    assert "- owner/a: contentful -> empty\n" in text


def test_a_record_that_finished_for_the_first_time_is_an_improvement(tmp_path: Path) -> None:
    base, run = layout(tmp_path, None, {A: "missed"}, {A: "missed"}, old_outcome="stopped")
    text, blocks = compare_report(run, base)
    assert not blocks
    assert "### Improvements (1)\n\n- owner/a: stopped -> contentful\n" in text


def test_an_explanation_lifts_the_block_and_counts_the_useful_findings_lost(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "missed", B: "missed"}, {}, {})
    labels = tmp_path / "labels.txt"
    labels.write_text(f"owner/a {A} {'f' * 12} useful\nowner/a {B} {'f' * 12} noise\n")
    explanations = tmp_path / "explanations.txt"
    explanations.write_text("owner/a src/a.py TWK* the rules no longer change this file\n")
    text, blocks = compare_report(run, base, labels=labels, explanations=explanations)
    assert not blocks
    assert (
        "### Explained (1)\n\n- owner/a src/a.py TWK*: 2 mutations, 1 useful findings lost: "
        "the rules no longer change this file\n" in text
    )
    explanations.write_text("owner/a src/b.py TWK* another file\n")
    assert compare_report(run, base, labels=labels, explanations=explanations)[1]


def test_an_unstable_mutation_is_shown_apart(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "missed"}, {A: "missed"})
    record(base / "2", {A: "missed"})
    text, blocks = compare_report(run, base)
    assert not blocks
    assert "### Unstable in the baseline (1)\n\n- owner/a src/a.py:2:5 TWK001: noticed -> missed\n" in text


def test_the_time_is_compared_only_on_records_contentful_on_both_sides(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "noticed"})
    for number in ("1", "2"):
        record(base / number, None, "stopped", None, name="owner-b")
    record(run / "1", {B: "missed"}, "contentful", 99.0, name="owner-b")
    summary = json.loads((run / "run.json").read_text())
    (run / "run.json").write_text(json.dumps({**summary, "records": ["owner/a", "owner/b"]}))
    text, _ = compare_report(run, base)
    assert "Time on the 1 records contentful on both sides: 10.0 s -> 10.0 s; 1 other records took 99.0 s.\n" in text


def test_a_label_moves_to_a_new_build_only_with_the_same_fingerprint(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "missed", B: "missed"}, {A: "missed", B: "missed"})
    record(run / "1", {A: "missed", B: "missed"}, findings={B: "e" * 12})
    labels = tmp_path / "labels.txt"
    labels.write_text(f"owner/a {A} {'f' * 12} useful\nowner/a {B} {'f' * 12} useful\n")
    text, _ = compare_report(run, base, labels=labels)
    assert "Useful findings: 2/2 labeled in the baseline, 1/1 labeled in this run, 1 unlabeled.\n" in text


def test_the_baseline_metrics_give_each_share_with_its_parts_and_list_the_unstable(tmp_path: Path) -> None:
    base = tmp_path / "baseline"
    record(base / "1", {A: "noticed", B: "unknown timeout", "src/a.py:9:1 TWK007": "missed"})
    record(base / "2", {A: "missed", B: "unknown timeout", "src/a.py:9:1 TWK007": "missed"}, seconds=12.0)
    text = baseline_report(base)
    assert "| owner/a | contentful, contentful | 3 | 1 / 1 / 1 / 0 | 1/3 | 1 | 10.0, 12.0 | 2/3 | 0/0 |\n" in text
    assert (base / "unstable.txt").read_text() == f"owner/a {A} noticed missed\n"


@pytest.mark.parametrize("missing", ["1", "2"])
def test_the_baseline_needs_both_runs(tmp_path: Path, missing: str) -> None:
    base = tmp_path / "baseline"
    record(base / ("2" if missing == "1" else "1"), {A: "noticed"})
    with pytest.raises(FileNotFoundError):
        baseline_report(base)


def test_a_record_missing_from_the_run_or_the_baseline_is_an_error(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "noticed"})
    (run / "1" / "owner-a.json").unlink()
    with pytest.raises(FileNotFoundError, match="owner/a: no result in"):
        compare_report(run, base)
    base, run = layout(tmp_path, {A: "noticed"}, {A: "noticed"})
    (base / "1" / "owner-a.json").unlink()
    with pytest.raises(FileNotFoundError, match="owner/a: no result in"):
        compare_report(run, base)


def test_a_missing_accepted_build_is_an_error_and_a_record_it_lacks_is_named(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "noticed"})
    with pytest.raises(FileNotFoundError, match="no accepted build"):
        compare_report(run, base, accepted=tmp_path / "nowhere")
    (tmp_path / "accepted").mkdir()
    text, blocks = compare_report(run, base, accepted=tmp_path / "accepted")
    assert not blocks
    assert "- owner/a: not in the accepted build\n" in text


def test_the_command_exits_two_on_a_missing_run(tmp_path: Path) -> None:
    script = Path(__file__).resolve().parents[2] / "corpus" / "report.py"
    done = subprocess.run(
        [sys.executable, str(script), str(tmp_path / "nowhere")], capture_output=True, text=True, check=False
    )
    assert done.returncode == 2
    assert done.stderr.startswith("error: ")
    assert done.stdout == ""


def test_a_mutation_new_in_the_build_needs_a_human(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "noticed", B: "missed"}, {A: "noticed", B: "missed"})
    text, blocks = compare_report(run, base)
    assert not blocks
    assert "### Needs a human (1)\n\n- owner/a src/a.py:7:9 TWK005: absent -> missed\n" in text


def test_a_baseline_taken_by_the_runner_is_read_from_the_attempt_it_used(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "missed"}, {A: "missed"})
    taken = tmp_path / "taken"
    for number in ("1", "2"):
        (base / number).rename(tmp_path / f"attempt{number}")
        (taken / number).mkdir(parents=True)
        (tmp_path / f"attempt{number}").rename(taken / number / "2")
        (taken / number / "run.json").write_text(json.dumps({"used": "2"}))
    text, blocks = compare_report(run, taken)
    assert blocks
    assert "- owner/a src/a.py:2:5 TWK001: noticed -> missed\n" in text
    assert "| owner/a | contentful, contentful | 1 |" in baseline_report(taken)


def test_without_a_baseline_the_report_says_how_to_take_it(tmp_path: Path) -> None:
    _, run = layout(tmp_path, {A: "noticed"}, {A: "noticed"})
    with pytest.raises(FileNotFoundError, match="no baseline at .*: take it as corpus/README.md says"):
        compare_report(run, tmp_path / "empty")


def checkout(tmp_path: Path) -> None:
    """Copy what `corpus/report.py` reads, without the runs of this machine."""
    root = Path(__file__).resolve().parents[2]
    for name in ("corpus", "scripts"):
        (tmp_path / name).mkdir()
        for file in (root / name).glob("*.py"):
            shutil.copy(file, tmp_path / name)
    shutil.copy(root / "corpus" / "corpus.json", tmp_path / "corpus")
    shutil.copytree(root / "corpus" / "locks", tmp_path / "corpus" / "locks")


def test_the_command_takes_the_held_out_records_from_the_corpus(tmp_path: Path) -> None:
    checkout(tmp_path)
    _, run = layout(tmp_path / "corpus", {A: "missed"}, {A: "missed"})
    for directory in (tmp_path / "corpus" / "baseline" / "1", tmp_path / "corpus" / "baseline" / "2", run / "1"):
        record(directory, {A: "missed"}, name="scrapy-parsel")
    summary = json.loads((run / "run.json").read_text())
    (run / "run.json").write_text(json.dumps({**summary, "records": ["owner/a", "scrapy/parsel"]}))
    script = tmp_path / "corpus" / "report.py"
    for argument in ("baseline", str(run)):
        done = subprocess.run([sys.executable, str(script), argument], capture_output=True, text=True, check=False)
        assert done.returncode == 0, done.stderr
        assert "Useful findings of the held-out records (1): 0/0, no share; 1 unlabeled.\n" in done.stdout


def test_the_command_exits_two_on_an_unreadable_verdicts_file(tmp_path: Path) -> None:
    checkout(tmp_path)
    _, run = layout(tmp_path / "corpus", {A: "noticed"}, {A: "noticed"})
    (run / "1" / "owner-a.verdicts").write_text("cut\n")
    script = tmp_path / "corpus" / "report.py"
    done = subprocess.run([sys.executable, str(script), str(run)], capture_output=True, text=True, check=False)
    assert (done.returncode, done.stdout) == (2, "")
    assert "unreadable line 1: cut" in done.stderr


def test_a_verdicts_file_the_record_declares_but_lacks_is_an_error(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "missed"}, {A: "missed"})
    (run / "1" / "owner-a.verdicts").unlink()
    with pytest.raises(FileNotFoundError, match="owner/a: no verdicts"):
        compare_report(run, base)


def test_a_build_that_leaves_no_verdicts_where_the_baseline_had_some_blocks(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "unknown not-compiled"}, None, None, "no answer", "no answer", "no answer")
    text, blocks = compare_report(run, base)
    assert blocks
    assert f"- owner/a {A}: unknown not-compiled -> gone\n" in text


def test_a_record_missing_from_the_second_baseline_run_is_an_error(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "noticed"})
    (base / "2" / "owner-a.json").unlink()
    with pytest.raises(FileNotFoundError, match="owner/a: no result in"):
        baseline_report(base)
    with pytest.raises(FileNotFoundError, match="owner/a: no result in"):
        compare_report(run, base)


def test_an_explanation_without_a_reason_is_an_error(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "missed"}, {}, {})
    explanations = tmp_path / "explanations.txt"
    explanations.write_text("owner/a * *\n")
    with pytest.raises(ValueError, match="no reason"):
        compare_report(run, base, explanations=explanations)


def test_the_measures_give_each_reason_without_an_answer_and_the_time_per_checked_mutation(tmp_path: Path) -> None:
    verdicts = {
        A: "unknown collect",
        B: "unknown collect",
        "src/a.py:9:1 TWK007": "unknown timeout",
        "src/a.py:10:1 TWK007": "noticed collect",
        "src/a.py:11:1 TWK007": "noticed",
        "src/a.py:12:1 TWK007": "missed",
        "src/a.py:13:1 TWK007": "unexecuted",
    }
    base, run = layout(tmp_path, {A: "noticed"}, verdicts)
    record(run / "1", verdicts, seconds=12.0)
    text, _ = compare_report(run, base)
    assert (
        "| record | no answer | collect / unfinished / not-run / timeout / not-compiled | noticed collect "
        "| s per checked mutation |\n|---|---|---|---|---|\n"
        "| owner/a | 3/6 | 2 / 0 / 0 / 1 / 0 | 1/2 | 2.00 |\n"
        "| all | 3/6 | 2 / 0 / 0 / 1 / 0 | 1/2 | 12.0/6 = 2.00 |\n"
        "\nRecords with more than 10% of their checked mutations without an answer: 1/1.\n" in text
    )


def test_a_record_with_nothing_checked_has_no_time_per_mutation_and_stays_out_of_the_sum(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "noticed"}, {A: "unknown unfinished", B: "noticed"})
    for number in ("1", "2"):
        record(base / number, {}, "empty", 5.0, name="owner-b")
    record(run / "1", {}, "empty", 5.0, name="owner-b")
    summary = json.loads((run / "run.json").read_text())
    (run / "run.json").write_text(json.dumps({**summary, "records": ["owner/a", "owner/b"]}))
    text, _ = compare_report(run, base)
    assert "| owner/a | 1/2 | 0 / 1 / 0 / 0 / 0 | 0/1 | 5.00 |\n" in text
    assert "| owner/b | 0/0 | 0 / 0 / 0 / 0 / 0 | 0/0 | - |\n" in text
    assert "| all | 1/2 | 0 / 1 / 0 / 0 / 0 | 0/1 | 10.0/2 = 5.00 |\n" in text
    assert "without an answer: 1/1.\n" in text


def test_a_record_with_exactly_a_tenth_without_an_answer_is_not_over_ten_percent(tmp_path: Path) -> None:
    verdicts = {f"src/a.py:{line}:1 TWK001": "noticed" for line in range(1, 10)} | {A: "unknown timeout"}
    base, run = layout(tmp_path, {A: "noticed"}, verdicts)
    text, _ = compare_report(run, base)
    assert "| owner/a | 1/10 | 0 / 0 / 0 / 1 / 0 | 0/9 | 1.00 |\n" in text
    assert "without an answer: 0/1.\n" in text


def test_the_useful_share_weighs_each_rule_by_all_its_findings(tmp_path: Path) -> None:
    few = {f"src/a.py:{line}:1 TWK005": "missed" for line in (1, 2)}
    many = {f"src/a.py:{line}:1 TWK001": "missed" for line in range(10, 16)}
    base, run = layout(tmp_path, {A: "noticed"}, {**few, **many, "src/a.py:30:1 TWK007": "missed"})
    labels = tmp_path / "labels.txt"
    marks = {"src/a.py:1:1 TWK005": "noise", "src/a.py:2:1 TWK005": "noise", "src/a.py:10:1 TWK001": "useful"}
    marks["src/a.py:11:1 TWK001"] = "equivalent"
    labels.write_text("".join(f"owner/a {key} {'f' * 12} {mark}\n" for key, mark in marks.items()))
    text, _ = compare_report(run, base, labels=labels)
    assert (
        "Useful findings weighted by rule: 37.5% (TWK001 1/2 of 6, TWK005 0/2 of 2); 5 findings unlabeled, "
        "1 of them of rules without a label, left out.\n"
    ) in text


def test_a_line_is_useful_when_one_of_its_changes_is(tmp_path: Path) -> None:
    places = ["1:1 TWK001", "1:5 TWK003", "2:1 TWK001", "3:1 TWK001", "3:5 TWK003", "4:1 TWK001"]
    keys = [f"src/a.py:{place}" for place in places]
    base, run = layout(tmp_path, {A: "noticed"}, dict.fromkeys(keys, "missed"))
    labels = tmp_path / "labels.txt"
    marks = zip(keys, ("noise", "useful", "noise", "noise"), strict=False)
    labels.write_text("".join(f"owner/a {key} {'f' * 12} {mark}\n" for key, mark in marks))
    text, _ = compare_report(run, base, labels=labels)
    assert "Useful lines: 1/4, 2 of the others with an unlabeled change.\n" in text


def test_a_run_without_a_label_has_no_weighted_share(tmp_path: Path) -> None:
    base, run = layout(tmp_path, {A: "missed"}, {A: "missed"})
    text, _ = compare_report(run, base, labels=tmp_path / "none.txt")
    assert "Useful findings weighted by rule: - (no label); 1 findings unlabeled, 1 of them" in text


def runs(tmp_path: Path, *each: dict[str, str]) -> list[Path]:
    found = [layout(tmp_path / str(number), {A: "noticed"}, verdicts)[1] for number, verdicts in enumerate(each)]
    for number, (run, verdicts) in enumerate(zip(found, each, strict=True)):
        record(run / "1", verdicts, seconds=10.0 + number)
    return found


def test_a_mutation_that_changed_in_one_of_four_runs_is_unstable(tmp_path: Path) -> None:
    same, other = {A: "noticed", B: "noticed"}, {A: "noticed", B: "missed"}
    text = stability_report(runs(tmp_path, same, same, other, same))
    assert "4 runs of one build, 2 mutations: 1 with verdicts that differ, 1 of them noticed <-> missed.\n" in text
    assert f"- owner/a {B}: noticed, noticed, missed, noticed\n" in text
    assert A not in text


def test_a_mutation_a_run_lacks_is_unstable_but_not_noticed_to_missed(tmp_path: Path) -> None:
    same = {A: "noticed", B: "noticed collect"}
    text = stability_report(runs(tmp_path, same, {A: "noticed"}, same, {A: "noticed", B: "unknown timeout"}))
    assert "2 mutations: 1 with verdicts that differ, 0 of them noticed <-> missed.\n" in text
    assert f"- owner/a {B}: noticed collect, gone, noticed collect, unknown timeout\n" in text


def test_the_spread_of_the_time_is_shown_with_every_run(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 4)
    for run, seconds in zip(each, (10.0, 12.0, 11.0, 10.5), strict=True):
        record(run / "1", {A: "noticed"}, seconds=seconds)
    assert "Seconds summed over the records: 10.0, 12.0, 11.0, 10.5; the slowest is 20.0% over the fastest.\n" in (
        stability_report(each)
    )


@pytest.mark.parametrize("count", [2, 3])
def test_fewer_than_four_runs_say_nothing_about_stability(tmp_path: Path, count: int) -> None:
    with pytest.raises(ValueError, match="at least four runs"):
        stability_report(runs(tmp_path, *[{A: "noticed"}] * count))


def test_runs_of_two_builds_or_of_different_records_are_refused(tmp_path: Path) -> None:
    for field, value in (("binary", "c" * 64), ("records", ["owner/b"])):
        each = runs(tmp_path / field, *[{A: "noticed"}] * 4)
        summary = json.loads((each[3] / "run.json").read_text())
        (each[3] / "run.json").write_text(json.dumps({**summary, field: value}))
        with pytest.raises(ValueError, match="one build on the same records"):
            stability_report(each)


def test_the_same_run_given_twice_is_refused(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 3)
    with pytest.raises(ValueError, match="one is given twice, or is a copy"):
        stability_report([*each, each[0]])


def test_a_copy_of_a_run_is_refused(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 3)
    shutil.copytree(each[0], tmp_path / "accepted")
    with pytest.raises(ValueError, match="one is given twice, or is a copy"):
        stability_report([*each, tmp_path / "accepted"])


def test_a_record_of_another_build_is_refused(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 4)
    path = each[2] / "1" / "owner-a.json"
    path.write_text(json.dumps({**json.loads(path.read_text()), "binary": "c" * 64}))
    with pytest.raises(ValueError, match="owner/a: another build in"):
        stability_report(each)


def test_a_run_that_left_no_verdicts_is_refused(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 4)
    (each[1] / "1" / "owner-a.verdicts").unlink()
    record(each[1] / "1", None, "no answer", 11.0)
    with pytest.raises(ValueError, match="owner/a: no verdicts in"):
        stability_report(each)


@pytest.mark.parametrize("kept", [None, f"{A} {'f' * 12}\n"])
def test_findings_that_do_not_match_the_missed_verdicts_are_an_error(tmp_path: Path, kept: str | None) -> None:
    base, run = layout(tmp_path, {A: "missed"}, {A: "missed", B: "missed"})
    path = run / "1" / "owner-a.findings"
    path.unlink() if kept is None else path.write_text(kept)
    with pytest.raises(ValueError, match="owner/a: the findings are not the missed verdicts"):
        compare_report(run, base)


def test_the_command_reports_the_stability_of_four_runs(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 4)
    script = Path(__file__).parents[2] / "corpus" / "report.py"
    done = subprocess.run([sys.executable, script, *each], capture_output=True, text=True, check=False)
    assert (done.returncode, done.stderr) == (0, "")
    assert done.stdout.startswith("4 runs of one build")


def test_a_run_that_took_no_time_leaves_no_spread(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 4)
    record(each[0] / "1", {A: "noticed"}, seconds=0.0)
    assert stability_report(each).endswith("0 of them noticed <-> missed.\n")


def test_a_run_that_lacks_a_record_is_an_error(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 4)
    (each[2] / "1" / "owner-a.json").unlink()
    with pytest.raises(FileNotFoundError, match="owner/a: no result in"):
        stability_report(each)


def test_a_run_stopped_at_the_limit_is_refused(tmp_path: Path) -> None:
    each = runs(tmp_path, *[{A: "noticed"}] * 4)
    record(each[1] / "1", None, "stopped", None)
    with pytest.raises(ValueError, match="owner/a: stopped at the limit in"):
        stability_report(each)


def held_out(tmp_path: Path) -> tuple[Path, Path, Path]:
    """Lay out a run of owner/a, which is not held out, and of owner/b with 3 findings and owner/c with 2, which are."""
    base, run = layout(tmp_path, {A: "missed"}, {A: "missed"})
    places = {"owner-b": (1, 2, 3), "owner-c": (1, 2)}
    for name, numbers in places.items():
        for directory in (base / "1", base / "2", run / "1"):
            record(directory, {f"src/a.py:{number}:1 TWK001": "missed" for number in numbers}, name=name)
    summary = json.loads((run / "run.json").read_text())
    (run / "run.json").write_text(json.dumps({**summary, "records": ["owner/a", "owner/b", "owner/c"]}))
    labels = tmp_path / "labels.txt"
    marks = [("a", A, "useful"), ("b", "src/a.py:1:1 TWK001", "useful"), ("b", "src/a.py:2:1 TWK001", "useful")]
    marks += [("c", "src/a.py:1:1 TWK001", "useful"), ("c", "src/a.py:2:1 TWK001", "equivalent")]
    labels.write_text("".join(f"owner/{name} {key} {'f' * 12} {mark}\n" for name, key, mark in marks))
    return base, run, labels


HELD_OUT = (
    "Useful findings of the held-out records (2): 3/4, 75.0%, 95% interval 30.1% to 95.4% "
    "if they were independent; 1 unlabeled.\n"
    "Without owner/b, which has the most: 1/2, 50.0%, 95% interval 9.5% to 90.5% if they were independent; 0 unlabeled.\n"
)


def test_the_held_out_records_have_a_share_of_their_own(tmp_path: Path) -> None:
    base, run, labels = held_out(tmp_path)
    holdout = frozenset({"owner/b", "owner/c", "owner/not-in-this-run"})
    assert HELD_OUT in compare_report(run, base, labels=labels, holdout=holdout)[0]
    assert baseline_report(base, labels, holdout).endswith("\n" + HELD_OUT)


def test_a_run_without_held_out_records_does_not_mention_them(tmp_path: Path) -> None:
    base, run, labels = held_out(tmp_path)
    assert "held-out" not in compare_report(run, base, labels=labels, holdout=frozenset())[0]
    assert "held-out" not in baseline_report(base, labels, frozenset())


def test_held_out_records_without_a_label_have_no_share(tmp_path: Path) -> None:
    base, run, _ = held_out(tmp_path)
    text, _ = compare_report(run, base, labels=tmp_path / "none.txt", holdout=frozenset({"owner/c"}))
    assert "Useful findings of the held-out records (1): 0/0, no share; 2 unlabeled.\n" in text
    assert "Without" not in text


def test_a_share_at_the_edge_keeps_its_interval_within_it() -> None:
    assert "0/15, 0.0%, 95% interval 0.0% to 20.4%" in held_out_text({"owner/a": ["noise"] * 15})
    assert "15/15, 100.0%, 95% interval 79.6% to 100.0%" in held_out_text({"owner/a": ["useful"] * 15})


def test_held_out_records_without_findings_name_no_largest() -> None:
    assert "Without" not in held_out_text({"owner/a": [], "owner/b": []})


def test_the_command_exits_two_on_a_broken_corpus(tmp_path: Path) -> None:
    checkout(tmp_path)
    (tmp_path / "corpus" / "locks" / "pallets-click.txt").unlink()
    script = tmp_path / "corpus" / "report.py"
    done = subprocess.run([sys.executable, str(script), "baseline"], capture_output=True, text=True, check=False)
    assert (done.returncode, done.stderr) == (2, "error: pallets/click: no lock file locks/pallets-click.txt\n")


def test_the_stability_of_saved_runs_does_not_need_the_corpus(tmp_path: Path) -> None:
    checkout(tmp_path)
    (tmp_path / "corpus" / "corpus.json").unlink()
    paths = [str(path) for path in runs(tmp_path, *[{A: "noticed"}] * 4)]
    script = tmp_path / "corpus" / "report.py"
    done = subprocess.run([sys.executable, str(script), *paths], capture_output=True, text=True, check=False)
    assert done.returncode == 0, done.stderr
