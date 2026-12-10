"""Minimal asyncio HTTP/1.1 client and server (standard library only).

The load generator needs thousands of in-flight requests and open SSE streams in one
process, so it cannot use threads. This is the smallest client that does keep-alive,
content-length and chunked bodies, and the smallest server the stub needs.
"""

from __future__ import annotations

import asyncio
import json
import time
from collections import deque


class HttpError(Exception):
    pass


async def _read_headers(reader: asyncio.StreamReader):
    head = await reader.readuntil(b"\r\n\r\n")
    lines = head[:-4].decode("latin-1").split("\r\n")
    first = lines[0]
    headers: dict[str, str] = {}
    cookies: list[str] = []
    for line in lines[1:]:
        k, _, v = line.partition(":")
        k = k.strip().lower()
        v = v.strip()
        if k == "set-cookie":
            cookies.append(v)
        headers[k] = v
    return first, headers, cookies


async def _read_body(reader: asyncio.StreamReader, headers: dict[str, str], on_chunk=None):
    if headers.get("transfer-encoding", "").lower() == "chunked":
        out = bytearray()
        while True:
            size_line = await reader.readuntil(b"\r\n")
            size = int(size_line.split(b";")[0].strip(), 16)
            if size == 0:
                # trailers
                while True:
                    line = await reader.readuntil(b"\r\n")
                    if line == b"\r\n":
                        break
                break
            chunk = await reader.readexactly(size)
            await reader.readexactly(2)
            out += chunk
            if on_chunk:
                on_chunk(chunk)
        return bytes(out), True
    if "content-length" in headers:
        n = int(headers["content-length"])
        data = await reader.readexactly(n) if n else b""
        return data, True
    data = await reader.read(-1)
    return data, False  # connection close delimited


class Response:
    __slots__ = ("status", "headers", "cookies", "body", "elapsed", "first_byte")

    def __init__(self, status, headers, cookies, body, elapsed, first_byte):
        self.status = status
        self.headers = headers
        self.cookies = cookies
        self.body = body
        self.elapsed = elapsed
        self.first_byte = first_byte

    def json(self):
        return json.loads(self.body.decode() or "null")

    def text(self):
        return self.body.decode("utf-8", "replace")


class Client:
    """Keep-alive connection pool to one host. `limit` caps open sockets."""

    def __init__(self, host: str, port: int, limit: int = 4096, source: str | None = None):
        self.source = source
        self.host = host
        self.port = port
        self.idle: deque = deque()
        self.sem = asyncio.Semaphore(limit)
        self.opened = 0

    async def _conn(self):
        while self.idle:
            r, w = self.idle.popleft()
            if not w.is_closing() and not r.at_eof():
                return r, w
        r, w = await asyncio.open_connection(
            self.host, self.port, local_addr=(self.source, 0) if self.source else None)
        self.opened += 1
        return r, w

    async def request(self, method: str, path: str, body=None, headers=None, timeout: float = 60.0) -> Response:
        data = b""
        hdrs = {"host": f"{self.host}:{self.port}", "connection": "keep-alive"}
        if body is not None:
            data = body if isinstance(body, bytes) else json.dumps(body).encode()
            hdrs.setdefault("content-type", "application/json")
        if headers:
            hdrs.update({k.lower(): v for k, v in headers.items()})
        hdrs["content-length"] = str(len(data))
        head = f"{method} {path} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in hdrs.items()) + "\r\n"
        started = time.monotonic()
        async with self.sem:
            reader, writer = await self._conn()
            ok = False
            try:
                async def go():
                    writer.write(head.encode("latin-1") + data)
                    await writer.drain()
                    first, rh, cookies = await _read_headers(reader)
                    fb = time.monotonic() - started
                    status = int(first.split(" ", 2)[1])
                    rb, framed = await _read_body(reader, rh)
                    return status, rh, cookies, rb, framed, fb

                status, rh, cookies, rb, framed, fb = await asyncio.wait_for(go(), timeout)
                ok = framed and rh.get("connection", "").lower() != "close"
                return Response(status, rh, cookies, rb, time.monotonic() - started, fb)
            finally:
                if ok:
                    self.idle.append((reader, writer))
                else:
                    writer.close()

    async def close(self):
        while self.idle:
            _, w = self.idle.popleft()
            w.close()


# ------------------------------------------------------------------------------ server


async def serve(handler, host: str, port: int):
    """`handler(method, path, headers, body) -> (status, headers, body_bytes)` (async)."""

    async def conn(reader: asyncio.StreamReader, writer: asyncio.StreamWriter):
        try:
            while True:
                try:
                    first, headers, _ = await _read_headers(reader)
                except (asyncio.IncompleteReadError, ConnectionError):
                    break
                method, path, _ = first.split(" ", 2)
                body, _ = await _read_body(reader, headers) if (
                    "content-length" in headers or "transfer-encoding" in headers
                ) else (b"", True)
                try:
                    status, rh, rb = await handler(method, path, headers, body)
                except Exception as e:  # noqa: BLE001
                    status, rh, rb = 500, {}, f"stub error: {e!r}".encode()
                rh = dict(rh)
                rh["content-length"] = str(len(rb))
                head = f"HTTP/1.1 {status} X\r\n" + "".join(f"{k}: {v}\r\n" for k, v in rh.items()) + "\r\n"
                writer.write(head.encode("latin-1") + rb)
                await writer.drain()
        except (ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            writer.close()

    return await asyncio.start_server(conn, host, port, backlog=4096)
