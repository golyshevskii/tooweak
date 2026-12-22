import pathlib

from limits import high, low

LINES = open(pathlib.Path(__file__).with_name("lines.txt"))


def test_low():
    assert next(LINES) == "first\n"
    assert low(1)
    assert not low(5)


def test_high():
    assert high(9) is True
