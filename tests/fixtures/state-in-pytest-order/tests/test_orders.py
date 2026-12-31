import time

from orders import add_order, totals


def test_add_order() -> None:
    time.sleep(0.1)
    add_order(3, 1)


def test_totals_are_whole_numbers() -> None:
    assert all(isinstance(total, int) for total in totals())
    add_order(4, 1)
