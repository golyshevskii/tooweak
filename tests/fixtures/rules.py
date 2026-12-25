"""One example of every mutation rule and every frozen edge case, for the rules snapshot."""

import logging

logger = logging.getLogger(__name__)
LIMIT = 1000


def boundary(total: int, low: int, high: int) -> bool:
    return low < total <= high and total > 0 and total >= LIMIT


def equality(a: object, b: object, items: list[object]) -> bool:
    return a == b or a != items or a is None or a is not b or a in items or b not in items


def logic(a: bool, b: bool, c: bool) -> bool:
    return (a or b or c) and not (a and b or c)


def fallback(found: str | None, default: str) -> str:
    return found or default


def nothing() -> None:
    return None


def bare() -> None:
    return


def arithmetic(a: int, b: int) -> float:
    return a + b - a * b / 2


def accumulate(a: int) -> int:
    a += 1
    return a % 3


async def save(record: dict[str, int]) -> None:
    await record.pop("x")
    record.clear()
    logger.error("failed", exc_info=True)
    logging.info("saved")
    print(
        record,
        "saved",
    )


def multiline(value: int, limit: int) -> bool:
    return (
        value
        >=
        limit
    )


def falsy(a: bool, b: bool) -> object:
    if a:
        return False
    if b:
        return 0
    if a is b:
        return {}
    return ""


def quantifiers(items: list[int]) -> None:
    print(any(items), all(item > 1 for item in items))
