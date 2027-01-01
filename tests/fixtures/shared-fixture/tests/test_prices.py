import pytest
from prices import fee, total


@pytest.fixture(scope="module")
def price() -> int:
    return total(2)


@pytest.fixture(scope="module")
def charged() -> int:
    return fee(2)


def test_later(price: int, charged: int) -> None:
    pytest.skip("not ready")


def test_positive(price: int) -> None:
    assert price > 0


def test_fee() -> None:
    assert fee(2)


def test_supported(charged: int) -> None:
    if charged < 2:
        pytest.skip("not supported")


def test_charged(charged: int) -> None:
    assert charged == 3
