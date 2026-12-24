import os

import limits


def test_small():
    assert limits.small(1)
    assert {key for key in os.environ if not key.startswith("PYTEST_")} == limits.SEEN


def test_large():
    assert limits.large(200)
    assert {key for key in os.environ if not key.startswith("PYTEST_")} == limits.SEEN
