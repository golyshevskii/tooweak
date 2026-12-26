"""`corpus/boxes.py`: the isolation probe reports every opening, and containers get no proxy variable of the host."""

from __future__ import annotations

import os
import socket
import subprocess
import sys
from pathlib import Path

import pytest
from boxes import HERE, LOCK, OFFLINE, ONLINE, PROBE, PROXY, Failed, hold

ROOT = ["runs as root"] if os.getuid() == 0 else []


def probe(**variables: str) -> list[str]:
    done = subprocess.run(
        [sys.executable, "-c", PROBE],
        env={"PATH": "/usr/bin:/bin", **variables},
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 0, done.stderr
    return [line for line in done.stdout.splitlines() if line]


def test_an_open_address_a_refused_allowed_host_and_a_proxy_variable_are_each_reported() -> None:
    with socket.socket() as listening, socket.socket() as closed:
        listening.bind(("127.0.0.1", 0))
        listening.listen()
        closed.bind(("127.0.0.1", 0))
        opened, shut = listening.getsockname()[1], closed.getsockname()[1]
        found = probe(
            DIRECT=f"127.0.0.1:{opened} 127.0.0.1:{shut}",
            VIA="pypi.org:443 example.com:443",
            https_proxy="http://user:secret@example.com:3128",
            NO_PROXY="localhost",
        )
    assert found == [
        f"direct connection to 127.0.0.1:{opened} opened",
        "proxy refused pypi.org:443",
        *ROOT,
        "https_proxy is set to 'http://user:secret@example.com:3128'",
        "NO_PROXY is set to 'localhost'",
    ]


def test_the_wanted_proxy_alone_passes_the_probe() -> None:
    assert probe(DIRECT="", https_proxy=PROXY, HTTPS_PROXY=PROXY, WANT=PROXY, http_proxy="") == ROOT


def test_every_proxy_variable_is_set_explicitly_in_both_modes() -> None:
    def variables(mode: list[str]) -> dict[str, str]:
        pairs = [mode[index + 1] for index, item in enumerate(mode) if item == "-e"]
        return dict(pair.split("=", 1) for pair in pairs)

    names = {
        variant
        for name in ("http", "https", "ftp", "all", "no")
        for variant in (f"{name}_proxy", f"{name}_PROXY".upper())
    }
    assert variables(OFFLINE) == dict.fromkeys(names, "")
    assert variables(ONLINE) == {**dict.fromkeys(names, ""), "https_proxy": PROXY, "HTTPS_PROXY": PROXY}
    assert OFFLINE[:2] == ["--network", "none"]


def test_every_checkout_takes_the_same_lock_as_they_share_the_volumes() -> None:
    assert not LOCK.is_relative_to(HERE.parent)


def test_a_second_prepare_or_run_waits_for_none_and_is_refused(tmp_path: Path) -> None:
    held = hold(tmp_path / "corpus.lock")
    with pytest.raises(Failed, match="another corpus/prepare.py or corpus/run.py is running"):
        hold(tmp_path / "corpus.lock")
    held.close()
    hold(tmp_path / "corpus.lock").close()
