import atexit
import pathlib
import shutil
import tempfile

TICKETS = pathlib.Path(tempfile.mkdtemp())
atexit.register(shutil.rmtree, TICKETS)
for number in range(3):
    (TICKETS / str(number)).touch()
