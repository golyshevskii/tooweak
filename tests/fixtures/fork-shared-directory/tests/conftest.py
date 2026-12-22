import os
import shutil
import tempfile


def pytest_configure():
    os.environ["SHARED"] = tempfile.mkdtemp()


def pytest_unconfigure():
    shutil.rmtree(os.environ["SHARED"])
