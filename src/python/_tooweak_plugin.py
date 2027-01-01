"""
pytest plugin that tooweak loads through `PYTEST_PLUGINS`.

Every process that runs tests writes `<pid>.json` into `TOOWEAK_OUT` once pytest unconfigures. These
variables name files with one entry per line:

- `TOOWEAK_FILES`: real paths; records the lines of them each test and shared fixture executed.
- `TOOWEAK_KNOWN`: ids of the first run, for tests with new ones.
- `TOOWEAK_SELECT`: node ids; runs only those, in that order.

Under xdist the controller records outcomes and the workers lines, so nothing is counted twice. A
pytest started inside a test is left alone: the first one leaves the file `claimed` in `TOOWEAK_OUT`.
The environment never changes, as a test may compare it with an earlier copy.

With `TOOWEAK_SERVE`, forks of the process that collected the tests run them, one per request of
tooweak. When a fork would be unsafe, the process runs them all, as without it.
"""

from __future__ import annotations

import contextlib
import glob
import inspect
import json
import os
import sys
import types
from typing import TYPE_CHECKING, NamedTuple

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
    """Return the file `item` was collected from, the file that defines its test, and the lines there."""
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
        # A closure from another file is the wrapper of a decorator that hides the test.
        if "<locals>" not in getattr(getattr(function, "__code__", None), "co_qualname", "<locals>"):
            defined = file
        if file == defined:
            lines, start = inspect.getsourcelines(function)
            span = [start, start + len(lines) - 1]
    return {"path": path, "defined": defined, "span": span}


def _renamed(known: list[str], collected: list[str]) -> dict[str, str]:
    """
    Return the id in `known` of each test that has another one now.

    The new ids of a function stand for its gone ones in order, if there are as many.
    """

    def by_function(tests: list[str], others: list[str]) -> dict[str, list[str]]:
        found: dict[str, list[str]] = {}
        left = set(others)
        for test in tests:
            if test not in left:
                # A directory may have a bracket in its name.
                path, _, name = test.partition("::")
                found.setdefault(f"{path}::{name.partition('[')[0]}", []).append(test)
        return found

    gone = by_function(known, collected)
    new = by_function(collected, known)
    return {
        test: before
        for function, tests in new.items()
        if len(tests) == len(gone.get(function, ()))
        for test, before in zip(tests, gone[function], strict=True)
    }


class Setup(NamedTuple):
    """One setup of a fixture that tests share."""

    lines: dict[str, set[int]]
    tests: list[str]


