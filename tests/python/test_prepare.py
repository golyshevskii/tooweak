"""`corpus/prepare.py`: a ready volume is kept, and a failed step is named and stops the record."""

from __future__ import annotations

import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import TYPE_CHECKING

import prepare
from records import Record

if TYPE_CHECKING:
    import pytest

LOCK = "editables==0.6 \\\n    --hash=sha256:" + "1" * 64 + "\n"
Box = Callable[..., subprocess.CompletedProcess[str]]


def item(tmp_path: Path) -> Record:
    (tmp_path / "locks").mkdir()
    (tmp_path / "locks" / "owner-a.txt").write_text(LOCK)
    return Record("owner/a", "random", "tests", 1, "a" * 40, "b" * 40, 60, "0" * 16, root=tmp_path)


def boxes(
    answers: dict[str, subprocess.CompletedProcess[str]],
) -> tuple[list[tuple[str, tuple[str, ...], str | None]], Box]:
    calls: list[tuple[str, tuple[str, ...], str | None]] = []
    steps = {prepare.FETCH: "fetch", prepare.BUILD: "build", prepare.SUITE: "tests"}

    def box(
        volume: str, mode: list[str], script: str, *args: str, stdin: str | None = None
    ) -> subprocess.CompletedProcess[str]:
        step = steps.get(script, "mark")
        calls.append((step, args, stdin))
        return answers.get(step, subprocess.CompletedProcess([], 0, "", ""))

    return calls, box


def test_a_volume_marked_with_the_record_is_kept(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    record = item(tmp_path)
    calls, box = boxes({"mark": subprocess.CompletedProcess([], 0, prepare.key(record) + "\n", "")})
    monkeypatch.setattr(prepare, "box", box)
    assert prepare.prepare(record, fresh=False) is None
    assert [call[0] for call in calls] == ["mark"]


def test_a_fresh_or_unmarked_volume_goes_through_every_step_with_the_record(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    record = item(tmp_path)
    calls, box = boxes({"mark": subprocess.CompletedProcess([], 0, prepare.key(record), "")})
    monkeypatch.setattr(prepare, "box", box)
    assert prepare.prepare(record, fresh=True) is None
    assert calls == [
        ("fetch", ("owner/a", "a" * 40, "b" * 40), LOCK),
        ("build", (), None),
        ("tests", ("60", "0" * 16, prepare.key(record)), None),
    ]


def test_a_failed_step_is_named_and_the_next_ones_do_not_run(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    calls, box = boxes({"build": subprocess.CompletedProcess([], 3, "", "the install changed the tree")})
    monkeypatch.setattr(prepare, "box", box)
    assert prepare.prepare(item(tmp_path), fresh=False) == "build: the install changed the tree"
    assert [call[0] for call in calls] == ["mark", "fetch", "build"]
