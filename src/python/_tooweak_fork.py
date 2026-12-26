from __future__ import annotations

import contextlib
import gc
import json
import os
import shutil
import signal
import stat
import sys
import types
from typing import TYPE_CHECKING, NoReturn, TypedDict

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator
    from pathlib import Path

    import pytest

_NAME = "tooweak-server"
_HOLDERS = {
    types.FunctionType: "__code__",
    types.GeneratorType: "gi_code",
    types.CoroutineType: "cr_code",
    types.AsyncGeneratorType: "ag_code",
}


class Request(TypedDict):
    out: str
    map: bool
    target: str | None
    patch: str
    marks: str
    span: tuple[int, int]
    select: list[str] | None
    ordered: bool


class Refused(Exception):
    pass


def _files(unnamed: bool = True) -> set[tuple[int, int]]:
    found = set()
    for name in os.listdir("/dev/fd"):
        with contextlib.suppress(OSError):
            status = os.fstat(int(name))
            temporary = stat.S_ISREG(status.st_mode) and not status.st_nlink
            if not stat.S_ISCHR(status.st_mode) and (unnamed or not temporary):
                found.add((status.st_dev, status.st_ino))
    return found


def _nested(code: types.CodeType) -> list[types.CodeType]:
    return [const for const in code.co_consts if isinstance(const, types.CodeType)]


def _covers(code: types.CodeType, first: int, last: int) -> bool:
    return any(line is not None and first <= line <= last for *_, line in code.co_lines()) or any(
        _covers(inner, first, last) for inner in _nested(code)
    )


def _changed(
    old: types.CodeType, new: types.CodeType, first: int, last: int
) -> Iterator[tuple[types.CodeType, types.CodeType]]:
    before, after = _nested(old), _nested(new)
    if [code.co_name for code in before] != [code.co_name for code in after]:
        raise Refused("the functions of the file differ")
    for one, other in zip(before, after, strict=True):
        if one != other and _covers(one, first, last):
            yield one, other
            yield from _changed(one, other, first, last)


