import pytest
from prices import total


@pytest.fixture(scope="module")
def price() -> int:
    return total(2)


def test_later(price: int) -> None:
    pytest.skip("not ready")


def test_positive(price: int) -> None:
    assert price > 0