class Probe:
    """One pytest session's record, written once when the session ends."""

    def __init__(self, worker: bool) -> None:
        self.worker = worker
        self.out = os.environ["TOOWEAK_OUT"]
        self.marks = os.environ.get("TOOWEAK_MARKS")
        files = _read_lines("TOOWEAK_FILES")
        self.files = None if files is None else set(files)
        self.select = _read_lines("TOOWEAK_SELECT")
        self.first = _read_lines("TOOWEAK_KNOWN") or []
        self.renamed: dict[str, str] = {}
        self.collected: list[str] = []
        self.left_out = 0
        self.outcomes: dict[str, str] = {}
        self.durations: dict[str, float] = {}
        self.errors: list[str] = []
        self.lines: dict[str, dict[str, set[int]]] = {}
        self.tests: dict[str, dict[str, object]] = {}
        self.setups: list[Setup] = []
        # The last setup of each fixture and those of the fixtures it overrides.
        self.behind: dict[object, list[Setup]] = {}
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
            session.items[:] = [item for item in session.items if self._id(item) in order]
            if request["ordered"]:
                session.items.sort(key=lambda item: order[self._id(item)])

    def _monitor(self) -> None:
        self.tool = _tooweak_fork.watch_lines("tooweak", self._line)
        if self.tool is None:
            raise pytest.UsageError("tooweak: every sys.monitoring tool id is taken")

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
        # Every other plugin has chosen its own tests by then.
        result = yield
        self._choose(config, items)
        return result

    def _id(self, test: pytest.Item | pytest.TestReport) -> str:
        return self.renamed.get(test.nodeid, test.nodeid)

    def _choose(self, config: pytest.Config, items: list[pytest.Item]) -> None:
        collected = [item.nodeid for item in items]
        if self.first:
            self.renamed = _renamed(self.first, collected)
        if self.files is not None:
            self.collected = collected
            for item in items:
                function = getattr(item, "function", None)
                if function is not None:
                    self.tests[item.nodeid] = _definition(item, function)
        if self.select is None:
            return
        listed = {test: index for index, test in enumerate(self.select)}
        dropped = [item for item in items if self._id(item) not in listed]
        if dropped:
            self.left_out = len(dropped)
            config.hook.pytest_deselected(items=dropped)
        items[:] = [item for item in items if self._id(item) in listed]
        items.sort(key=lambda item: listed[self._id(item)])

    @pytest.hookimpl(trylast=True)
    def pytest_runtest_logstart(self, nodeid: str) -> None:
        if self.tool is not None:
            self.current = self.lines.setdefault(nodeid, {})
            sys.monitoring.restart_events()

    @pytest.hookimpl(tryfirst=True)
    def pytest_runtest_logfinish(self) -> None:
        self.current = None

    @pytest.hookimpl(wrapper=True, tryfirst=True)
    def pytest_fixture_setup(self, fixturedef: pytest.FixtureDef[object], request: pytest.FixtureRequest) -> object:
        test = self.current
        if test is None:
            return (yield)
        own = []
        if request.scope != "function":
            own.append(Setup({}, []))
            self.setups += own
            self.current = own[0].lines
            # Each line is reported once until then.
            if test:
                sys.monitoring.restart_events()
        try:
            return (yield)
        finally:
            self.current = test
            for setup in own:
                for path, lines in setup.lines.items():
                    test.setdefault(path, set()).update(lines)
            # Only now is the fixture it overrides active, if it asked for that by name.
            self.behind[fixturedef] = own + self.behind.get(_active(request).get(fixturedef.argname), [])

    @pytest.hookimpl(tryfirst=True)
    def pytest_runtest_teardown(self, item: pytest.Item) -> None:
        # The test may have asked for a fixture in its body.
        if self.current is not None:
            for fixturedef in _active(getattr(item, "_request", None)).values():
                for setup in self.behind.get(fixturedef, ()):
                    setup.tests.append(item.nodeid)

    def pytest_collectreport(self, report: pytest.CollectReport) -> None:
        if report.failed and not self.worker:
            self.errors.append(report.nodeid)

    def pytest_runtest_logreport(self, report: pytest.TestReport) -> None:
        if self.worker:
            return
        if self.files is not None:
            self.durations[report.nodeid] = self.durations.get(report.nodeid, 0.0) + report.duration
        test = self._id(report)
        before = self.outcomes.get(test)
        if report.failed or before == "failed":
            self.outcomes[test] = "failed"
        elif report.when == "call":
            passed = report.passed and not hasattr(report, "wasxfail")
            self.outcomes[test] = "passed" if passed else "skipped"
        elif report.skipped:
            self.outcomes[test] = "skipped"

    @pytest.hookimpl(hookwrapper=True, tryfirst=True)
    def pytest_sessionfinish(self, session: pytest.Session) -> object:
        self.current = None
        _tooweak_fork.stop_watching(self.tool)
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
            "fixtures": [
                {"lines": {path: sorted(lines) for path, lines in setup.lines.items()}, "tests": setup.tests}
                for setup in self.setups
                if setup.lines
            ],
            "tests": self.tests,
            "collected": self.collected,
            "testpaths": self.testpaths,
            "left_out": self.left_out,
            "compiled": self.swapped or _compiled(self.marks),
            "refused": self.refused,
        }


def _active(request: object) -> dict[str, object]:
    """Return the fixtures the test of `request` has used so far, by name."""
    return getattr(request, "_fixture_defs", {})


def _compiled(marks: str | None) -> bool:
    # `sitecustomize` marks each process that compiled the mutated file by its PID.
    return marks is not None and os.path.isfile(os.path.join(marks, str(os.getpid())))


def _write(out: str, record: Mapping[str, object]) -> None:
    with open(os.path.join(out, f"{os.getpid()}.json"), "w", encoding="utf-8") as file:
        json.dump(record, file)


# `trylast` has pytest open the files it captures output in first.
@pytest.hookimpl(wrapper=True, trylast=True)
def pytest_load_initial_conftests(early_config: pytest.Config) -> object:
    """Record a `conftest.py` that fails to import as a collection error: pytest exits before its session."""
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
