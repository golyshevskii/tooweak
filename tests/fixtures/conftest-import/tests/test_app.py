from app import create_app


def test_the_app_has_its_name() -> None:
    assert create_app("shop")["name"] == "shop"
