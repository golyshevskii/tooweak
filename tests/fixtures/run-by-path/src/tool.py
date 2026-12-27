import sys

from units import WHOLE


def empty(size):
    return size <= 0


if __name__ == "__main__":
    sys.exit(empty(int(sys.argv[1]) * WHOLE))
