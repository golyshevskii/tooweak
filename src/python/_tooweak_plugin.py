"""
pytest plugin that tooweak loads through `PYTEST_PLUGINS`.

Every process that runs tests writes `<pid>.json` into `TOOWEAK_OUT` once pytest unconfigures.
With `TOOWEAK_FILES`, a file of real paths one per line, it records which lines of those files
each test executed, where each test function lies, and how long each test took. With
`TOOWEAK_SELECT`, a file of node ids one per line, it deselects every other collected test; with
`TOOWEAK_ORDER` as well, it runs the rest in the listed order, else in the order pytest chose. With `TOOWEAK_TARGET`, the session stops at its first failure.
Under xdist the controller records outcomes and the workers record lines, so nothing is counted
twice; a crashed worker's test still gets its outcome. A pytest started inside a test is left
alone.
"""

from __future__ import annotations

import glob
import inspect
import json
import os
import sys
import types
from typing import TYPE_CHECKING

import pytest
from _pytest.config import ConftestImportFailure

if TYPE_CHECKING:
    from collections.abc import Mapping

_CLAIMED = "TOOWEAK_CLAIMED"


def _read_lines(variable: str) -> list[str] | None:
    path = os.environ.get(variable)
    if path is None:
        return None
    with open(path, encoding="utf-8") as file:
        return [line for line in file.read().splitlines() if line]


def _span(item: pytest.Item) -> list[int] | None:
    function = getattr(item, "function", None)
    if function is None:
        return None
    try:
        lines, start = inspect.getsourcelines(inspect.unwrap(function))
    except (OSError, TypeError):
        return None
    return [start, start + len(lines) - 1]


class Probe:
    """One pytest session's record, written once when the session ends."""

    def __init__(self, worker: bool) -> None:
        self.worker = worker
        self.out = os.environ["TOOWEAK_OUT"]
        files = _read_lines("TOOWEAK_FILES")
        self.files = None if files is None else set(files)
        self.select = _read_lines("TOOWEAK_SELECT")
        self.ordered = bool(os.environ.get("TOOWEAK_ORDER"))
        self.outcomes: dict[str, str] = {}
        self.durations: dict[str, float] = {}
        self.errors: list[str] = []
        self.lines: dict[str, dict[str, set[int]]] = {}
        self.tests: dict[str, dict[str, object]] = {}
        self.testpaths: list[str] = []
        self.current: dict[str, set[int]] | None = None
        self.known: dict[str, str] = {}
        self.runs_tests = True
        self.finished = False
        self.tool: int | None = None

    def pytest_sessionstart(self, session: pytest.Session) -> None:
        self.runs_tests = not session.config.pluginmanager.has_plugin("dsession")
        root = session.config.rootpath
        self.testpaths = [
            os.path.realpath(path)
            for entry in session.config.getini("testpaths")
            for path in glob.glob(str(root / entry), recursive=True) or [str(root / entry)]
        ]
        if self.files is not None and self.runs_tests:
            self._monitor()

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
                real = os.path.realpath(name)
                path = self.known[name] = real if real in (self.files or ()) else ""
            if path:
                current.setdefault(path, set()).add(line)
        return sys.monitoring.DISABLE

    @pytest.hookimpl(trylast=True)
    def pytest_collection_modifyitems(self, config: pytest.Config, items: list[pytest.Item]) -> None:
        if self.files is not None:
            for item in items:
                self.tests[item.nodeid] = {"path": os.path.realpath(item.path), "span": _span(item)}
        if self.select is not None:
            order = {test: index for index, test in enumerate(self.select)}
            dropped = [item for item in items if item.nodeid not in order]
            if dropped:
                config.hook.pytest_deselected(items=dropped)
            items[:] = [item for item in items if item.nodeid in order]
            if self.ordered:
                items.sort(key=lambda item: order[item.nodeid])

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

    @pytest.hookimpl(hookwrapper=True)
    def pytest_sessionfinish(self) -> object:
        """Stop monitoring; count the session as finished only if no finishing hook raised."""
        self.current = None
        if self.tool is not None:
            sys.monitoring.set_events(self.tool, 0)
            sys.monitoring.free_tool_id(self.tool)
            self.tool = None
        outcome = yield
        self.finished = outcome.excinfo is None

    @pytest.hookimpl(trylast=True)
    def pytest_unconfigure(self) -> None:
        if not self.finished:
            return
        record = {
            "outcomes": self.outcomes,
            "durations": self.durations,
            "errors": self.errors,
            "lines": {
                test: {path: sorted(lines) for path, lines in files.items()} for test, files in self.lines.items()
            },
            "tests": self.tests,
            "testpaths": self.testpaths,
            "compiled": _compiled(),
        }
        _write(self.out, record)


def _compiled() -> bool:
    """Whether this process compiled the mutated file: `sitecustomize` marks it by process id."""
    marks = os.environ.get("TOOWEAK_MARKS")
    return marks is not None and os.path.isfile(os.path.join(marks, str(os.getpid())))


def _write(out: str, record: Mapping[str, object]) -> None:
    with open(os.path.join(out, f"{os.getpid()}.json"), "w", encoding="utf-8") as file:
        json.dump(record, file)


@pytest.hookimpl(wrapper=True)
def pytest_load_initial_conftests(early_config: pytest.Config) -> object:
    """Record a `conftest.py` that fails to import as a collection error: pytest exits before its session."""
    try:
        return (yield)
    except ConftestImportFailure as failure:
        out = os.environ.get("TOOWEAK_OUT")
        if out is not None and not os.environ.get(_CLAIMED):
            error = os.path.relpath(failure.path, early_config.rootpath)
            record = {"outcomes": {}, "durations": {}, "errors": [error], "lines": {}, "tests": {}, "testpaths": []}
            record["compiled"] = _compiled()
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
        if os.environ.get(_CLAIMED):
            return
        os.environ[_CLAIMED] = "1"
    if os.environ.get("TOOWEAK_TARGET"):
        config.option.maxfail = 1
    config.pluginmanager.register(Probe(worker), "tooweak-probe")
