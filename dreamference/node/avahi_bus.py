"""The few calls the door makes to Avahi over the system bus, with the standard library only.

`avahi-publish` cannot tie an address to one network, so a machine on two networks would hand
each of them the other's address; Avahi's own interface can. Records live as long as the
connection that made them: when the door ends, its name goes.
"""

import contextlib
import errno
import os
import socket
import struct
from types import TracebackType
from typing import Final, Self

from dreamference.forge.forge_bind import ForgeBind

BUS_SOCKET: Final[str] = "/run/dbus/system_bus_socket"
AVAHI: Final[str] = "org.freedesktop.Avahi"
SERVER: Final[str] = f"{AVAHI}.Server"
GROUP: Final[str] = f"{AVAHI}.EntryGroup"
BUS: Final[str] = "org.freedesktop.DBus"
TIMEOUT_S: Final[float] = 15.0
IPV4: Final[int] = 0
ANY: Final[int] = -1
# The machine's own name keeps the reverse record; a second one for the address is a conflict.
NO_REVERSE: Final[int] = 16
CALL: Final[int] = 1
REPLY: Final[int] = 2
ERROR: Final[int] = 3
FIELD_PATH: Final[int] = 1
FIELD_INTERFACE: Final[int] = 2
FIELD_MEMBER: Final[int] = 3
FIELD_ERROR: Final[int] = 4
FIELD_REPLY_SERIAL: Final[int] = 5
FIELD_DESTINATION: Final[int] = 6
FIELD_SIGNATURE: Final[int] = 8
HEADER_BYTES: Final[int] = 16
MAX_MESSAGE: Final[int] = 1 << 20
# The type codes of the bus this client knows.
SIGNATURE: Final[str] = "g"
SIGNED: Final[str] = "i"
NUMBERS: Final[str] = "iu"
TEXTS: Final[str] = "so"
LITTLE_ENDIAN: Final[bytes] = b"l"
NOT_FOUND: Final[tuple[str, ...]] = (f"{AVAHI}.TimeoutError", f"{AVAHI}.NotFoundError")
COLLISION_ERROR: Final[str] = f"{AVAHI}.CollisionError"
# An entry group's states, as Avahi numbers them.
ESTABLISHED: Final[int] = 2
COLLISION: Final[int] = 3
FAILURE: Final[int] = 4

Value = int | str