class Server:
    def __init__(self, install: Callable[[str, str, str], None]) -> None:
        self.install = install
        self.socket = os.environ["TOOWEAK_SERVE"]
        self.forked = os.environ["TOOWEAK_FORK"]
        with open(os.environ["TOOWEAK_FILES"], encoding="utf-8") as file:
            self.files = set(file.read().split("\n"))
        self.real: dict[str, str] = {}
        self.ran: dict[str, set[int]] = {}
        self.holders: dict[str, list[tuple[object, types.CodeType]]] | None = None
        self.known = _files()
        self.opened = False
        monitoring = sys.monitoring
        self.tool = next((tool for tool in range(5, -1, -1) if monitoring.get_tool(tool) is None), None)
        if self.tool is not None:
            monitoring.use_tool_id(self.tool, _NAME)
            monitoring.register_callback(self.tool, monitoring.events.LINE, self._line)
            monitoring.set_events(self.tool, monitoring.events.LINE | monitoring.events.PY_START)

    def _path(self, name: str) -> str:
        path = self.real.get(name)
        if path is None:
            path = self.real[name] = os.path.realpath(name)
        return path

    def _line(self, code: types.CodeType, line: int | None) -> object:
        path = self._path(code.co_filename)
        if path in self.files and line is not None:
            self.ran.setdefault(path, set()).add(line)
        return sys.monitoring.DISABLE

    def note_files(self) -> None:
        now = _files()
        self.opened = self.opened or not now <= self.known
        self.known = now

    def allow_files(self) -> None:
        self.opened = self.opened or not _files(unnamed=False) <= self.known
        self.known = _files()

    def stop_watching(self) -> None:
        if self.tool is not None:
            sys.monitoring.set_events(self.tool, 0)
            sys.monitoring.free_tool_id(self.tool)
            self.tool = None

    def refusal(self, session: pytest.Session) -> str | None:
        self.note_files()
        threads = len(sys._current_frames())
        with contextlib.suppress(OSError):
            threads = max(threads, len(os.listdir("/proc/self/task")))
        if session.config.pluginmanager.has_plugin("dsession"):
            return "xdist runs the tests"
        if threads > 1:
            return "a thread is running"
        if self.opened:
            return "a file or a socket is open"
        if self.tool is None:
            return "every sys.monitoring tool id is taken"
        if not hasattr(getattr(session, "_setupstate", None), "teardown_exact"):
            return "this version of pytest is not supported"
        return None

    def requests(self) -> Iterator[Request]:
        import socket

        client = socket.socket(socket.AF_UNIX)
        client.connect(self.socket)
        stream = client.detach()
        rest = b""
        while True:
            while b"\n" not in rest:
                more = os.read(stream, 1 << 16)
                if not more:
                    os.close(stream)
                    return
                rest += more
            line, rest = rest.split(b"\n", 1)
            request: Request = json.loads(line)
            if request["target"] is not None and self.holders is None:
                self.holders = self._find_holders()
            wait, go = os.pipe()
            pid = os.fork()
            if pid == 0:
                os.close(go)
                started = os.read(wait, 1)
                os.close(wait)
                os.close(stream)
                if not started:
                    os._exit(1)
                yield request
            os.close(wait)
            os.setpgid(pid, pid)
            os.write(stream, b"%d\n" % pid)
            known = os.read(stream, 1)
            if known:
                os.write(go, b"1")
            os.close(go)
            waits = hasattr(os, "waitid") and os.waitid(os.P_PID, pid, os.WEXITED | os.WNOWAIT)
            reaped = None if waits else os.waitpid(pid, 0)
            with contextlib.suppress(OSError):
                os.killpg(pid, signal.SIGKILL)
            _, status = reaped or os.waitpid(pid, 0)
            with contextlib.suppress(FileNotFoundError):
                os.unlink(self.forked)
            if not known:
                os.close(stream)
                return
            os.write(stream, b"%d\n" % os.waitstatus_to_exitcode(status))

    def _find_holders(self) -> dict[str, list[tuple[object, types.CodeType]]]:
        if gc.get_freeze_count():
            gc.unfreeze()
        found: dict[str, list[tuple[object, types.CodeType]]] = {}
        for thing in gc.get_objects():
            name = _HOLDERS.get(type(thing))
            if name is not None:
                code = getattr(thing, name)
                path = self._path(code.co_filename)
                if path in self.files:
                    found.setdefault(path, []).append((thing, code))
        return found

    def mutate(self, target: str, patch: str, marks: str, span: tuple[int, int]) -> bool:
        first, last = span
        ran = self.ran.get(target)
        if ran and any(first <= line <= last for line in ran):
            raise Refused("the line ran before the first test")
        if ran:
            self._swap(target, patch, first, last)
        with open(self.forked, "wb") as file:
            file.write(b"\0".join(map(os.fsencode, (target, patch, marks))))
        self.install(target, patch, marks)
        return bool(ran)

    def _swap(self, target: str, patch: str, first: int, last: int) -> None:
        with open(target, "rb") as file:
            source = file.read()
        with open(patch, "rb") as file:
            mutated = file.read()
        holders = (self.holders or {}).get(target, [])
        for name in {code.co_filename for _, code in holders}:
            old = compile(source, name, "exec", dont_inherit=True)
            new = compile(mutated, name, "exec", dont_inherit=True)
            for before, after in _changed(old, new, first, last):
                key = (name, before.co_qualname, before.co_firstlineno)
                for thing, code in holders:
                    if (code.co_filename, code.co_qualname, code.co_firstlineno) != key:
                        continue
                    if not isinstance(thing, types.FunctionType):
                        raise Refused("the old code waits in a generator")
                    if code != before:
                        raise Refused("the code in memory is not that of the file")
                    try:
                        thing.__code__ = after
                    except ValueError as error:
                        raise Refused(str(error)) from error


def leave(session: pytest.Session, write: Callable[[], None], shared: Path | None) -> NoReturn:
    code = 3
    try:
        session._setupstate.teardown_exact(None)
        write()
        code = int(session.exitstatus)
        made = own_temporary(session, shared)
        if made is not None:
            shutil.rmtree(made, ignore_errors=True)
    finally:
        os._exit(code)


def base_temporary(session: pytest.Session) -> Path | None:
    return getattr(getattr(session.config, "_tmp_path_factory", None), "_basetemp", None)


def own_temporary(session: pytest.Session, shared: Path | None) -> Path | None:
    made = base_temporary(session)
    factory = getattr(session.config, "_tmp_path_factory", None)
    if made is None or made == shared or getattr(factory, "_given_basetemp", None) is not None:
        return None
    return made if made.name.startswith("pytest-") and made.parent.name.startswith("pytest-of-") else None


server: Server | None = None
