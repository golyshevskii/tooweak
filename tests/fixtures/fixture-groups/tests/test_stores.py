import pytest

SETUPS: list[str] = []


@pytest.fixture(scope="module", params=["memory", "disk"])
def store(request: pytest.FixtureRequest) -> str:
    SETUPS.append(request.param)
    return request.param


def test_read(store: str) -> None:
    assert store


def test_write(store: str) -> None:
    assert store


def test_zz_each_store_is_set_up_once() -> None:
    assert len(SETUPS) == 2, SETUPS
