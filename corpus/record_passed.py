from __future__ import annotations

import os
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    import pytest


class Recorder:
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
