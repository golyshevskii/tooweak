import os
import subprocess
import sys

import pytest

from shop.cart import discount, shipping


def test_discount() -> None:
    assert discount(1200) == 1000
    assert discount(100) == 100


@pytest.mark.parametrize("total", [5000, 100])
def test_shipping_far_from_boundary(total: int) -> None:
    assert shipping(total) == (0 if total == 5000 else 150)


def test_child_process_sees_the_same_code() -> None:
    out = subprocess.run(
        [sys.executable, "-c", "from shop.cart import shipping; print(shipping(1200))"],
        capture_output=True,
        text=True,
        check=True,
        env={**os.environ, "PYTHONPATH": os.pathsep.join(["src", os.environ.get("PYTHONPATH", "")])},
    )
    assert out.stdout.strip() == "0"
