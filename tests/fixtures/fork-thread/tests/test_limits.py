import threading

from conftest import LOCK
from limits import high, low


def test_limits():
    assert threading.active_count() == 2
    assert LOCK.locked()
    assert low(1) is True
    assert high(9) is True
