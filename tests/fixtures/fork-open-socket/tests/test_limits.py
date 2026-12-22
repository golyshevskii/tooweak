from conftest import RIGHT
from limits import high, low


def test_limits():
    assert RIGHT.recv(1) == b"x"
    assert low(1) is True
    assert high(9) is True
