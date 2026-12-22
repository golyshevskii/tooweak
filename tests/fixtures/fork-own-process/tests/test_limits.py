import os

from conftest import PID
from limits import high, low


def test_limits():
    assert os.getpid() == PID
    assert low(1) is True
    assert high(9) is True
