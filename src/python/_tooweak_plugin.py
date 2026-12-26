"""
pytest plugin that tooweak loads through `PYTEST_PLUGINS`.

Every process that runs tests writes `<pid>.json` into `TOOWEAK_OUT` once pytest unconfigures.
With `TOOWEAK_FILES`, a file of real paths one per line, it records which lines of those files
each test executed, where each test function lies, and how long each test took. With
`TOOWEAK_SELECT`, a file of node ids one per line, it runs only those, in that order; with
`TOOWEAK_SKIP`, every other collected test, in the order pytest chose. With `TOOWEAK_TARGET`, the
session stops at its first failure.
Under xdist the controller records outcomes and the workers record lines, so nothing is counted
twice; a crashed worker's test still gets its outcome. A pytest started inside a test is left
alone: the first one leaves the file `claimed` in `TOOWEAK_OUT`. The environment never changes, as a
test may compare it with an earlier copy.

With `TOOWEAK_SERVE`, the process that collected the tests runs none of them itself: forks do, one
per request of tooweak. When a fork would be unsafe, the process runs them all, as without it.
"""

from __future__ import annotations

import contextlib
import glob
import inspect
import json
import os
import sys
import types
from typing import TYPE_CHECKING

import _tooweak_fork
import pytest
from _pytest.config import ConftestImportFailure

if _tooweak_fork.server is not None:
    _tooweak_fork.server.note_files()

if TYPE_CHECKING:
    from collections.abc import Callable, Mapping
    from pathlib import Path

_CLAIMED = "claimed"


def _read_lines(variable: str) -> list[str] | None:
    path = os.environ.get(variable)
    if path is None:
        return None
    with open(path, encoding="utf-8") as file:
        return [line for line in file.read().split("\n") if line]


def _definition(item: pytest.Item, function: Callable[..., object]) -> dict[str, object]:
    """
    Return the file `item` was collected from, the file that defines its test, and the lines there.

    A method lies where the class that holds it does. Another file defines a function only if it is
    no closure: a decorator from there that hides the test leaves its wrapper.
    """
    path = defined = os.path.realpath(item.path)
    span = None
    function = inspect.unwrap(function)
    name = getattr(item, "originalname", None)
    with contextlib.suppress(OSError, TypeError):
        for holder in getattr(getattr(item, "cls", None), "__mro__", ()):
            if name in vars(holder):
                defined = os.path.realpath(inspect.getfile(holder))
                break
        file = os.path.realpath(inspect.getfile(function))
        if "<locals>" not in getattr(getattr(function, "__code__", None), "co_qualname", "<locals>"):
            defined = file
        if file == defined:
            lines, start = inspect.getsourcelines(function)
            span = [start, start + len(lines) - 1]
    return {"path": path, "defined": defined, "span": span}


