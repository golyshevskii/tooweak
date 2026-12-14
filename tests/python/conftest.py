"""Runs the embedded Python the way tooweak does: in fresh processes, with the files it writes."""

from __future__ import annotations

import json
import os
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

if TYPE_CHECKING:
    from collections.abc import Callable, Iterable

SRC = Path(__file__).resolve().parents[2] / "src" / "python"
OWN = ("TOOWEAK_CLAIMED", "TOOWEAK_FILES", "TOOWEAK_SELECT", "TOOWEAK_ORDER", "TOOWEAK_OUT")


@dataclass
class Probed:
    """One pytest run under the plugin and the records its processes wrote."""

    result: pytest.RunResult
    records: list[dict[str, Any]]
    lines: dict[str, dict[str, set[int]]] = field(default_factory=dict)
    outcomes: dict[str, str] = field(default_factory=dict)

    def __post_init__(self) -> None:
        for record in self.records:
            self.outcomes.update(record["outcomes"])
            for test, files in record["lines"].items():
                merged = self.lines.setdefault(test, {})
                for path, lines in files.items():
                    merged.setdefault(Path(path).name, set()).update(lines)


@pytest.fixture
def probe(
    pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch, tmp_path_factory: pytest.TempPathFactory
) -> Callable[..., Probed]:
    """Run pytest in `pytester.path` with the plugin, as tooweak's baseline and mutant runs do."""
    for variable in OWN:
        monkeypatch.delenv(variable, raising=False)
    monkeypatch.setenv("PYTHONPATH", os.pathsep.join(filter(None, [str(SRC), os.environ.get("PYTHONPATH")])))
    monkeypatch.setenv("PYTEST_PLUGINS", "_tooweak_plugin")

    def run(
        *args: str, files: Iterable[str] = (), select: Iterable[str] | None = None, ordered: bool = False
    ) -> Probed:
        lists = tmp_path_factory.mktemp("lists")
        out = tmp_path_factory.mktemp("out")
        monkeypatch.setenv("TOOWEAK_OUT", str(out))
        listed = [os.path.realpath(pytester.path / name) for name in files]
        if listed:
            (lists / "files").write_text("\n".join(listed) + "\n")
            monkeypatch.setenv("TOOWEAK_FILES", str(lists / "files"))
        else:
            monkeypatch.delenv("TOOWEAK_FILES", raising=False)
        if select is None:
            monkeypatch.delenv("TOOWEAK_SELECT", raising=False)
        else:
            (lists / "select").write_text("".join(f"{test}\n" for test in select))
            monkeypatch.setenv("TOOWEAK_SELECT", str(lists / "select"))
        if ordered:
            monkeypatch.setenv("TOOWEAK_ORDER", "1")
        else:
            monkeypatch.delenv("TOOWEAK_ORDER", raising=False)
        result = pytester.runpytest_subprocess(*args)
        records = [json.loads(path.read_text()) for path in sorted(out.glob("*.json"))]
        return Probed(result, records)

    return run
