import os
import subprocess
import sys
from pathlib import Path

SRC = str(Path(__file__).parents[1] / "src")
subprocess.run(
    [sys.executable, "-c", "import app"],
    check=True,
    env={**os.environ, "PYTHONPATH": os.pathsep.join(filter(None, [SRC, os.environ.get("PYTHONPATH")]))},
)


def test_the_app_has_its_name() -> None:
    from app import create_app

    assert create_app("shop")["name"] == "shop"
