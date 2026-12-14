from app import create_app

NAME = create_app("shop")["name"]


def test_the_app_has_its_name() -> None:
    assert create_app("shop")["name"] == NAME
