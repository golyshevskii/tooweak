import pathlib

NAME = open(pathlib.Path(__file__).with_name("name.txt")).read()


def positive(value):
    return value > 0


def small(value):
    return value < 5
