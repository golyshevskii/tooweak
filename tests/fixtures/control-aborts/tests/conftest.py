import os
from pathlib import Path

import pytest

SESSIONS = Path(__file__).with_name("sessions")


def pytest_sessionstart(session: pytest.Session) -> None:
    seen = int(SESSIONS.read_text()) if SESSIONS.exists() else 0
    SESSIONS.write_text(str(seen + 1))
    if seen == 1:
        os.environ["SECOND_FAILS"] = "1"
    if seen == 2:
        os.environ["STOP_BEFORE_COLLECTING"] = "1"


def pytest_collection(session: pytest.Session) -> None:
    if os.environ.get("STOP_BEFORE_COLLECTING"):
        pytest.exit("the third session stops before collecting", returncode=2)
