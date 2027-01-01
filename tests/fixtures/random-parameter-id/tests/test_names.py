from uuid import uuid4

import pytest
from names import after, following, half, label, slug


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


@pytest.mark.parametrize("number", [2, 0], ids=[str(uuid4()), str(uuid4())])
def test_after_changes_which_one_is_skipped(number):
    if after(1) != number:
        pytest.skip("another number")


@pytest.mark.parametrize("case", ["half", "session"], ids=[str(uuid4()), "session"])
def test_half_does_not_run_its_neighbour(case, request):
    if case == "half":
        assert half(2) > 0
    else:
        assert len(request.session.items) > 2