class AvahiBus:
    """One connection to the system bus. Every failure is an `OSError`."""

    def __init__(self, path: str = BUS_SOCKET) -> None:
        """Connects and signs in as this user.

        Args:
            path: The bus's socket.

        Raises:
            OSError: When the bus cannot be reached or refuses this user.
        """
        self.serial = 0
        self.pending = b""
        self.link = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            self.link.settimeout(TIMEOUT_S)
            self.link.connect(path)
            self.link.sendall(
                b"\0AUTH EXTERNAL " + str(os.getuid()).encode().hex().encode() + b"\r\n"
            )
            if not self.link.recv(512).startswith(b"OK"):
                raise PermissionError("the system bus refused this user")
            self.link.sendall(b"BEGIN\r\n")
            self.call(BUS, "/org/freedesktop/DBus", BUS, "Hello")
        except OSError:
            self.link.close()
            raise

    def __enter__(self) -> Self:
        """Returns itself."""
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        trace: TracebackType | None,
    ) -> None:
        """Closes the connection; Avahi then drops what it published."""
        self.close()

    def close(self) -> None:
        """Closes the connection; Avahi then drops what it published."""
        with contextlib.suppress(OSError):
            self.link.close()

    @staticmethod
    def own_addresses() -> dict[str, int]:
        """Returns this machine's IPv4 address on each network it is advertised on, with its interface."""
        found: dict[str, int] = {}
        for interface in ForgeBind.interfaces():
            for address in ForgeBind.lan_addresses([interface]):
                found[address] = int(interface.get("ifindex", ANY))
        return found

    def resolve(self, name: str) -> str | None:
        """Returns the IPv4 address the network gives for a `.local` name; None when none answers.

        Raises:
            OSError: When Avahi could not be asked.
        """
        try:
            answer = self.call(
                AVAHI, "/", SERVER, "ResolveHostName", "iisiu", ANY, IPV4, name, IPV4, 0
            )
        except FileNotFoundError:
            return None
        return str(answer[4])

    def publish(self, name: str, addresses: dict[str, int]) -> str:
        """Publishes a name with one address for each network.

        Returns:
            str: The entry group, for `state`.

        Raises:
            FileExistsError: When this machine already publishes the name for something else.
            OSError: When Avahi refused.
        """
        group = str(self.call(AVAHI, "/", SERVER, "EntryGroupNew")[0])
        for address, interface in addresses.items():
            self.call(
                AVAHI,
                group,
                GROUP,
                "AddAddress",
                "iiuss",
                interface,
                IPV4,
                NO_REVERSE,
                name,
                address,
            )
        self.call(AVAHI, group, GROUP, "Commit")
        return group

    def withdraw(self, group: str) -> None:
        """Takes an entry group's records back."""
        self.call(AVAHI, group, GROUP, "Free")

    def state(self, group: str) -> int:
        """Returns an entry group's state: `ESTABLISHED`, `COLLISION`, `FAILURE` or still on its way."""
        return int(self.call(AVAHI, group, GROUP, "GetState")[0])

    def call(
        self,
        service: str,
        path: str,
        interface: str,
        member: str,
        signature: str = "",
        *values: Value,
    ) -> list[Value]:
        """Makes one call and returns its answer's values.

        Raises:
            FileNotFoundError: When Avahi found no such name.
            FileExistsError: When the name is taken on this machine.
            OSError: For every other refusal, a timeout or a closed bus.
        """
        self.serial += 1
        body = self.encode(signature, values)
        fields = b""
        for code, kind, text in (
            (FIELD_PATH, "o", path),
            (FIELD_DESTINATION, "s", service),
            (FIELD_INTERFACE, "s", interface),
            (FIELD_MEMBER, "s", member),
            (FIELD_SIGNATURE, "g", signature),
        ):
            if text:
                fields += b"\0" * (-len(fields) % 8) + struct.pack(
                    "<BB2s", code, 1, kind.encode() + b"\0"
                )
                fields = self.append(fields, kind, text)
        head = (
            struct.pack("<cBBBIII", b"l", CALL, 0, 1, len(body), self.serial, len(fields)) + fields
        )
        self.link.sendall(head + b"\0" * (-len(head) % 8) + body)
        while True:
            kind_of, reply_to, error, found, payload = self.receive()
            if reply_to != self.serial or kind_of not in (REPLY, ERROR):
                continue
            if kind_of == REPLY:
                return self.decode(found, payload)
            why = f"{member}: {error}"
            if error in NOT_FOUND:
                raise FileNotFoundError(errno.ENOENT, why)
            if error == COLLISION_ERROR:
                raise FileExistsError(errno.EEXIST, why)
            raise OSError(errno.EIO, why)

    @classmethod
    def append(cls, data: bytes, kind: str, value: Value) -> bytes:
        """Adds one value to a message's bytes, aligned as the bus wants it."""
        if kind == SIGNATURE:
            text = str(value).encode()
            return data + bytes([len(text)]) + text + b"\0"
        data += b"\0" * (-len(data) % 4)
        if kind in NUMBERS:
            return data + struct.pack("<" + ("i" if kind == SIGNED else "I"), int(value))
        text = str(value).encode()
        return data + struct.pack("<I", len(text)) + text + b"\0"

    @classmethod
    def encode(cls, signature: str, values: tuple[Value, ...]) -> bytes:
        """Returns the bytes of a call's arguments."""
        data = b""
        for kind, value in zip(signature, values, strict=True):
            data = cls.append(data, kind, value)
        return data

    @classmethod
    def take(cls, data: bytes, at: int, kind: str) -> tuple[Value, int]:
        """Reads one value; returns it and where the next one may start."""
        if kind == SIGNATURE:
            end = at + 1 + data[at]
            return data[at + 1 : end].decode(), end + 1
        at += -at % 4
        number = int(struct.unpack_from("<i" if kind == SIGNED else "<I", data, at)[0])
        if kind in NUMBERS:
            return number, at + 4
        if kind not in TEXTS:
            raise OSError(errno.EPROTO, f"unexpected type {kind!r} on the bus")
        return data[at + 4 : at + 4 + number].decode("utf-8", "replace"), at + 4 + number + 1

    @classmethod
    def decode(cls, signature: str, data: bytes) -> list[Value]:
        """Returns the values of an answer."""
        found: list[Value] = []
        at = 0
        for kind in signature:
            value, at = cls.take(data, at, kind)
            found.append(value)
        return found

    def read(self, size: int) -> bytes:
        """Reads exactly `size` bytes.

        Raises:
            ConnectionError: When the bus closed the connection.
        """
        while len(self.pending) < size:
            more = self.link.recv(65536)
            if not more:
                raise ConnectionError("the system bus closed the connection")
            self.pending += more
        data, self.pending = self.pending[:size], self.pending[size:]
        return data

    def receive(self) -> tuple[int, int, str, str, bytes]:
        """Reads one message: its kind, what it answers, its error's name, its signature and body.

        Raises:
            OSError: When the message is not one this side can read.
        """
        head = self.read(HEADER_BYTES)
        if head[:1] != LITTLE_ENDIAN:
            raise OSError(errno.EPROTO, "the bus answered in another byte order")
        _, kind, _, _, body, _, length = struct.unpack("<cBBBIII", head)
        if body + length > MAX_MESSAGE:
            raise OSError(errno.EMSGSIZE, "an oversized message on the bus")
        fields = self.read(length + -length % 8)[:length]
        payload = self.read(body)
        reply_to, error, signature = 0, "", ""
        at = 0
        while at < length:
            at += -at % 8
            code = fields[at]
            value, at = self.take(fields, at + 4, chr(fields[at + 2]))
            if code == FIELD_REPLY_SERIAL:
                reply_to = int(value)
            elif code == FIELD_ERROR:
                error = str(value)
            elif code == FIELD_SIGNATURE:
                signature = str(value)
        return kind, reply_to, error, signature, payload


__all__ = ["COLLISION", "ESTABLISHED", "FAILURE", "AvahiBus"]
