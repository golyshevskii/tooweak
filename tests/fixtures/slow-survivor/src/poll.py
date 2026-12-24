import time


def poll(ready):
    if ready():
        return "ready"
    time.sleep(6)
    return "ready"
