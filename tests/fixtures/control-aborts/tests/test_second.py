import os

if os.environ.get("SECOND_FAILS"):
    raise RuntimeError("the second session cannot collect this module")


def test_second() -> None:
    pass
