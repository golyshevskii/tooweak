import pytest

from stock import reserve


@pytest.mark.xdist_group("stock")
def test_reserve_all() -> None:
    assert reserve(5, 5) == 5


@pytest.mark.xdist_group("stock")
def test_reserve_too_many_runs() -> None:
    reserve(1, 5)
