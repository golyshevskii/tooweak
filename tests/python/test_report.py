"""`corpus/report.py`: a build against the baseline, transition by transition, and the baseline's own metrics."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest
from report import baseline_report, compare_report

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
        "binary": "b",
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
