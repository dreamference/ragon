"""Cooperative reservations for TCP ports that services must bind themselves."""

import errno
import random
import socket
from collections.abc import Callable, Iterator
from contextlib import ExitStack, contextmanager
from typing import Final

import pytest

from dreamference.config.ports import ENGINE_PORT_OFFSET, NODE_LINK_PORT_OFFSET

# Keep these numbers and both derived ports below the usual ephemeral range.
CLAIMABLE: Final = range(20000, 22000)
LOCAL: Final = "127.0.0.1"


def unused(port: int) -> bool:
    """Check TCP with a plain wildcard bind, including lingering connections."""
    with socket.socket() as probe:
        try:
            probe.bind(("", port))
        except OSError:
            return False
    return True


def mark_if_free(port: int, marks: ExitStack, *, derived: bool = True) -> bool:
    """Keep UDP marks in `marks` if every requested number can be bound on TCP.

    Mark each number so overlapping single ports and derived sets also conflict.
    An unsuccessful claim drops any partial marks before returning.
    """
    offsets = (0, ENGINE_PORT_OFFSET, NODE_LINK_PORT_OFFSET) if derived else (0,)
    with ExitStack() as trial:
        for offset in offsets:
            number = port + offset
            mark = trial.enter_context(socket.socket(type=socket.SOCK_DGRAM))
            try:
                mark.bind((LOCAL, number))
            except OSError:
                return False
            if not unused(number):
                return False
        marks.enter_context(trial.pop_all())
    return True


@contextmanager
def claim_port(*, derived: bool = False) -> Iterator[int]:
    """Yield a TCP port, marking its number until the context exits.

    Pass `derived=True` to reserve the engine and node-link numbers as well.
    The UDP marks exclude other claims while leaving TCP for the service.
    """
    with ExitStack() as marks:
        for port in random.sample(CLAIMABLE, len(CLAIMABLE)):
            if mark_if_free(port, marks, derived=derived):
                yield port
                return
        raise OSError(errno.EADDRINUSE, "no free test port to claim")


@pytest.fixture
def claim() -> Iterator[Callable[..., int]]:
    """Return a picker that holds all its claims until fixture teardown."""
    with ExitStack() as marks:

        def pick(*, derived: bool = False) -> int:
            return marks.enter_context(claim_port(derived=derived))

        yield pick
