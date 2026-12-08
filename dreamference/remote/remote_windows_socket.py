"""One listening TCP socket of the Windows primary."""

from typing import NamedTuple


class Socket(NamedTuple):
    """One listening TCP socket from `netstat -ano`."""

    address: str
    port: int
    pid: int


__all__ = ["Socket"]
