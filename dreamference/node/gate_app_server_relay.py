"""The way from the model gate's container to the node's shared app-server (tracker #2085).

The app-server's socket, and the folder Codex keeps the real one in, are gone after a reboot. A
container that mounted them would have Docker make them anew as root before the user's units run, and
Codex refuses such a folder. So the gate's container never sees them: this user service listens in
the gate's own writable folder, which is on disk and mounted already, and carries each connection to
the app-server unchanged. The app-server is dialled for each connection, so either side may restart.
"""

import asyncio
import contextlib
import os
import sys
from pathlib import Path
from typing import Final

CONNECT_TIMEOUT_S: Final[float] = 5.0
CHUNK: Final[int] = 1 << 16
# The socket is made open to this user only.
PRIVATE_UMASK: Final[int] = 0o177
ARGUMENTS: Final[int] = 2


class GateAppServerRelay:
    """Carries the gate's connections to the app-server's socket."""

    @classmethod
    async def copy(cls, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Copies one direction until its sender ends or either side breaks."""
        with contextlib.suppress(OSError):
            while data := await reader.read(CHUNK):
                writer.write(data)
                await writer.drain()

    @classmethod
    async def carry(
        cls, app_server: Path, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        """One connection: closed at once when the app-server does not answer, which the gate tells."""
        try:
            async with asyncio.timeout(CONNECT_TIMEOUT_S):
                far_reader, far_writer = await asyncio.open_unix_connection(str(app_server))
        except (OSError, TimeoutError) as error:
            cls.log(f"the app-server could not be reached: {type(error).__name__}")
            writer.close()
            return
        copies = [
            asyncio.create_task(cls.copy(reader, far_writer)),
            asyncio.create_task(cls.copy(far_reader, writer)),
        ]
        try:
            await asyncio.wait(copies, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for copy in copies:
                copy.cancel()
            far_writer.close()
            writer.close()

    @classmethod
    async def serve(cls, listen: Path, app_server: Path) -> asyncio.Server:
        """Listens on `listen`, in place of a socket file an earlier run left there."""

        async def one(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            await cls.carry(app_server, reader, writer)

        listen.parent.mkdir(parents=True, mode=0o700, exist_ok=True)
        before = os.umask(PRIVATE_UMASK)
        try:
            return await asyncio.start_unix_server(one, str(listen))
        finally:
            os.umask(before)

    @classmethod
    async def run(cls, listen: Path, app_server: Path) -> None:
        """Serves until the process ends."""
        server = await cls.serve(listen, app_server)
        async with server:
            await server.serve_forever()

    @classmethod
    def log(cls, line: str) -> None:
        """Writes one line to stderr (the journal under systemd)."""
        sys.stderr.write(line + "\n")
        sys.stderr.flush()

    @classmethod
    def main(cls, argv: list[str]) -> int:
        """Runs the relay: the socket to listen on, then the app-server's."""
        if len(argv) != ARGUMENTS:
            cls.log("usage: gate_app_server_relay LISTEN_SOCKET APP_SERVER_SOCKET")
            return 2
        asyncio.run(cls.run(Path(argv[0]), Path(argv[1])))
        return 0


if __name__ == "__main__":
    sys.exit(GateAppServerRelay.main(sys.argv[1:]))
