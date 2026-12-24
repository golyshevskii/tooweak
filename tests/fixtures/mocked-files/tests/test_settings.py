import importlib
from unittest.mock import mock_open, patch

import settings


def test_name_comes_from_the_file():
    with patch("builtins.open", mock_open(read_data="not python")):
        importlib.reload(settings)
    assert settings.NAME == "not python"
    assert settings.small(1)
    assert not settings.small(5)


def test_limits():
    assert settings.positive(1)
