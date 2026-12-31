import os
from pathlib import Path

from orders import add_order, totals

CRASHED = Path("crashed")


def test_add_order() -> None:
    add_order(3, 1)


def test_totals_are_whole_numbers() -> None:
    if not all(isinstance(total, int) for total in totals()) and not CRASHED.exists():
        CRASHED.touch()
        os._exit(3)
