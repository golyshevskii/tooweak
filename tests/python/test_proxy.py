"""`corpus/proxy.py`: only `CONNECT` on port 443 to a listed host with a global address goes through."""

from __future__ import annotations

import asyncio
import socket

import proxy
import pytest

OPEN = asyncio.open_connection


async def talk(allowed: set[str], request: bytes, body: bytes = b"") -> bytes:
    server = await asyncio.start_server(lambda reader, writer: proxy.serve(reader, writer, allowed), "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    reader, writer = await OPEN("127.0.0.1", port)
    writer.write(request + body)
    await writer.drain()
    answer = b""
    while chunk := await asyncio.wait_for(reader.read(1024), 5):
        answer += chunk
        if body and answer.endswith(body.upper()):
            break
    writer.close()
    server.close()
    return answer


@pytest.mark.parametrize(
    ("allowed", "request_line"),
    [
        ({"pypi.org"}, b"GET http://pypi.org/ HTTP/1.1"),
        ({"pypi.org"}, b"CONNECT pypi.org:80 HTTP/1.1"),
        ({"pypi.org"}, b"CONNECT example.com:443 HTTP/1.1"),
        ({"localhost"}, b"CONNECT localhost:443 HTTP/1.1"),
        ({"pypi.org"}, b"CONNECT"),
    ],
)
def test_a_request_outside_the_rules_is_refused_and_printed(
    allowed: set[str], request_line: bytes, capsys: pytest.CaptureFixture[str]
) -> None:
    assert asyncio.run(talk(allowed, request_line + b"\r\n\r\n")) == b"HTTP/1.1 403 Forbidden\r\n\r\n"
    assert capsys.readouterr().out.startswith("refused ")


def test_a_listed_host_with_a_global_address_is_piped_both_ways(monkeypatch: pytest.MonkeyPatch) -> None:
    async def upstream(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        writer.write((await reader.read(5)).upper())
        await writer.drain()
        writer.close()

    async def scenario() -> bytes:
        server = await asyncio.start_server(upstream, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        dialed: list[tuple[str, int]] = []

        async def resolve(*_: object, **__: object) -> list[tuple[object, ...]]:
            return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("151.101.0.223", 443))]

        async def connect(host: str, target: int) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
            dialed.append((host, target))
            return await OPEN("127.0.0.1", port)

        monkeypatch.setattr(asyncio.get_running_loop(), "getaddrinfo", resolve)
        monkeypatch.setattr(asyncio, "open_connection", connect)
        answer = await talk({"pypi.org"}, b"CONNECT PyPI.org:443 HTTP/1.1\r\n\r\n", b"hello")
        server.close()
        assert dialed == [("151.101.0.223", 443)]
        return answer

    assert asyncio.run(scenario()) == b"HTTP/1.1 200 OK\r\n\r\nHELLO"
