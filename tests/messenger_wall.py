"""Runs a command whose network has only the ports given to it: `PORT=UNIX-SOCKET... -- COMMAND...`.

`messenger_vendors.walled_ragon` starts it inside a network namespace, where it opens each port and
leads it to the socket outside. It must import nothing but the standard library.
"""

import asyncio
import signal
import ssl
import sys
from contextlib import suppress


async def pump(reader, writer):
    """Copies one direction of a connection until it ends."""
    with suppress(OSError, ssl.SSLError):
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    with suppress(OSError, ssl.SSLError, RuntimeError):
        writer.close()


async def join(reader, writer, opened):
    """Connects a client with the connection `opened` leads to."""
    try:
        up_reader, up_writer = await opened
    except OSError:
        writer.close()
        return
    await asyncio.gather(pump(reader, up_writer), pump(up_reader, writer))


async def run(doors, command):
    """Opens each port of `doors`, then runs `command` until it ends or this program is stopped."""
    for port, path in doors:

        async def client(reader, writer, path=path):
            await join(reader, writer, asyncio.open_unix_connection(path))

        await asyncio.start_server(client, "127.0.0.1", port)
    child = await asyncio.create_subprocess_exec(*command)
    asyncio.get_running_loop().add_signal_handler(signal.SIGTERM, child.terminate)
    return await child.wait()


if __name__ == "__main__":
    split = sys.argv.index("--")
    given = [word.partition("=") for word in sys.argv[1:split]]
    opened = [(int(port), path) for port, _, path in given]
    sys.exit(asyncio.run(run(opened, sys.argv[split + 1 :])))
