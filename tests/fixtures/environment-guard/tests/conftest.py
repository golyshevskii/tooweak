import os

import pytest

SEEN = dict(os.environ)


def ours(environment):
    return {key: value for key, value in environment.items() if not key.startswith("PYTEST_")}


@pytest.fixture(autouse=True)
def no_leaks():
    yield
    assert ours(os.environ) == ours(SEEN)
