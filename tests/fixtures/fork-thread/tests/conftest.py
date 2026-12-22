import threading

LOCK = threading.Lock()
HELD = threading.Event()


def hold():
    with LOCK:
        HELD.set()
        threading.Event().wait()


threading.Thread(target=hold, daemon=True).start()
HELD.wait()
