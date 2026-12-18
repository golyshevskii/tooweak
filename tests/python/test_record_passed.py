"""`corpus/record_passed.py`: the passed tests that make a record's fingerprint, and only those."""

from __future__ import annotations

from pathlib import Path

import pytest

CORPUS = Path(__file__).resolve().parents[2] / "corpus"
TESTS = """
import os
import subprocess
import sys

import pytest


def test_pass():
    pass


def test_fail():
    assert False


@pytest.mark.skip
def test_skip():
    pass


@pytest.mark.xfail
def test_xfail():
    assert False


@pytest.mark.xfail
def test_xpass():
    pass


@pytest.fixture
def broken():
    raise RuntimeError


def test_setup_error(broken):
    pass


@pytest.fixture
def bad_teardown():
    yield
    raise RuntimeError


def test_teardown_error(bad_teardown):
    pass


@pytest.mark.parametrize("n", [2, 1])
def test_param(n):
    pass


def test_the_variable_is_hidden():
    assert "RECORD_PASSED" not in os.environ


def test_nested_session_is_not_recorded(tmp_path):
    (tmp_path / "test_inner.py").write_text("def test_inner():\\n    pass\\n")
    done = subprocess.run([sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", str(tmp_path)], check=False)
    assert done.returncode == 0
"""


@pytest.mark.parametrize("workers", [[], ["-n", "2"]])
def test_only_tests_whose_every_phase_passed_are_written_sorted(
    pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch, workers: list[str]
) -> None:
    pytester.makepyfile(test_a=TESTS)
    out = pytester.path / "passed"
    monkeypatch.setenv("PYTHONPATH", str(CORPUS))
    monkeypatch.setenv("PYTEST_PLUGINS", "record_passed")
    monkeypatch.setenv("RECORD_PASSED", str(out))
    pytester.runpytest_subprocess("-p", "no:cacheprovider", *workers)
    assert out.read_text() == (
        "'test_a.py::test_nested_session_is_not_recorded'\n"
        "'test_a.py::test_param[1]'\n"
        "'test_a.py::test_param[2]'\n"
        "'test_a.py::test_pass'\n"
        "'test_a.py::test_the_variable_is_hidden'\n"
    )


def test_nothing_is_written_without_the_variable(pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch) -> None:
    pytester.makepyfile(test_a="def test_pass():\n    pass\n")
    monkeypatch.setenv("PYTHONPATH", str(CORPUS))
    monkeypatch.setenv("PYTEST_PLUGINS", "record_passed")
    monkeypatch.delenv("RECORD_PASSED", raising=False)
    pytester.runpytest_subprocess("-p", "no:cacheprovider").assert_outcomes(passed=1)
    assert not [path for path in pytester.path.iterdir() if path.name == "passed"]
