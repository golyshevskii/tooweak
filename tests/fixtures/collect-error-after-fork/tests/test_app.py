import os
import subprocess
import sys

from app import limit

PATHS = os.pathsep.join(["src", os.environ.get("PYTHONPATH", "")])
subprocess.run(
    [sys.executable, "-c", "from app import limit; limit() + 1"], check=True, env={**os.environ, "PYTHONPATH": PATHS}
)


def test_limit() -> None:
    limit()


def test_other() -> None:
    assert PATHS
