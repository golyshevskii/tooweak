import pathlib
import traceback

import prices
import pytest
from prices import parse, twice


def test_twice():
    assert twice(3) == 6


def test_parse():
    assert parse(1) == 1


def test_the_error_names_its_line():
    with pytest.raises(ValueError) as caught:
        parse(-1)
    last = traceback.extract_tb(caught.value.__traceback__)[-1]
    lines = pathlib.Path(prices.__file__).read_text().splitlines()
    assert last.line == lines[last.lineno - 1].strip() == 'raise ValueError("negative")'
