"""`scripts/bench.py`: the check that repeats of one load wrote the same verdicts."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest
from bench import SUMMARY, measure, mismatch


def test_repeats_with_the_same_verdicts_match() -> None:
    run = "a.py:1:5 TWK001 noticed\na.py:2:5 TWK005 unknown timeout\n"
    assert mismatch("fast", [run, run, run]) is None


def test_a_differing_repeat_names_the_load_and_the_key() -> None:
    first = "a.py:1:5 TWK001 noticed\na.py:2:5 TWK005 missed\n"
    third = "a.py:1:5 TWK001 noticed\na.py:2:5 TWK005 unknown timeout\n"
    assert mismatch("shared", [first, first, third]) == (
        "shared: repeat 3 differs at a.py:2:5 TWK005: missed in repeat 1, unknown timeout in repeat 3"
    )


def test_a_mutation_missing_from_a_repeat_is_a_difference() -> None:
    assert mismatch("hot", ["a.py:1:5 TWK001 noticed\n", ""]) == (
        "hot: repeat 2 differs at a.py:1:5 TWK001: noticed in repeat 1, absent in repeat 2"
    )


def test_a_path_with_spaces_keeps_its_key() -> None:
    first = "my code/m.py:2:12 TWK005 noticed\n"
    assert mismatch("fast", [first, first.replace("noticed", "missed")]) == (
        "fast: repeat 2 differs at my code/m.py:2:12 TWK005: noticed in repeat 1, missed in repeat 2"
    )


def test_a_build_that_writes_no_verdicts_file_fails_instead_of_reusing_an_old_one(tmp_path: Path) -> None:
    fake = tmp_path / "tooweak"
    summary = (
        "checked 1 mutations: 1 noticed by the tests, 0 not noticed, 0 without a reliable answer; 0 not executed by "
        "any test; baseline 0.1s, 1 mapped runs 0.1s, 0 confirmation runs 0.0s, total 0.2s"
    )
    fake.write_text(f"#!{sys.executable}\nprint({summary!r})\n")
    fake.chmod(0o755)
    stale = tmp_path / "fast-jobs1-1.verdicts"
    stale.write_text("a.py:1:5 TWK001 missed\n")
    with pytest.raises(SystemExit, match="fast: .*tooweak wrote no verdicts file"):
        measure(fake, "fast", 1, Path(sys.executable), stale)
    assert not stale.exists()


@pytest.mark.parametrize("runs", ["2 mapped runs", "2 mapped runs (1 in fast mode)"])
@pytest.mark.parametrize(
    "noticed", ["2 noticed by the tests", "2 noticed by the tests (1 of them by a collection error)"]
)
def test_the_summary_is_read_with_or_without_its_parts_in_parentheses(noticed: str, runs: str) -> None:
    line = (
        f"checked 2 mutations: {noticed}, 0 not noticed, 0 without a reliable answer; 0 not executed by any "
        f"test; baseline 0.2s, {runs} 0.3s, 1 confirmation runs 0.1s, total 0.6s"
    )
    match = SUMMARY.search(line)
    assert match is not None
    assert (match["noticed"], match["total"]) == ("2", "0.6")
