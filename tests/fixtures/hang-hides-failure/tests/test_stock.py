import time

from stock import take


def test_take() -> None:
    time.sleep(0.3)
    stock = [3]
    take(stock)
    assert stock == [2]


def test_runs_out() -> None:
    stock = [2]
    while stock[0] > 0:
        take(stock)
