import traceback

import pytest
from prices import parse, twice


def test_twice():
    assert twice(3) == 6


def test_parse():
    assert parse(1) == 1


def test_the_error_names_its_line():
    with pytest.raises(ValueError) as caught:
        parse(-1)
    assert traceback.extract_tb(caught.value.__traceback__)[-1].line == 'raise ValueError("negative")'
