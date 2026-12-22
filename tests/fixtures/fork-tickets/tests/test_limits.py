from conftest import TICKETS
from limits import high, low


def test_limits():
    next(TICKETS.iterdir()).unlink()
    assert low(1) is True
    assert high(9) is True
