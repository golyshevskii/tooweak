from __future__ import annotations

import sys
from pathlib import Path

import pytest
from bench import TIMES, measure, mismatch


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


OLD = (
    "checked 3 mutations: 1 noticed by the tests (1 of them by a collection error), 1 not noticed, 1 without a reliable "
    "answer; 0 not executed by any test; baseline 0.2s, 2 mapped runs 0.3s, 1 confirmation runs 0.1s, total 0.6s"
)
NEW = "times: baseline 0.2s, 2 mapped runs (1 in fast mode) 0.3s, 1 confirmation run 0.1s, total 0.6s"


def build(path: Path, code: str) -> Path:
    path.write_text(f"#!{sys.executable}\nimport os, sys\n{code}\n")
    path.chmod(0o755)
    return path


@pytest.mark.parametrize("printed", [f"print({OLD!r})", f"print({NEW!r}, file=sys.stderr)"])
@pytest.mark.parametrize("saved", [False, True])
def test_the_counts_come_from_the_verdicts_and_the_times_from_an_old_or_a_new_build(
    tmp_path: Path, printed: str, saved: bool
) -> None:
    lines = "a.py:1:1 TWK001 noticed collect\\na.py:2:1 TWK001 missed\\na.py:3:1 TWK001 unknown timeout\\na.py:4:1 TWK001 unexecuted\\n"
    fake = build(tmp_path / "tooweak", f"open(os.environ['TOOWEAK_VERDICTS'], 'w').write('{lines}')\n{printed}")
    verdicts = tmp_path / "fast-jobs1-1.verdicts" if saved else None
    run = measure(fake, "fast", 1, Path(sys.executable), verdicts)
    assert (run["checked"], run["noticed"], run["missed"]) == (3, 1, 1)
    assert (run["baseline"], run["mapped"], run["mapped_time"]) == (0.2, 2, 0.3)
    assert (run["confirmations"], run["confirmation_time"], run["total"]) == (1, 0.1, 0.6)
    if verdicts is not None:
        assert (verdicts.with_suffix(".stdout").read_text() + verdicts.with_suffix(".stderr").read_text()).strip()


def test_times_inside_another_message_are_not_the_times_of_the_run() -> None:
    fake = f"no reliable answer for 1 mutation, (the first ended with: {NEW.replace('0.6s', '88.0s')}): m.py:2\n"
    for real in (NEW, OLD):
        match = TIMES.search(fake + real + "\n")
        assert match is not None
        assert match["total"] == "0.6"
    assert TIMES.search(fake) is None


def test_a_build_that_writes_no_verdicts_file_fails_instead_of_reusing_an_old_one(tmp_path: Path) -> None:
    fake = build(tmp_path / "tooweak", f"print({OLD!r})")
    stale = tmp_path / "fast-jobs1-1.verdicts"
    stale.write_text("a.py:1:5 TWK001 missed\n")
    with pytest.raises(SystemExit, match="fast: .*tooweak wrote no verdicts file"):
        measure(fake, "fast", 1, Path(sys.executable), stale)
    assert not stale.exists()


def test_a_run_without_times_is_an_error(tmp_path: Path) -> None:
    fake = build(tmp_path / "tooweak", "open(os.environ['TOOWEAK_VERDICTS'], 'w').close()")
    with pytest.raises(SystemExit, match="fast: no times"):
        measure(fake, "fast", 1, Path(sys.executable))
