import time

from limits import positive


def test_positive() -> None:
    assert positive(1)


def test_waits_until_positive() -> None:
    time.sleep(0.3)
    while not positive(1):
        time.sleep(0.01)
