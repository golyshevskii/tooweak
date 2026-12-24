import os


def where(path):
    return os.path.realpath(path)


def positive(value):
    return value > 0
