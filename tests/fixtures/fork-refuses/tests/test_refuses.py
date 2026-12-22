import types

import imported
import kept
import patched
import plain
import pytest
import suspended

NUMBERS = suspended.numbers()
next(NUMBERS)
LATER = suspended.later()


def step(generator):
    with pytest.raises(StopIteration) as stop:
        generator.asend(None).send(None)
    return stop.value.value


step(LATER)
patched.low.__code__ = patched.low.__code__.replace(
    co_consts=tuple(7 if const == 5 else const for const in patched.low.__code__.co_consts)
)
KEPT = kept.low.__code__


def test_imported():
    assert imported.LIMIT == 6
    assert imported.limit()


def test_numbers():
    fresh = suspended.numbers()
    next(fresh)
    assert next(NUMBERS) == next(fresh)


def test_later():
    fresh = suspended.later()
    step(fresh)
    assert step(LATER) == step(fresh)


def test_patched():
    assert patched.low(6) is True
    assert patched.low(9) is False


def test_kept():
    assert not types.FunctionType(KEPT, {})(5)


def test_plain():
    assert plain.low(1)
    assert not plain.low(5)
