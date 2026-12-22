def above(limit):
    def check(value):
        return value > limit

    return check
