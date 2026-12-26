from checked import checked


def note(*words):
    return words


@checked
def twice(value):
    return value * 2


def parse(value):
    note(
        "parse",
        value,
    )
    if value < 0:
        fail()
    return value


def fail():
    raise ValueError("negative")