class Probe:
    """One pytest session's record, written once when the session ends."""

    def __init__(self, worker: bool) -> None:
        self.worker = worker
        self.out = os.environ["TOOWEAK_OUT"]
        self.marks = os.environ.get("TOOWEAK_MARKS")
        files = _read_lines("TOOWEAK_FILES")
        self.files = None if files is None else set(files)
        self.select = _read_lines("TOOWEAK_SELECT")
        self.skip = _read_lines("TOOWEAK_SKIP")
        self.left_out = 0
        self.outcomes: dict[str, str] = {}
        self.durations: dict[str, float] = {}
        self.errors: list[str] = []
        self.lines: dict[str, dict[str, set[int]]] = {}
        self.tests: dict[str, dict[str, object]] = {}
        self.testpaths: list[str] = []
        self.current: dict[str, set[int]] | None = None
        self.known: dict[str, str] = {path: path for path in self.files or ()}
        self.realpath = os.path.realpath
        self.runs_tests = True
        self.finished = False
        self.tool: int | None = None
        self.server = None if worker else _tooweak_fork.server
        self.refused: str | None = None
        self.swapped = False
        self.shared: Path | None = None
        self.forked = False

    def pytest_sessionstart(self, session: pytest.Session) -> None:
        self.runs_tests = not session.config.pluginmanager.has_plugin("dsession")
        root = session.config.rootpath
        self.testpaths = [
            os.path.realpath(path)
            for entry in session.config.getini("testpaths")
            for path in glob.glob(str(root / entry), recursive=True) or [str(root / entry)]
        ]
        if self.files is not None and self.runs_tests and self.server is None:
            self._monitor()

    @pytest.hookimpl(tryfirst=True)
    def pytest_runtestloop(self, session: pytest.Session) -> bool | None:
        """Serve forks; `None`, in a fork or when none is safe, has pytest run the tests here."""
        server = self.server
        if server is None or session.testsfailed or session.config.option.collectonly:
            return None
        self.refused = server.refusal(session)
        server.stop_watching()
        if self.refused is not None:
            if self.runs_tests:
                self._monitor()
            return None
        self.shared = _tooweak_fork.base_temporary(session)
        for request in server.requests():
            self._begin(session, request)
            return None
        return True

    def _begin(self, session: pytest.Session, request: _tooweak_fork.Request) -> None:
        """Prepare this fork to run the tests of `request`."""
        self.forked = True
        self.out = request["out"]
        self.marks = request["marks"]
        if request["map"]:
            self._monitor()
            return
        self.files = None
        self.tests = {}
        if self.server is not None and request["target"] is not None:
            try:
                self.swapped = self.server.mutate(
                    request["target"], request["patch"], request["marks"], request["span"]
                )
            except _tooweak_fork.Refused as reason:
                self.refused = str(reason)
                _write(self.out, self._record())
                os._exit(0)
            session.config.option.maxfail = 1
        select = request["select"]
        if select is not None:
            order = {test: index for index, test in enumerate(select)}
            session.items[:] = [item for item in session.items if item.nodeid in order]
            if request["ordered"]:
                session.items.sort(key=lambda item: order[item.nodeid])

    def _monitor(self) -> None:
        """
        Watch `LINE` events of every test.

        `PY_START` has no callback: enabling it makes CPython 3.13 and 3.14 report the line of a body
        that shares its function's first line, as in `def f(): return 1`, which they otherwise skip.
        """
        monitoring = sys.monitoring
        free = [tool for tool in range(5, -1, -1) if monitoring.get_tool(tool) is None]
        if not free:
            raise pytest.UsageError("tooweak: every sys.monitoring tool id is taken")
        self.tool = free[0]
        monitoring.use_tool_id(self.tool, "tooweak")
        monitoring.register_callback(self.tool, monitoring.events.LINE, self._line)
        monitoring.set_events(self.tool, monitoring.events.LINE | monitoring.events.PY_START)

    def _line(self, code: types.CodeType, line: int | None) -> object:
        current = self.current
        if current is not None and line is not None:
            name = code.co_filename
            path = self.known.get(name)
            if path is None:
                real = self.realpath(name)
                path = self.known[name] = real if real in (self.files or ()) else ""
            if path:
                current.setdefault(path, set()).add(line)
        return sys.monitoring.DISABLE

    @pytest.hookimpl(wrapper=True, tryfirst=True)
    def pytest_collection_modifyitems(self, config: pytest.Config, items: list[pytest.Item]) -> object:
        """Record and choose the tests once every other plugin has chosen its own."""
        result = yield
        self._choose(config, items)
        return result

    def _choose(self, config: pytest.Config, items: list[pytest.Item]) -> None:
        if self.files is not None:
            for item in items:
                function = getattr(item, "function", None)
                if function is not None:
                    self.tests[item.nodeid] = _definition(item, function)
        if self.select is None and self.skip is None:
            return
        listed = {test: index for index, test in enumerate(self.select or self.skip or ())}
        only = self.select is not None
        dropped = [item for item in items if (item.nodeid in listed) != only]
        if dropped:
            self.left_out = len(dropped)
            config.hook.pytest_deselected(items=dropped)
        items[:] = [item for item in items if (item.nodeid in listed) == only]
        if only:
            items.sort(key=lambda item: listed[item.nodeid])

    @pytest.hookimpl(trylast=True)
    def pytest_runtest_logstart(self, nodeid: str) -> None:
        if self.tool is not None:
            self.current = self.lines.setdefault(nodeid, {})
            sys.monitoring.restart_events()

    @pytest.hookimpl(tryfirst=True)
    def pytest_runtest_logfinish(self) -> None:
        self.current = None

    def pytest_collectreport(self, report: pytest.CollectReport) -> None:
        if report.failed and not self.worker:
            self.errors.append(report.nodeid)

    def pytest_runtest_logreport(self, report: pytest.TestReport) -> None:
        if self.worker:
            return
        if self.files is not None:
            self.durations[report.nodeid] = self.durations.get(report.nodeid, 0.0) + report.duration
        before = self.outcomes.get(report.nodeid)
        if report.failed or before == "failed":
            self.outcomes[report.nodeid] = "failed"
        elif report.when == "call":
            passed = report.passed and not hasattr(report, "wasxfail")
            self.outcomes[report.nodeid] = "passed" if passed else "skipped"
        elif report.skipped:
            self.outcomes[report.nodeid] = "skipped"

    @pytest.hookimpl(hookwrapper=True, tryfirst=True)
    def pytest_sessionfinish(self, session: pytest.Session) -> object:
        """Stop monitoring; count the session as finished only if no finishing hook raised. A fork ends here."""
        self.current = None
        if self.tool is not None:
            sys.monitoring.set_events(self.tool, 0)
            sys.monitoring.free_tool_id(self.tool)
            self.tool = None
        if self.forked:
            _tooweak_fork.leave(session, lambda: _write(self.out, self._record()), self.shared)
        outcome = yield
        self.finished = outcome.excinfo is None

    @pytest.hookimpl(trylast=True)
    def pytest_unconfigure(self) -> None:
        if self.finished:
            _write(self.out, self._record())

    def _record(self) -> dict[str, object]:
        return {
            "outcomes": self.outcomes,
            "durations": self.durations,
            "errors": self.errors,
            "lines": {
                test: {path: sorted(lines) for path, lines in files.items()} for test, files in self.lines.items()
            },
            "tests": self.tests,
            "testpaths": self.testpaths,
            "left_out": self.left_out,
            "compiled": self.swapped or _compiled(self.marks),
            "refused": self.refused,
        }


