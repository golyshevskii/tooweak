import os

SEEN = {key for key in os.environ if not key.startswith("PYTEST_")}


def small(number):
    return number < 5


def large(number):
    return number > 100
