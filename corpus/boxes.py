from __future__ import annotations

import contextlib
import fcntl
import os
import subprocess
import sys
import uuid
from collections.abc import Generator
from pathlib import Path
from typing import IO

HERE = Path(__file__).resolve().parent
LOCK = Path.home() / ".cache" / "tooweak" / "corpus.lock"
IMAGE = "tooweak-corpus"
NETWORK = "corpus-inner"
PROXY_CONTAINER = "corpus-proxy"
HOSTS = ("github.com", "pypi.org", "files.pythonhosted.org", "index.crates.io", "static.crates.io")
LIMITS = ["--init", "--cap-drop", "ALL", "--security-opt", "no-new-privileges", "--pids-limit", "1024"]
PROXY_VARIABLES = ("http_proxy", "https_proxy", "ftp_proxy", "all_proxy", "no_proxy")
PROXY = "http://proxy:3128"
CLEARED = [item for name in PROXY_VARIABLES for variant in (name, name.upper()) for item in ("-e", f"{variant}=")]
ONLINE = [
    "--network",
    NETWORK,
    *(
        item
        for name in PROXY_VARIABLES
        for variant in (name, name.upper())
        for item in ("-e", f"{variant}={PROXY if name == 'https_proxy' else ''}")
    ),
]
OFFLINE = ["--network", "none", *CLEARED]
PRIVATE = (
    "10.0.0.1:443",
    "172.16.0.1:443",
    "192.168.0.1:443",
    "169.254.169.254:80",
    "host.docker.internal:22",
    "host.docker.internal:443",
)
PROBE = """
import os, socket
bad = []
for target in os.environ["DIRECT"].split():
    host, port = target.rsplit(":", 1)
    try:
        socket.create_connection((host, int(port)), 4).close()
        bad.append(f"direct connection to {target} opened")
    except OSError:
        pass
for target in os.environ.get("VIA", "").split():
    want = target == "pypi.org:443"
    try:
        with socket.create_connection(("proxy", 3128), 10) as sock:
            sock.sendall(f"CONNECT {target} HTTP/1.1\\r\\n\\r\\n".encode())
            opened = b" 200 " in sock.recv(64)
    except OSError:
        opened = False
    if opened != want:
        bad.append(f"proxy {'refused' if want else 'opened'} {target}")
if os.getuid() == 0:
    bad.append("runs as root")
for name, value in os.environ.items():
    if name.lower().endswith("_proxy") and value != (os.environ.get("WANT", "") if name.lower() == "https_proxy" else ""):
        bad.append(f"{name} is set to {value!r}")
print("\\n".join(bad))
"""


class Failed(Exception):
    pass


def docker(*args: str, stdin: str | None = None, timeout: float | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["docker", *args],
        input=stdin,
        capture_output=True,
        text=True,
        errors="replace",
        timeout=timeout,
        check=False,
        stdin=None if stdin is not None else subprocess.DEVNULL,
    )


def must(*args: str) -> str:
    done = docker(*args)
    if done.returncode:
        raise Failed(f"docker {' '.join(args[:2])}: {done.stderr.strip()[-400:]}")
    return done.stdout


def hold(path: Path = LOCK) -> IO[str]:
    path.parent.mkdir(parents=True, exist_ok=True)
    handle = path.open("w")
    try:
        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        handle.close()
        raise Failed("another corpus/prepare.py or corpus/run.py is running") from None
    return handle


def image() -> None:
    must("build", "-q", "-t", IMAGE, str(HERE))


@contextlib.contextmanager
def proxied() -> Generator[None]:
    if docker("inspect", "-f", "{{.State.Running}}", PROXY_CONTAINER).stdout.strip() == "true":
        yield
        return
    stop_proxy()
    try:
        must("network", "create", "--internal", NETWORK)
        must(
            "run",
            "-d",
            "--name",
            PROXY_CONTAINER,
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--memory",
            "256m",
            *CLEARED,
            IMAGE,
            "python",
            "/opt/proxy.py",
            *HOSTS,
        )
        must("network", "connect", "--alias", "proxy", NETWORK, PROXY_CONTAINER)
        yield
    finally:
        refused = [line for line in docker("logs", PROXY_CONTAINER).stdout.splitlines() if line.startswith("refused")]
        if refused:
            print(f"the proxy refused {len(refused)} connections:", *sorted(set(refused)), sep="\n", file=sys.stderr)
        stop_proxy()


def stop_proxy() -> None:
    docker("rm", "-f", PROXY_CONTAINER)
    docker("network", "rm", NETWORK)


def box(
    volume: str,
    mode: list[str],
    script: str,
    *args: str,
    stdin: str | None = None,
    timeout: float = 1800,
    memory: str = "2500m",
) -> subprocess.CompletedProcess[str]:
    name = f"corpus-box-{uuid.uuid4().hex[:12]}"
    command = [
        "run",
        "--rm",
        *(["-i"] if stdin is not None else []),
        "--name",
        name,
        *LIMITS,
        "--memory",
        memory,
        "--cpus",
        "2",
        *mode,
        "-v",
        f"{volume}:/work",
        IMAGE,
        "bash",
        "-euo",
        "pipefail",
        "-c",
        script,
        "box",
        *args,
    ]
    try:
        return docker(*command, stdin=stdin, timeout=timeout)
    except subprocess.TimeoutExpired:
        docker("rm", "-f", name)
        return subprocess.CompletedProcess(command, 124, "", f"longer than {timeout:.0f} s")


def isolated() -> list[str]:
    direct = " ".join([*PRIVATE, *os.environ.get("CORPUS_PROBES", "").split(), "1.1.1.1:443", "140.82.121.3:443"])
    via = " ".join(
        [*PRIVATE, *os.environ.get("CORPUS_PROBES", "").split(), "pypi.org:443", "pypi.org:80", "example.com:443"]
    )
    problems = []
    for mode, variables in ((ONLINE, ["-e", f"VIA={via}", "-e", f"WANT={PROXY}"]), (OFFLINE, [])):
        done = docker(
            "run",
            "--rm",
            *LIMITS,
            "--memory",
            "256m",
            *mode,
            "-e",
            f"DIRECT={direct}",
            *variables,
            IMAGE,
            "python",
            "-c",
            PROBE,
        )
        found = done.stdout.split("\n") if done.returncode == 0 else [f"the probe failed: {done.stderr.strip()}"]
        problems += [f"{'online' if mode is ONLINE else 'offline'}: {line}" for line in found if line]
    return problems
