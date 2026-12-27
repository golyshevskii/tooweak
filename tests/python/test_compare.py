from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "compare.py"
SUMMARY = (
    "checked 2 mutations: 1 noticed by the tests, 1 not noticed, 0 without a reliable answer; 0 not executed by "
    "any test; baseline {baseline}s, 2 mapped runs 3.0s, 1 confirmation runs 0.5s, total {total}s\n"
)


def compare(old: Path, new: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), str(old), str(new)], capture_output=True, text=True, check=False
    )


def files(tmp_path: Path, before: str, after: str) -> tuple[Path, Path]:
    old, new = tmp_path / "old.verdicts", tmp_path / "new.verdicts"
    old.write_text(before)
    new.write_text(after)
    return old, new


def test_a_swap_with_equal_totals_shows_both_transitions_and_blocks(tmp_path: Path) -> None:
    old, new = files(
        tmp_path,
        "a.py:1:5 TWK001 noticed\na.py:2:5 TWK001 missed\n",
        "a.py:1:5 TWK001 missed\na.py:2:5 TWK001 noticed\n",
    )
    done = compare(old, new)
    assert (done.returncode, done.stderr) == (1, "")
    assert done.stdout == (
        "# tooweak before/after: old.verdicts -> new.verdicts, 2 mutants\n\n"
        "| | before | after |\n"
        "|---|---|---|\n"
        "| noticed / missed / unknown / unexecuted | 1 / 1 / 0 / 0 | 1 / 1 / 0 / 0 |\n\n"
        "Same verdict: 0. Findings kept: 0/1. Added 0, removed 0.\n\n"
        "## Blocks (1)\n\n"
        "- a.py:1:5 TWK001: noticed -> missed\n\n"
        "## Improvement (0)\n\n"
        "## Needs a human (1)\n\n"
        "- a.py:2:5 TWK001: missed -> noticed\n"
    )


@pytest.mark.parametrize(
    ("before", "after", "section"),
    [
        ("noticed", "missed", "Blocks"),
        ("noticed", "unknown timeout", "Blocks"),
        ("missed", "unknown collect", "Blocks"),
        ("noticed", "unexecuted", "Blocks"),
        ("missed", "unexecuted", "Blocks"),
        ("unknown not-run", "unexecuted", "Blocks"),
        ("unknown timeout", "noticed", "Improvement"),
        ("unknown collect", "noticed collect", "Improvement"),
        ("noticed collect", "missed", "Blocks"),
        ("noticed", "noticed collect", "Needs a human"),
        ("missed", "noticed", "Needs a human"),
        ("unknown timeout", "missed", "Needs a human"),
        ("unknown timeout", "unknown collect", "Needs a human"),
        ("unexecuted", "noticed", "Needs a human"),
        ("unexecuted", "unknown unfinished", "Needs a human"),
    ],
)
def test_each_transition_lands_in_its_section(tmp_path: Path, before: str, after: str, section: str) -> None:
    old, new = files(tmp_path, f"a.py:1:5 TWK001 {before}\n", f"a.py:1:5 TWK001 {after}\n")
    done = compare(old, new)
    assert done.returncode == (1 if section == "Blocks" else 0), done.stdout
    assert f"## {section} (1)\n\n- a.py:1:5 TWK001: {before} -> {after}\n" in done.stdout
    assert done.stdout.count("(0)") == 2, done.stdout


def test_a_restored_answer_is_an_improvement_and_exits_zero(tmp_path: Path) -> None:
    old, new = files(
        tmp_path,
        "a.py:1:5 TWK003 unknown timeout\na.py:2:5 TWK003 missed\n",
        "a.py:1:5 TWK003 noticed\na.py:2:5 TWK003 missed\n",
    )
    done = compare(old, new)
    assert done.returncode == 0
    assert "Same verdict: 1. Findings kept: 1/1. Added 0, removed 0.\n" in done.stdout
    assert "## Improvement (1)\n\n- a.py:1:5 TWK003: unknown timeout -> noticed\n" in done.stdout


def test_added_and_removed_mutations_need_a_human(tmp_path: Path) -> None:
    old, new = files(
        tmp_path,
        "a.py:1:5 TWK001 noticed\na.py:2:5 TWK005 noticed\n",
        "a.py:2:5 TWK005 noticed\nb.py:1:1 TWK007 missed\n",
    )
    done = compare(old, new)
    assert done.returncode == 0
    assert "# tooweak before/after: old.verdicts -> new.verdicts, 3 mutants\n" in done.stdout
    assert "Same verdict: 1. Findings kept: 0/0. Added 1, removed 1.\n" in done.stdout
    assert (
        "## Needs a human (2)\n\n- a.py:1:5 TWK001: removed, was noticed\n- b.py:1:1 TWK007: added, missed\n"
        in done.stdout
    )


def test_the_report_does_not_depend_on_the_order_of_lines(tmp_path: Path) -> None:
    lines = [f"a.py:{line}:5 TWK001 {'noticed' if line % 3 else 'missed'}\n" for line in range(1, 12)]
    changed = [line.replace("noticed", "unknown timeout") if "a.py:4:" in line else line for line in lines]
    old, new = files(tmp_path, "".join(lines), "".join(changed))
    (tmp_path / "x").mkdir()
    shuffled_old, shuffled_new = files(tmp_path / "x", "".join(reversed(lines)), "".join(changed[5:] + changed[:5]))
    assert compare(old, new).stdout == compare(shuffled_old, shuffled_new).stdout
    assert "a.py:4:5 TWK001: noticed -> unknown timeout" in compare(old, new).stdout


