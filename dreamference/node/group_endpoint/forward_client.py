"""The client's side of a forwarded request: an HTTP/1.1 answer, written as it comes."""

import asyncio
import json
from collections.abc import Iterable
from http import HTTPStatus

from dreamference.node.group_endpoint.errors import GroupEndpointError


class ForwardClient:
    """Writes one answer to a client and closes nothing: the connection stays its owner's.

    A caller that counts tokens or renames the model does it in a subclass, in `data`.
    """

    def __init__(self, writer: asyncio.StreamWriter, extra: Iterable[tuple[str, str]] = ()) -> None:
        """Start with nothing written.

        Args:
            writer: The client's connection.
            extra: Headers the primary adds to every answer.
        """
        self._writer = writer
        self._extra = tuple(extra)
        self.status = 0

    @property
    def opened(self) -> bool:
        """Whether the client has the first byte: from here on no retry is silent."""
        return self.status != 0

    async def start(self, status: int, headers: Iterable[tuple[str, str]]) -> None:
        """Write the head of the answer."""
        self.status = status
        reason = HTTPStatus(status).phrase if status in HTTPStatus else "Unknown"
        lines = [f"HTTP/1.1 {status} {reason}"]
        lines += [f"{name}: {value}" for name, value in (*headers, *self._extra)]
        lines += ["Transfer-Encoding: chunked", "Connection: close", "", ""]
        await self._write("\r\n".join(lines).encode("latin-1"))

    async def data(self, piece: bytes) -> None:
        """Write a piece of the body."""
        if piece:
            await self._write(b"%x\r\n%b\r\n" % (len(piece), piece))

    async def end(self) -> None:
        """Write the end of the body."""
        await self._write(b"0\r\n\r\n")

    async def error(self, error: GroupEndpointError) -> None:
        """Write an answer that is an error."""
        await self.start(
            error.status, (("content-type", "application/json"), *error.headers.items())
        )
        await self.data(json.dumps(error.body).encode("utf-8"))
        await self.end()

    async def _write(self, data: bytes) -> None:
        try:
            self._writer.write(data)
            await self._writer.drain()
        except OSError as error:
            raise ConnectionResetError("the client is gone") from error
