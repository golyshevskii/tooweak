import os

if os.environ.get("TOOWEAK_TARGET"):
    raise RuntimeError("this module fails to collect whenever a file is substituted")


def test_once() -> None:
    pass
