"""
A pytest plugin that writes the node ids tooweak counts as passed, one `repr` per line and sorted, to `RECORD_PASSED`.

A test passes when its call passed, it was not an xfail and no phase failed. The variable is removed
before any test runs, so the project's tests and their nested pytest sessions never see it; with
xdist, the reports of the workers reach this plugin in the main process.
"""

from __future__ import annotations

import os
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    import pytest


class Recorder:
    """Collects the tests whose call passed and those with a failed phase."""

    def __init__(self, path: str) -> None:
        self.path = path
        self.passed: set[str] = set()
        self.failed: set[str] = set()

    def pytest_runtest_logreport(self, report: pytest.TestReport) -> None:
        if report.failed:
            self.failed.add(report.nodeid)
        elif report.when == "call" and report.passed and not hasattr(report, "wasxfail"):
            self.passed.add(report.nodeid)

    def pytest_unconfigure(self) -> None:
        with open(self.path, "w", encoding="utf-8") as file:
            file.writelines(f"{node!r}\n" for node in sorted(self.passed - self.failed))


def pytest_configure(config: pytest.Config) -> None:
    path = os.environ.pop("RECORD_PASSED", None)
    if path:
        config.pluginmanager.register(Recorder(path), "record-passed")
