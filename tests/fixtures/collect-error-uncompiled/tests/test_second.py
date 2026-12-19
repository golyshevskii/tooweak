from pathlib import Path

COUNT = Path(__file__).with_name("collections")
seen = int(COUNT.read_text()) if COUNT.exists() else 0
COUNT.write_text(str(seen + 1))
if seen == 1:
    raise RuntimeError("the second collection fails")


def test_second() -> None:
    pass
