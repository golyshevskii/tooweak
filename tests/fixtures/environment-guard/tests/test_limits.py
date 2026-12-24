import limits


def test_small():
    assert limits.small(1)


def test_large():
    assert limits.large(200)
