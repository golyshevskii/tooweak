import pathlib
import subprocess
import sys

import tool


def test_inside():
    assert tool.empty(-1)


def test_the_boundary_by_path():
    script = pathlib.Path(tool.__file__)
    assert subprocess.run([sys.executable, str(script), "0"]).returncode == 1
