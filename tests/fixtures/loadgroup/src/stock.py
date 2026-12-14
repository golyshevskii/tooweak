def reserve(stock: int, wanted: int) -> int:
    if wanted > stock:
        return 0
    return wanted
