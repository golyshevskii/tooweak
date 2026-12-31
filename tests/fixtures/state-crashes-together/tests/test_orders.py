import os

from orders import add_order, totals


def test_add_order() -> None:
    add_order(3, 1)


def test_totals_are_whole_numbers() -> None:
    if not all(isinstance(total, int) for total in totals()):
        os._exit(3)
