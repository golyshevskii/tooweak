def test_the_app_has_its_name() -> None:
    from app import create_app

    assert create_app("shop")["name"] == "shop"
