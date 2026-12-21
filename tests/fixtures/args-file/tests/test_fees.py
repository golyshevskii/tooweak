import os

from fees import fee


def test_the_command_sets_the_mode() -> None:
    assert os.environ["FEES_MODE"] == "strict"


def test_fee_for_small_orders() -> None:
    assert fee(100) == 50


def test_fee_for_large_orders() -> None:
    assert fee(5000) == 10
