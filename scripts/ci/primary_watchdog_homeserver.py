"""A stand-in homeserver on loopback for the watchdog's installed checks.

    python3 primary_watchdog_homeserver.py <log file>

It accepts every message and appends each request, as it came, to the log. The standard library's
sockets only: the Linux fixture's computer has no more.
"""

import socket
import sys
from pathlib import Path
from typing import Final

PORT: Final = 8008
ADDRESS: Final = f"http://127.0.0.1:{PORT}"
ACCOUNT: Final = "administrator-ada"
ROOM: Final = "!ada:node"
ANSWER: Final = b'{"event_id":"$stand-in"}'


def request_of(client: socket.socket) -> bytes:
    """Read one whole request: its head, and as much body as the head says."""
    text = b""
    while b"\r\n\r\n" not in text and (part := client.recv(65536)):
        text += part
    head, _, body = text.partition(b"\r\n\r\n")
    wanted = 0
    for line in head.lower().split(b"\r\n"):
        if line.startswith(b"content-length:"):
            wanted = int(line.split(b":", 1)[1])
    while len(body) < wanted and (part := client.recv(65536)):
        body += part
    return head + b"\r\n\r\n" + body


def serve(server: socket.socket, log: Path) -> None:
    """Answer and note requests for as long as the socket lasts."""
    while True:
        try:
            client, _ = server.accept()
        except OSError:
            return
        with client:
            client.settimeout(10)
            try:
                asked = request_of(client)
                with log.open("ab") as record:
                    record.write(asked + b"\n")
                client.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    b"Content-Length: %d\r\nConnection: close\r\n\r\n" % len(ANSWER) + ANSWER
                )
            except OSError:
                continue


if __name__ == "__main__":
    serve(socket.create_server(("127.0.0.1", PORT)), Path(sys.argv[1]))
