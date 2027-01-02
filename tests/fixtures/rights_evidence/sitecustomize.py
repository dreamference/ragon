"""Keep subprocess HTTP clients inside the fixture's network boundary."""

import ipaddress
import os
import socket
import sys
from pathlib import Path


def guard(event, args):
    """Fail before DNS or connections outside the one loopback server."""
    if event == "socket.connect" and args[0].family in (socket.AF_INET, socket.AF_INET6):
        host, port = args[1][:2]
        if ipaddress.ip_address(host).is_loopback and port == int(os.environ["TEST_PORT"]):
            return
    elif event == "socket.getaddrinfo":
        if args[0] == os.environ["TEST_HOST"] and args[1] == int(os.environ["TEST_PORT"]):
            return
    elif event == "subprocess.Popen":
        command = args[0]
        if command in {os.environ["TEST_OPENSSL"], os.environ["TEST_SSH"]} or (
            (Path(os.environ["PATH"]) / command).parent == Path(os.environ["PATH"])
            and Path(command).name in {"ssh-keygen", "fixture-signer"}
        ):
            return
    else:
        return
    with Path(os.environ["TEST_EGRESS"]).open("a") as log:
        log.write("blocked\n")
    raise PermissionError("outside the test server")


sys.addaudithook(guard)
