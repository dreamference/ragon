"""Answers ssh's password prompt for a provisioning run that holds the passwords.

(specs/DREAMFERENCE_RAGON_FLEET.md §8.2).

With several machines, every password is asked at the start so the slow part runs unattended.
`ssh` then needs the password without a person at its prompt. `sshpass` takes it on argv or in the
environment, and an inherited pipe does not survive (ssh closes every descriptor above stderr
before it runs its askpass program). So the run listens on a Unix socket in its own 0700 folder,
`SSH_ASKPASS` points at a two-line script there that runs `ragon-admin node askpass`, and that
command asks the socket for the password of the host named in `RAGON_ASKPASS_HOST` and prints
it to ssh. Only the socket's path and the host name are in the environment; the password crosses
the socket once per connection and is checked against the peer's uid.
"""

import contextlib
import os
import shlex
import socket
import struct
import sys
import threading
from pathlib import Path
from typing import Final

# The environment variables the askpass script reads. Neither holds a secret.
SOCKET_VARIABLE: Final[str] = "RAGON_ASKPASS_SOCKET"
HOST_VARIABLE: Final[str] = "RAGON_ASKPASS_HOST"

# The longest host name accepted on the socket.
MAX_REQUEST: Final[int] = 512

# macOS has no SO_PEERCRED: its peer credentials are `struct xucred` (cr_version, cr_uid, cr_ngroups,
# cr_groups[16]) at level SOL_LOCAL (0), option LOCAL_PEERCRED (1), from <sys/un.h> and <sys/ucred.h>.
DARWIN_PLATFORM: Final[str] = "darwin"
DARWIN_SOL_LOCAL: Final[int] = 0
DARWIN_LOCAL_PEERCRED: Final[int] = 1
DARWIN_XUCRED_SIZE: Final[int] = 76


class FleetAskpass:
    """Serves held passwords to `ssh` through `SSH_ASKPASS`, for one run."""

    def __init__(self, run_dir: Path, passwords: dict[str, str]) -> None:
        """Initializes the run's askpass socket and password table.

        Args:
            run_dir: The run's 0700 folder.
            passwords: Password by host, as the run asked for them.
        """
        self.run_dir = run_dir
        self.passwords = passwords
        self.socket_path = run_dir / "askpass.sock"
        self.script_path = run_dir / "askpass"
        self._server: socket.socket | None = None
        self._thread: threading.Thread | None = None

    def start(self, admin_command: str) -> None:
        """Writes the askpass script and starts answering.

        Args:
            admin_command: How to run this machine's `ragon-admin` (an absolute path).
        """
        self.script_path.write_text(f"#!/bin/sh\nexec {shlex.quote(admin_command)} node askpass\n")
        self.script_path.chmod(0o700)
        self._server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._server.bind(str(self.socket_path))
        Path(self.socket_path).chmod(0o600)
        self._server.listen(8)
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def environment(self, host: str) -> dict[str, str]:
        """Args: host: The machine the ssh command is for.

        Returns:
            Dict[str, str]: What to add to that ssh's environment.
        """
        return {
            "SSH_ASKPASS": str(self.script_path),
            "SSH_ASKPASS_REQUIRE": "force",
            SOCKET_VARIABLE: str(self.socket_path),
            HOST_VARIABLE: host,
            "DISPLAY": os.environ.get("DISPLAY", ":0"),
        }

    def stop(self) -> None:
        """Stops answering and removes the socket and the script."""
        if self._server is not None:
            # close() alone does not wake a thread waiting in accept() on Linux: it would wait
            # for the rest of the process. shutdown() does, and the thread then ends.
            with contextlib.suppress(OSError):
                self._server.shutdown(socket.SHUT_RDWR)
            if self._thread is not None:
                self._thread.join(5)
                self._thread = None
            self._server.close()
            self._server = None
        for path in (self.socket_path, self.script_path):
            with contextlib.suppress(OSError):
                path.unlink()

    def answer_for(self, host: str) -> str | None:
        """Args: host: A host name.

        Returns:
            Optional[str]: The password held for it, if any.
        """
        return self.passwords.get(host)

    def _serve(self) -> None:
        while self._server is not None:
            try:
                connection, _ = self._server.accept()
            except OSError:
                return
            with connection:
                if not self._same_user(connection):
                    continue
                host = connection.recv(MAX_REQUEST).decode("utf-8", "replace").strip()
                password = self.answer_for(host)
                if password is not None:
                    connection.sendall(password.encode("utf-8"))

    @classmethod
    def _same_user(cls, connection: socket.socket) -> bool:
        return cls._peer_uid(connection) == os.getuid()

    @classmethod
    def _peer_uid(cls, connection: socket.socket) -> int | None:
        """The uid of the process at the other end of the socket, or None when it cannot be read.

        Args:
            connection: An accepted Unix socket connection.

        Returns:
            int | None: The peer's uid (Linux `SO_PEERCRED`, macOS `LOCAL_PEERCRED`); None on
            another platform or a failed read, which refuses the peer.
        """
        peercred = getattr(socket, "SO_PEERCRED", None)
        try:
            if peercred is not None:
                credentials = connection.getsockopt(
                    socket.SOL_SOCKET, peercred, struct.calcsize("3i")
                )
                _, uid, _ = struct.unpack("3i", credentials)
                return int(uid)
            if sys.platform == DARWIN_PLATFORM:
                credentials = connection.getsockopt(
                    DARWIN_SOL_LOCAL, DARWIN_LOCAL_PEERCRED, DARWIN_XUCRED_SIZE
                )
                _, uid = struct.unpack_from("2I", credentials)
                return int(uid)
        except (OSError, struct.error):
            return None
        return None

    @classmethod
    def ask(cls) -> int:
        """The `ragon-admin node askpass` side.

        asks the run's socket and prints the password for ssh to read.

        Returns:
            int: 0 when a password was printed, 1 otherwise (ssh then fails the login).
        """
        path, host = os.environ.get(SOCKET_VARIABLE), os.environ.get(HOST_VARIABLE)
        if not path or not host:
            return 1
        password = _fetch_password(path, host)
        if password is None:
            return 1
        sys.stdout.write(password + "\n")
        return 0


def _fetch_password(path: str, host: str) -> str | None:
    """Reads the password held for the host off the run's socket.

    Args:
        path: The run's Unix socket.
        host: The host name the password is held for.

    Returns:
        str | None: The password the run sent; None on any failed or empty read.
    """
    try:
        client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    except OSError:
        return None
    with client:
        try:
            client.connect(path)
        except OSError:
            return None
        password = _request_password(client, host)
    if password is None:
        return None
    return password.decode("utf-8")


def _request_password(client: socket.socket, host: str) -> bytes | None:
    """Sends the host name and reads the reply, closing the sender half first.

    Args:
        client: A connected Unix socket.
        host: The host name the password is held for.

    Returns:
        bytes | None: The bytes the run sent; None on any failed or empty read.
    """
    try:
        client.sendall(host.encode("utf-8"))
        client.shutdown(socket.SHUT_WR)
        chunks = []
        while True:
            chunk = client.recv(4096)
            if not chunk:
                break
            chunks.append(chunk)
    except OSError:
        return None
    if not chunks:
        return None
    return b"".join(chunks)
