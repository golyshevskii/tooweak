import pathlib
import sys

ROOT = pathlib.Path(__file__).parent.parent
LINK = ROOT / "link"
if not LINK.exists():
    LINK.symlink_to(ROOT / "src")
sys.path.insert(0, str(LINK))

pytest_plugins = ["pytester"]
