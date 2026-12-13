from __future__ import annotations

import os
import subprocess
import sys
from typing import TYPE_CHECKING

import pytest
from conftest import OWN, SRC

if TYPE_CHECKING:
    from pathlib import Path


@pytest.fixture
def project(tmp_path: Path) -> Path:
    """Create a module `target` that says 1, a patch that says 2, and an empty marks directory."""
    (tmp_path / "project").mkdir()
    (tmp_path / "project" / "target.py").write_text("VALUE = 1\n")
    (tmp_path / "project" / "other.py").write_text("VALUE = 1\n")
    (tmp_path / "patch.txt").write_text("VALUE = 2\n")
    (tmp_path / "marks").mkdir()
    return tmp_path


def python(project: Path, code: str, target: str | None = "target.py", path: list[Path] | None = None) -> str:
    environment = {key: value for key, value in os.environ.items() if not key.startswith("TOOWEAK_")}
    environment["PYTHONPATH"] = os.pathsep.join(str(entry) for entry in [SRC, *(path or [])])
    if target is not None:
        environment["TOOWEAK_TARGET"] = os.path.realpath(project / "project" / target)
        environment["TOOWEAK_PATCH"] = str(project / "patch.txt")
        environment["TOOWEAK_MARKS"] = str(project / "marks")
    for variable in OWN:
        environment.pop(variable, None)
    done = subprocess.run(
        [sys.executable, "-c", code],
        cwd=project / "project",
        env=environment,
        capture_output=True,
        text=True,
        check=True,
    )
    assert done.stderr == ""
    return done.stdout.strip()


def marks(project: Path) -> list[str]:
    return sorted(path.name for path in (project / "marks").iterdir())


def test_the_target_imports_the_patch_and_its_process_leaves_a_mark(project: Path) -> None:
    pid = python(project, "import os, target; print(target.VALUE, os.getpid())").split()
    assert pid[0] == "2"
    assert marks(project) == [pid[1]]


def test_other_modules_and_runs_without_a_target_are_untouched(project: Path) -> None:
    assert python(project, "import other; print(other.VALUE)") == "1"
    assert python(project, "import target; print(target.VALUE)", target=None) == "1"
    assert marks(project) == []


def test_reading_the_source_without_importing_leaves_no_mark(project: Path) -> None:
    code = "import importlib.util; print(importlib.util.find_spec('target').loader.get_source('target').strip())"
    assert python(project, code) == "VALUE = 2"
    assert marks(project) == []


def test_the_bytecode_cache_of_the_target_is_neither_read_nor_written(project: Path) -> None:
    assert python(project, "import target; print(target.VALUE)", target=None) == "1"
    cache = next((project / "project" / "__pycache__").glob("target.*.pyc"))
    before = cache.read_bytes()
    assert python(project, "import target; print(target.VALUE)") == "2"
    assert cache.read_bytes() == before
    assert python(project, "import target; print(target.VALUE)", target=None) == "1"


def test_a_child_interpreter_inherits_the_patch(project: Path) -> None:
    code = "import subprocess, sys; print(subprocess.run([sys.executable, '-c', 'import target; print(target.VALUE)'], capture_output=True, text=True).stdout.strip())"
    assert python(project, code, path=[project / "project"]) == "2"
    assert len(marks(project)) == 1


def test_a_path_through_a_symlink_still_reaches_the_target(project: Path) -> None:
    (project / "link").symlink_to(project / "project")
    code = (
        "import sys; sys.path.insert(0, '../link'); import target; print(target.__file__.split('/')[-2], target.VALUE)"
    )
    assert python(project, code) == "link 2"


def test_the_next_sitecustomize_runs_and_stays_importable(project: Path) -> None:
    site = project / "site"
    site.mkdir()
    (site / "sitecustomize.py").write_text("SETTING = 'project'\n")
    code = "import sitecustomize, target; print(sitecustomize.SETTING, target.VALUE)"
    assert python(project, code, path=[site]) == "project 2"
