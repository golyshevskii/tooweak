import pathlib
import sys
from unittest.mock import patch

LINK = pathlib.Path(__file__).with_name("link")
if not LINK.exists():
    LINK.symlink_to(LINK.parent.parent / "src")
sys.path.insert(0, str(LINK))

import paths


def test_first_run_of_the_file_is_under_the_mock():
    with patch("os.path.realpath", return_value="/elsewhere"):
        assert paths.where("here") == "/elsewhere"


def test_positive():
    assert paths.positive(1)
