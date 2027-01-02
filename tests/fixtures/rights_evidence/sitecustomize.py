"""Keep subprocess HTTP clients inside the fixture's network boundary."""

import ipaddress
import os
import socket
import sys
from pathlib import Path


def guard(event, args):
    """Fail before DNS or connections outside the one loopback server."""
    if event == "fcntl.flock" and (swap := os.environ.pop("TEST_SWAP", None)):
        ours, stranger = swap.split(":")
        Path(ours).rename(Path(ours).parent / "moved")
        Path(ours).symlink_to(stranger)
    if event == "socket.connect" and args[0].family in (socket.AF_INET, socket.AF_INET6):
        host, port = args[1][:2]
        if ipaddress.ip_address(host).is_loopback and port == int(os.environ["TEST_PORT"]):
            return
    elif event == "socket.getaddrinfo":
        if args[0] == os.environ["TEST_HOST"] and args[1] == int(os.environ["TEST_PORT"]):
            return
    elif event == "subprocess.Popen":
        command = str(args[0])
        # The fixture tools need their own settings, which the command rightly keeps from a tool.
        if args[3] is not None:
            args[3].update(
                {k: v for k, v in os.environ.items() if k.startswith(("TEST_", "PYTHONPATH"))}
            )
        if command in {os.environ["TEST_OPENSSL"], os.environ["TEST_SSH"], "/usr/bin/openssl"} or (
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
sys.platform = os.environ.get("TEST_PLATFORM", sys.platform)
