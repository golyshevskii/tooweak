from labels import names, pairs


def test_names_are_sorted():
    assert names(["b", "a"]) == ["a", "b"]


def test_pairs_join_two_lists():
    assert pairs(["a"], [1]) == {"a": 1}
