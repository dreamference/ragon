"""Check an actual TCP forwarding surface for the native hooks proof."""

import socket
import ssl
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


def check_tls_route(host, port, name, cafile, expected):
    """Probe the fixture SNI through the shared relay frontend."""
    context = ssl.create_default_context(cafile=cafile)
    try:
        with socket.create_connection((host, port), timeout=5) as raw:
            with context.wrap_socket(raw, server_hostname=name):
                actual = "open"
    except (ConnectionResetError, ssl.SSLEOFError):
        actual = "closed"
    except OSError:
        raise ValueError("fixture relay TLS failed without a route refusal") from None
    if actual != expected:
        raise ValueError(f"expected {expected} fixture TLS route")


def check_reverse_sockets(lines, main_port, hooks_port, expected):
    """Read the real relay's `ss -H -ltn` output for the two reverse binds."""
    if main_port == hooks_port:
        raise ValueError("the primary and hooks must use distinct tunnel ports")
    ports = {
        fields[3].rsplit(":", 1)[-1]
        for line in lines
        if (fields := line.split()) and fields[0] == "LISTEN" and len(fields) >= 5
    }
    if main_port not in ports:
        raise ValueError("the primary reverse bind is missing")
    if (hooks_port in ports) != (expected == "open"):
        raise ValueError(f"expected {expected} second reverse bind")


if __name__ == "__main__":
    try:
        if sys.argv[1] == "tls":
            _, _, host, port, name, cafile, expected = sys.argv
            check_tls_route(host, int(port), name, cafile, expected)
        elif sys.argv[1] == "reverse":
            check_reverse_sockets(sys.stdin, *sys.argv[2:])
        else:
            raise ValueError("expected tls or reverse probe")
    except ValueError as error:
        raise SystemExit(str(error)) from None
