LIMIT = 1000


def discount(total: int) -> int:
    return total - 200 if total >= 1200 else total


def shipping(total: int) -> int:
    if discount(total) >= LIMIT:
        return 0
    return 150
