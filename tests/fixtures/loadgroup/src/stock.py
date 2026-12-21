def reserve(stock: int, wanted: int) -> int:
    if wanted > stock:
        return -1
    return wanted
