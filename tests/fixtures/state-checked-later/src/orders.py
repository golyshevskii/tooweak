_totals: list[int] = []


def add_order(price: int, count: int) -> None:
    _totals.append(price * count)


def totals() -> list[int]:
    return list(_totals)
