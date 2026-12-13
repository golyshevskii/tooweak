import os

import pytest

from shop.tax import tax


@pytest.fixture(scope="session")
def tax_of_1000() -> float:
    return tax(1000)


@pytest.fixture(autouse=True)
def run_log(request: pytest.FixtureRequest) -> None:
    log = os.environ.get("SHOP_RUN_LOG")
    if log:
        with open(log, "a", encoding="utf-8") as file:
            file.write(f"{os.getpid()} {request.node.nodeid}\n")
