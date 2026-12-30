"""Check an actual TCP forwarding surface for the native hooks proof."""

import socket
import sys


def check_forward(host, port, expected):
    """Distinguish a refused connection from loss of the relay route."""
    try:
        with socket.create_connection((host, port), timeout=5):
            actual = "open"
    except ConnectionRefusedError:
        actual = "closed"
    except OSError:
        raise ValueError("fixture relay unreachable") from None
    if actual != expected:
        raise ValueError(f"expected {expected} fixture route")


if __name__ == "__main__":
    try:
        check_forward(sys.argv[1], int(sys.argv[2]), sys.argv[3])
    except ValueError as error:
        raise SystemExit(str(error)) from None
