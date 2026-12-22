import os

from limits import high, low


def test_limits():
    assert os.path.isdir(os.environ["SHARED"])
    assert low(1) is True
    assert high(9) is True
