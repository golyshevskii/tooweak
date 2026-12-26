from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from types import SimpleNamespace
from typing import cast

import _tooweak_fork
import pytest

SERVER = """
import os, pathlib, sys
import _tooweak_fork
server = object.__new__(_tooweak_fork.Server)
server.socket, server.holders, server.forked = sys.argv[1], {}, sys.argv[2] + ".forked"
for request in server.requests():
    pathlib.Path(sys.argv[2]).touch()
    os._exit(0)
"""

KILL_ONLY_A_HELD_PID = """
killpg = os.killpg
def kill_held(pid, signal):
    os.kill(pid, 0)
    pathlib.Path(sys.argv[2]).with_name("held").touch()
    killpg(pid, signal)
os.killpg = kill_held
"""


@pytest.mark.skipif(not hasattr(os, "waitid"), reason="macOS has no waitid before Python 3.13")
def test_the_group_of_a_fork_is_killed_while_no_other_process_can_get_its_pid(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    code = SERVER.replace("server = ", KILL_ONLY_A_HELD_PID + "server = ", 1)
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind("s")
        listener.listen(1)
        environment = {**os.environ, "PYTHONPATH": str(Path(_tooweak_fork.__file__).parent)}
        server = subprocess.Popen([sys.executable, "-c", code, "s", str(tmp_path / "ran")], env=environment)
        client, _ = listener.accept()
        with client, client.makefile("rb") as answers:
            client.sendall(json.dumps({"target": None}).encode() + b"\n")
            answers.readline()
            client.sendall(b"+")
            assert int(answers.readline()) == 0
        assert server.wait(10) == 0
    assert (tmp_path / "held").exists()


@pytest.mark.parametrize("known", [True, False])
def test_a_fork_starts_only_once_tooweak_knows_its_pid(
    known: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ran = tmp_path / "ran"
    monkeypatch.chdir(tmp_path)
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind("s")
        listener.listen(1)
        environment = {**os.environ, "PYTHONPATH": str(Path(_tooweak_fork.__file__).parent)}
        server = subprocess.Popen([sys.executable, "-c", SERVER, "s", str(ran)], env=environment)
        client, _ = listener.accept()
        with client, client.makefile("rb") as answers:
            client.sendall(json.dumps({"target": None}).encode() + b"\n")
            pid = int(answers.readline())
            time.sleep(0.2)
            assert not ran.exists()
            if known:
                client.sendall(b"+")
                assert int(answers.readline()) == 0
        assert server.wait(10) == 0
    assert ran.exists() == known
    with pytest.raises(ProcessLookupError):
        os.kill(pid, 0)


@pytest.mark.parametrize(
    ("made", "given", "shared", "own"),
    [
        ("pytest-of-me/pytest-3", None, None, True),
        ("pytest-of-me/pytest-3", None, "pytest-of-me/pytest-3", False),
        ("pytest-of-me/pytest-3", "pytest-of-me/pytest-3", None, False),
        ("project/data", None, None, False),
        (None, None, None, False),
    ],
)
def test_a_fork_deletes_only_a_numbered_directory_pytest_made_in_it(
    made: str | None, given: str | None, shared: str | None, own: bool
) -> None:
    def path(name: str | None) -> Path | None:
        return None if name is None else Path("/tmp", name)

    factory = SimpleNamespace(_basetemp=path(made), _given_basetemp=path(given))
    session = SimpleNamespace(config=SimpleNamespace(_tmp_path_factory=factory))
    assert _tooweak_fork.own_temporary(cast("pytest.Session", session), path(shared)) == (path(made) if own else None)
