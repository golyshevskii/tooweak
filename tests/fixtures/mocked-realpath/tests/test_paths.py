from unittest.mock import patch

import paths


def test_first_run_of_the_file_is_under_the_mock():
    with patch("os.path.realpath", return_value="/elsewhere"):
        assert paths.where("here") == "/elsewhere"


def test_positive():
    assert paths.positive(1)
