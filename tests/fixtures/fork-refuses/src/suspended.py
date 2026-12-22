def numbers():
    yield 1
    yield 1 + 1


async def later():
    yield 1
    yield 1 + 1
