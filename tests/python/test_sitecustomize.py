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
    (tmp_path / "project").mkdir()
    (tmp_path / "project" / "target.py").write_text("VALUE = 1\n")
    (tmp_path / "project" / "other.py").write_text("VALUE = 1\n")
    (tmp_path / "patch.txt").write_text("VALUE = 2\n")
    (tmp_path / "marks").mkdir()
    return tmp_path


def python(
    project: Path,
    code: str,
    target: str | None = "target.py",
    path: list[Path] | None = None,
    flags: tuple[str, ...] = (),
) -> str:
    environment = {key: value for key, value in os.environ.items() if not key.startswith("TOOWEAK_")}
    environment["PYTHONPATH"] = os.pathsep.join(str(entry) for entry in [SRC, *(path or [])])
    if target is not None:
        environment["TOOWEAK_TARGET"] = os.path.realpath(project / "project" / target)
        environment["TOOWEAK_PATCH"] = str(project / "patch.txt")
        environment["TOOWEAK_MARKS"] = str(project / "marks")
    for variable in OWN:
        environment.pop(variable, None)
    done = subprocess.run(
        [sys.executable, *flags, "-c", code],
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


def test_the_target_behind_a_link_imports_the_patch_while_a_test_mocks_open_and_realpath(project: Path) -> None:
    (project / "link").symlink_to(project / "project")
    code = (
        "import sys\n"
        "from unittest.mock import patch\n"
        "sys.path.insert(0, '../link')\n"
        "with patch('builtins.open'), patch('os.path.realpath'):\n"
        "    import target\n"
        "print(target.VALUE)"
    )
    assert python(project, code) == "2"
    assert len(marks(project)) == 1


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


LOADER = """
import importlib.machinery, importlib.util, os
class Loader(importlib.machinery.SourceFileLoader):
    {body}
spec = importlib.util.spec_from_file_location("target", "target.py", loader=Loader("target", os.path.abspath("target.py")))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
print(module.VALUE)
"""


@pytest.mark.parametrize(
    "body",
    [
        "source_to_code = staticmethod(lambda data, path, *_, **__: compile(data, path, 'exec'))",
        "get_code = lambda self, name: self.source_to_code(self.get_data(self.path), self.path)",
    ],
)
def test_a_loader_that_compiles_on_its_own_leaves_a_mark(project: Path, body: str) -> None:
    assert python(project, LOADER.format(body=body)) == "2"
    assert len(marks(project)) == 1


def test_a_loader_that_returns_the_old_bytecode_leaves_no_mark(project: Path) -> None:
    assert python(project, "import target; print(target.VALUE)", target=None) == "1"
    body = "path_stats = lambda self, path: dict(mtime=os.stat(path).st_mtime, size=os.stat(path).st_size)"
    assert python(project, LOADER.format(body=body)) == "1"
    assert marks(project) == []


@pytest.mark.parametrize("name", ["target.__file__", "'target.py'", "'../link/target.py'"])
def test_linecache_reads_the_patch_by_every_name(project: Path, name: str) -> None:
    (project / "link").symlink_to(project / "project")
    code = f"import linecache, target; print(linecache.getline({name}, 1), end='')"
    assert python(project, code) == "VALUE = 2"


def test_linecache_finds_the_patch_through_the_import_path(project: Path) -> None:
    code = "import linecache, os; os.chdir('/'); print(linecache.getline('target.py', 1), end='')"
    assert python(project, code, path=[project / "project"]) == "VALUE = 2"


def test_linecache_forgets_what_a_caller_did_to_its_lines(project: Path) -> None:
    code = (
        "import linecache, target; linecache.getlines(target.__file__).clear(); linecache.clearcache(); "
        "print(linecache.getlines(target.__file__))"
    )
    assert python(project, code) == "['VALUE = 2\\n']"


@pytest.mark.parametrize("name", ["<string>", "a\\x00.py", ""])
def test_linecache_treats_other_names_as_before(project: Path, name: str) -> None:
    code = f"import linecache, os; os.getcwd = None; print(linecache.getlines('{name}'))"
    assert python(project, code) == "[]"


def test_an_encoding_the_project_registers_later_does_not_stop_the_patch(project: Path) -> None:
    (project / "project" / "target.py").write_text("# coding: own\nVALUE = 1\n")
    (project / "patch.txt").write_text("# coding: own\nVALUE = 2\n")
    code = (
        "import codecs; codecs.register(lambda name: codecs.lookup('utf-8') if name == 'own' else None); "
        "import linecache, target; print(target.VALUE, linecache.getline(target.__file__, 2), end='')"
    )
    assert python(project, code) == "2 VALUE = 2"


def test_a_child_of_a_fork_gets_the_patch_even_next_to_a_json_module(project: Path) -> None:
    (project / "project" / "json.py").write_text("")
    named = [os.path.realpath(project / "project" / "target.py"), project / "patch.txt", project / "marks"]
    (project / "fork").write_bytes(b"\0".join(os.fsencode(path) for path in named))
    code = "import subprocess, sys; print(subprocess.check_output([sys.executable, '-c', {child!r}], text=True))"
    child = "import target; print(target.VALUE)"
    setup = f"import os; os.environ['TOOWEAK_FORK'] = {str(project / 'fork')!r}; "
    assert python(project, setup + code.format(child=child), target=None, path=[project / "project"]) == "2"
    assert len(marks(project)) == 1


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


def test_a_module_pytest_loads_as_a_plugin_imports_the_patch(project: Path) -> None:
    (project / "project" / "conftest.py").write_text('pytest_plugins = ["target"]\n')
    (project / "project" / "test_value.py").write_text(
        "import importlib.resources, target\n\ndef test_value():\n"
        "    print(target.VALUE, importlib.resources.files(target).is_dir())\n"
    )
    code = "import pytest, sys; sys.exit(pytest.main(['-q', '-s', '-p', 'no:cacheprovider', 'test_value.py']))"
    assert python(project, code).splitlines()[0] == "2 True"
    assert marks(project)


@pytest.mark.parametrize("flags", [(), ("-O",)])
def test_pytest_rewrites_the_assertions_of_a_mutated_plugin(project: Path, flags: tuple[str, ...]) -> None:
    (project / "project" / "target.py").write_text("def check(x):\n    assert x > 0\n")
    (project / "patch.txt").write_text("def check(x):\n    assert x > 1\n")
    (project / "project" / "conftest.py").write_text('pytest_plugins = ["target"]\n')
    (project / "project" / "test_check.py").write_text(
        "import pytest, target\n\ndef test_check():\n"
        "    with pytest.raises(AssertionError, match='assert 1 > 1'):\n        target.check(1)\n"
    )
    code = "import pytest, sys; sys.exit(pytest.main(['-q', '-p', 'no:cacheprovider', 'test_check.py']))"
    assert "1 passed" in python(project, code, flags=flags)
    assert marks(project)


def test_a_plugin_is_mutated_when_pytest_was_imported_before_this_module(project: Path) -> None:
    (project / "project" / "conftest.py").write_text('pytest_plugins = ["target"]\n')
    (project / "project" / "test_value.py").write_text("import target\n\ndef test_value():\n    print(target.VALUE)\n")
    variables = {
        "TOOWEAK_TARGET": os.path.realpath(project / "project" / "target.py"),
        "TOOWEAK_PATCH": str(project / "patch.txt"),
        "TOOWEAK_MARKS": str(project / "marks"),
    }
    code = (
        f"import os, runpy, sys, pytest; os.environ.update({variables!r}); "
        f"runpy.run_path({str(SRC / 'sitecustomize.py')!r}); "
        "sys.exit(pytest.main(['-q', '-s', '-p', 'no:cacheprovider', 'test_value.py']))"
    )
    assert python(project, code, target=None).splitlines()[0] == "2"
    assert marks(project)


SCRIPT = '''#!{python}
"""Doc."""

from __future__ import annotations

import multiprocessing
import runpy
import sys

import other

VALUE = 1


def value(_: int) -> int:
    return VALUE


if __name__ == "__main__":
    print(VALUE, other.VALUE, __doc__, __file__, __spec__, __package__, globals().get("__cached__"), value.__annotations__)
    print(sys.argv, sys.path, sys.modules["__main__"].__dict__ is globals())
    if "spawn" in sys.argv:
        with multiprocessing.get_context("spawn").Pool(1) as pool:
            print(pool.map(value, [0]))
    if "again" in sys.argv:
        print(runpy.run_path(__file__, run_name="tool")["__package__"], sys.path)
    sys.exit(VALUE)
'''
RUN_PATH = "import runpy, sys; {before}found = runpy.run_path({path!r}, run_name={name!r}); print(found['VALUE'], found['__loader__'], sys.path)"


def ran(project: Path, command: list[str], cwd: str, **served: str) -> tuple[int, str, str]:
    environment = {key: value for key, value in os.environ.items() if not key.startswith("TOOWEAK_")}
    environment |= {"PYTHONPATH": str(SRC), "PYTHONDONTWRITEBYTECODE": "1"} | served
    for variable in OWN:
        environment.pop(variable, None)
    done = subprocess.run(
        command, cwd=project / cwd, env=environment, capture_output=True, text=True, timeout=60, check=False
    )
    return done.returncode, done.stdout, done.stderr


@pytest.mark.parametrize(
    ("command", "cwd"),
    [
        (["{python}", "target.py", "a", "b"], "project"),
        (["{python}", "project/target.py"], "."),
        (["{python}", "{root}/project/target.py"], "marks"),
        (["{python}", "link.py"], "links"),
        (["{root}/project/target.py", "c"], "."),
        (["{python}", "target.py", "spawn"], "project"),
        (["{python}", "target.py", "again"], "project"),
        (["{python}", "-c", RUN_PATH.format(before="", path="target.py", name="__main__")], "project"),
        (["{python}", "-c", RUN_PATH.format(before="", path="target.py", name="tool")], "project"),
        (
            [
                "{python}",
                "-c",
                RUN_PATH.format(before="sys.argv = ['target.py', 'x']; ", path="target.py", name="tool"),
            ],
            "project",
        ),
    ],
)
def test_a_file_run_by_its_path_runs_the_patch_as_if_it_were_on_disk(
    project: Path, command: list[str], cwd: str
) -> None:
    target, text = project / "project" / "target.py", SCRIPT.replace("{python}", sys.executable)
    patched = text.replace("VALUE = 1", "VALUE = 2")
    (project / "patch.txt").write_text(patched)
    (project / "links").mkdir()
    (project / "links" / "link.py").symlink_to(target)
    command = [part.replace("{python}", sys.executable).replace("{root}", str(project)) for part in command]
    target.write_text(patched)
    target.chmod(0o755)
    on_disk = ran(project, command, cwd)
    target.write_text(text)
    served = ran(
        project,
        command,
        cwd,
        TOOWEAK_TARGET=os.path.realpath(target),
        TOOWEAK_PATCH=str(project / "patch.txt"),
        TOOWEAK_MARKS=str(project / "marks"),
    )
    assert on_disk[1].startswith("2 "), on_disk
    assert served == on_disk
    assert marks(project)


def test_a_path_run_before_the_fork_runs_the_patch_after_it(project: Path) -> None:
    code = (
        "import runpy, sys; run = lambda: runpy.run_path('target.py')['VALUE']; before = run(); "
        f"runpy.run_path({str(SRC / 'sitecustomize.py')!r})['_install'](*sys.argv[1:]); print(before, run())"
    )
    target = os.path.realpath(project / "project" / "target.py")
    command = [sys.executable, "-c", code, target, str(project / "patch.txt"), str(project / "marks")]
    assert ran(project, command, "project") == (0, "1 2\n", "")


def test_with_a_safe_path_a_script_does_not_find_its_neighbour(project: Path) -> None:
    target = project / "project" / "target.py"
    target.write_text("import other\n")
    (project / "patch.txt").write_text("import other  # patched\n")
    served = {"TOOWEAK_PATCH": str(project / "patch.txt"), "TOOWEAK_MARKS": str(project / "marks")}
    code, _, error = ran(
        project, [sys.executable, "-P", "target.py"], "project", TOOWEAK_TARGET=os.path.realpath(target), **served
    )
    assert code == 1
    assert "No module named 'other'" in error


@pytest.mark.parametrize("order", [("project", "twin"), ("twin", "project")])
def test_a_relative_path_is_the_target_only_in_its_directory(project: Path, order: tuple[str, str]) -> None:
    (project / "twin").mkdir()
    (project / "twin" / "target.py").write_text("VALUE = 3\n")
    code = (
        "import os, runpy, sys\nfor name in sys.argv[1:]:\n"
        "    os.chdir('../' + name); print(name, runpy.run_path('target.py')['VALUE'])"
    )
    served = {"TOOWEAK_PATCH": str(project / "patch.txt"), "TOOWEAK_MARKS": str(project / "marks")}
    target = os.path.realpath(project / "project" / "target.py")
    done = ran(project, [sys.executable, "-c", code, *order], "project", TOOWEAK_TARGET=target, **served)
    values = {"project": 2, "twin": 3}
    assert done == (0, "".join(f"{name} {values[name]}\n" for name in order), "")


def test_the_hook_takes_only_the_main_module_of_the_target(project: Path) -> None:
    code = (
        "import sys; hook = sys.path_hooks[-1]; print(hook('target.py').find_spec('other'))\n"
        "try: hook('other.py')\nexcept ImportError: print('refused')"
    )
    assert python(project, code) == "None\nrefused"


def test_another_file_run_by_its_path_keeps_its_text(project: Path) -> None:
    (project / "project" / "script.py").write_text("import target\n\nVALUE = 1\nprint(VALUE, target.VALUE)\n")
    served = {"TOOWEAK_PATCH": str(project / "patch.txt"), "TOOWEAK_MARKS": str(project / "marks")}
    target = os.path.realpath(project / "project" / "target.py")
    assert ran(project, [sys.executable, "script.py"], "project", TOOWEAK_TARGET=target, **served) == (0, "1 2\n", "")
