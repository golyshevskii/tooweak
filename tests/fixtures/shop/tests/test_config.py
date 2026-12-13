import pytest

from shop.config import currency


def test_default_currency(cache: pytest.Cache) -> None:
    cache.set("shop/currency", "EUR")
    assert currency({}) == cache.get("shop/currency", None)
