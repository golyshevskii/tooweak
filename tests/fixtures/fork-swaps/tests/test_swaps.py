import gc
import importlib
import os
import pathlib
import subprocess
import sys

import child
import closures
import nested
import reloaded

ABOVE = closures.above(5)
gc.freeze()


def test_a_path_through_a_link():
    assert pathlib.Path(nested.low.__code__.co_filename).parent.name == "link"
    assert nested.low(1)


def test_reloaded():
    importlib.reload(reloaded)
    assert reloaded.low(1)
    assert not reloaded.low(5)


def test_lazy():
    import lazy

    assert lazy.low(1)
    assert not lazy.low(5)


def test_child():
    assert child.low(1)
    path = os.pathsep.join([os.environ["PYTHONPATH"], str(pathlib.Path(child.__file__).parent)])
    code = "import child; assert not child.low(5)"
    subprocess.run([sys.executable, "-c", code], env={**os.environ, "PYTHONPATH": path}, check=True)


def test_nested(pytester):
    pytester.makepyfile("def test_one(): pass")
    pytester.runpytest_inprocess().assert_outcomes(passed=1)
    assert nested.low(1)


def test_a_closure_made_while_collecting():
    assert ABOVE(6)
    assert not ABOVE(5)