@pytest.mark.parametrize(
    "broken", ["a.py:1:5 TWK001 noticed\na.py:1:5 TWK001 missed\n", "a.py:1 TWK001 noticed\n", "a.py:1:5 TWK001 lost\n"]
)
def test_a_repeated_key_or_an_unreadable_line_exits_two_without_a_report(tmp_path: Path, broken: str) -> None:
    old, new = files(tmp_path, "a.py:2:5 TWK001 noticed\n", broken)
    done = compare(old, new)
    assert (done.returncode, done.stdout) == (2, "")
    first = broken.splitlines()[0]
    named = "repeated key a.py:1:5 TWK001" if "missed" in broken else f"unreadable line 1: {first}"
    assert done.stderr == f"{new}: {named}\n"


def test_directories_are_compared_file_by_file(tmp_path: Path) -> None:
    for side, verdict in (("old", "noticed"), ("new", "missed")):
        (tmp_path / side).mkdir()
        (tmp_path / side / "fast.verdicts").write_text(f"a.py:1:5 TWK001 {verdict}\n")
        (tmp_path / side / "slow.verdicts").write_text("a.py:1:5 TWK001 noticed\n")
        (tmp_path / side / "notes.txt").write_text("not a verdicts file\n")
    done = compare(tmp_path / "old", tmp_path / "new")
    assert done.returncode == 1
    assert "# tooweak before/after: old -> new, 2 mutants\n" in done.stdout
    assert "## Blocks (1)\n\n- fast a.py:1:5 TWK001: noticed -> missed\n" in done.stdout


def test_a_saved_stdout_adds_an_indicative_time_row(tmp_path: Path) -> None:
    old, new = files(tmp_path, "a.py:1:5 TWK001 noticed\n", "a.py:1:5 TWK001 noticed\n")
    table = "| noticed / missed / unknown / unexecuted | 1 / 0 / 0 / 0 | 1 / 0 / 0 / 0 |\n"
    assert table + "\n" in compare(old, new).stdout
    (tmp_path / "old.stdout").write_text("finding\n" + SUMMARY.format(baseline="1.5", total="12.0"))
    (tmp_path / "new.stdout").write_text(SUMMARY.format(baseline="1.4", total="9.25"))
    assert table + "| total s (baseline s), indicative | 12.0 (1.5) | 9.2 (1.4) |\n\n" in compare(old, new).stdout


def test_the_time_of_a_new_run_comes_from_its_stderr_and_of_an_old_one_from_its_stdout(tmp_path: Path) -> None:
    old, new = files(tmp_path, "a.py:1:5 TWK001 noticed\n", "a.py:1:5 TWK001 noticed\n")
    (tmp_path / "old.stdout").write_text(SUMMARY.format(baseline="1.5", total="12.0"))
    (tmp_path / "new.stdout").write_text("ok: 1 mutation, noticed by the tests (9.2s)\n")
    (tmp_path / "new.stderr").write_text(
        "warning: x\ntimes: baseline 1.4s, 1 mapped run (1 in fast mode) 0.1s, 1 confirmation run 0.5s, total 9.2s; "
        "fast mode off: a thread is running\n"
    )
    assert "| total s (baseline s), indicative | 12.0 (1.5) | 9.2 (1.4) |\n" in compare(old, new).stdout


def test_a_missing_input_exits_two(tmp_path: Path) -> None:
    old, _ = files(tmp_path, "a.py:1:5 TWK001 noticed\n", "")
    done = compare(old, tmp_path / "absent.verdicts")
    assert (done.returncode, done.stdout) == (2, "")
    assert "absent.verdicts" in done.stderr


@pytest.mark.parametrize(("old_runs", "new_runs"), [(["fast", "slow"], ["fast"]), (["fast"], [])])
def test_directories_with_different_runs_exit_two(tmp_path: Path, old_runs: list[str], new_runs: list[str]) -> None:
    for side, names in (("old", old_runs), ("new", new_runs)):
        (tmp_path / side).mkdir()
        for name in names:
            (tmp_path / side / f"{name}.verdicts").write_text("a.py:1:5 TWK001 noticed\n")
    done = compare(tmp_path / "old", tmp_path / "new")
    assert (done.returncode, done.stdout) == (2, "")
    assert (
        done.stderr == f"{tmp_path / 'new'} has no run slow.verdicts\n"
        if new_runs
        else (f"{tmp_path / 'new'} has no run fast.verdicts\n")
    )


def test_a_file_and_a_directory_exit_two(tmp_path: Path) -> None:
    for side, verdict in (("old", "noticed"), ("new", "missed")):
        (tmp_path / side).mkdir()
        (tmp_path / side / "fast.verdicts").write_text(f"a.py:1:5 TWK001 {verdict}\n")
    done = compare(tmp_path / "old" / "fast.verdicts", tmp_path / "new")
    assert (done.returncode, done.stdout) == (2, "")
    assert "two files or two directories" in done.stderr


def test_a_path_with_spaces_is_read(tmp_path: Path) -> None:
    old, new = files(tmp_path, "my code/m.py:2:12 TWK005 noticed\n", "my code/m.py:2:12 TWK005 missed\n")
    done = compare(old, new)
    assert done.returncode == 1, done.stderr
    assert "- my code/m.py:2:12 TWK005: noticed -> missed\n" in done.stdout


def test_a_file_that_is_not_utf_8_exits_two(tmp_path: Path) -> None:
    old, new = files(tmp_path, "a.py:1:5 TWK001 noticed\n", "")
    new.write_bytes(b"\xff\xfe\n")
    done = compare(old, new)
    assert (done.returncode, done.stdout) == (2, "")
    assert done.stderr.startswith(f"{new}: not UTF-8"), done.stderr
