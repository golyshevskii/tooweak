from poll import poll


def test_poll():
    assert poll(lambda: True) == "ready"
