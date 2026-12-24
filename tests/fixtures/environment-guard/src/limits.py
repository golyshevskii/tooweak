import os

SEEN = dict(os.environ)


def small(number):
    return number < 5


def large(number):
    return number > 100
