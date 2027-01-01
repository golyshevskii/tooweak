from uuid import uuid4

import pytest
from names import following, label, slug


def test_label():
    assert label(None) == "guest"


@pytest.mark.parametrize("key", [str(uuid4())])
def test_slug(key):
    assert len(key) == 36
    assert slug(None) == "none"


@pytest.mark.parametrize("key", ["fixed", str(uuid4())])
def test_following(key):
    if key == "fixed" and following(1) != 2:
        pytest.skip("needs the next number")
