"""
The only way out of a preparation container: `CONNECT` on port 443 to a host named on the command line.

A host that resolves to an address which is not global (private, loopback, link-local, the Docker host)
is refused after resolution, so a listed name cannot be pointed inside the network. Every refusal is
printed. Usage: `python proxy.py HOST...`; it listens on port 3128.
"""

from __future__ import annotations

import asyncio
import ipaddress
import socket
import sys


async def pipe(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except OSError:
        pass
    finally:
        writer.close()


async def serve(reader: asyncio.StreamReader, writer: asyncio.StreamWriter, allowed: set[str]) -> None:
    target = "?"
    try:
        head = (await reader.readuntil(b"\r\n\r\n")).decode("latin-1").split()
        target = head[1] if len(head) > 1 else "?"
        host, _, port = target.rpartition(":")
        if head[0] != "CONNECT" or port != "443" or host.lower() not in allowed:
            raise PermissionError
        infos = await asyncio.get_running_loop().getaddrinfo(host, 443, family=socket.AF_INET, type=socket.SOCK_STREAM)
        address = str(infos[0][4][0])
        if not ipaddress.ip_address(address).is_global:
            raise PermissionError
        up_reader, up_writer = await asyncio.open_connection(address, 443)
    except (PermissionError, IndexError, asyncio.IncompleteReadError, asyncio.LimitOverrunError, OSError) as error:
        print("refused", target, type(error).__name__, flush=True)
        writer.write(b"HTTP/1.1 403 Forbidden\r\n\r\n")
        writer.close()
        return
    writer.write(b"HTTP/1.1 200 OK\r\n\r\n")
    await asyncio.gather(pipe(reader, up_writer), pipe(up_reader, writer))


async def main(allowed: set[str]) -> None:
    server = await asyncio.start_server(lambda reader, writer: serve(reader, writer, allowed), "0.0.0.0", 3128)
    await server.serve_forever()


if __name__ == "__main__":
    asyncio.run(main({host.lower() for host in sys.argv[1:]}))