def _compiled(marks: str | None) -> bool:
    """Whether this process compiled the mutated file: `sitecustomize` marks it by process id."""
    return marks is not None and os.path.isfile(os.path.join(marks, str(os.getpid())))


def _write(out: str, record: Mapping[str, object]) -> None:
    with open(os.path.join(out, f"{os.getpid()}.json"), "w", encoding="utf-8") as file:
        json.dump(record, file)


@pytest.hookimpl(wrapper=True, trylast=True)
def pytest_load_initial_conftests(early_config: pytest.Config) -> object:
    """
    Record a `conftest.py` that fails to import as a collection error: pytest exits before its session.

    `trylast` has pytest open the files it captures output in first.
    """
    if _tooweak_fork.server is not None:
        _tooweak_fork.server.allow_files()
    try:
        return (yield)
    except ConftestImportFailure as failure:
        out = os.environ.get("TOOWEAK_OUT")
        if out is not None and not os.path.exists(os.path.join(out, _CLAIMED)):
            error = os.path.relpath(failure.path, early_config.rootpath)
            record = {"outcomes": {}, "durations": {}, "errors": [error], "lines": {}, "tests": {}, "testpaths": []}
            record["compiled"] = _compiled(os.environ.get("TOOWEAK_MARKS"))
            try:
                _write(out, record)
            except OSError as problem:
                failure.add_note(f"tooweak could not write its record: {problem}")
        raise


def pytest_configure(config: pytest.Config) -> None:
    if sys.version_info < (3, 12):
        found = ".".join(map(str, sys.version_info[:3]))
        raise pytest.UsageError(f"tooweak needs Python 3.12 or newer, found {found}")
    worker = hasattr(config, "workerinput")
    if not worker:
        try:
            open(os.path.join(os.environ["TOOWEAK_OUT"], _CLAIMED), "x").close()
        except FileExistsError:
            return
    if os.environ.get("TOOWEAK_TARGET"):
        config.option.maxfail = 1
    config.option.xmlpath = None
    config.pluginmanager.register(Probe(worker), "tooweak-probe")
