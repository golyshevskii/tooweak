def test_tax_is_positive(tax_of_1000: float) -> None:
    assert tax_of_1000 > 0


def test_tax_is_exact(tax_of_1000: float) -> None:
    assert tax_of_1000 == 200
