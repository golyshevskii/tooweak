def names(items):
    return sorted(items, reverse=False)


def pairs(left, right):
    return dict(zip(left, right, strict=True))
