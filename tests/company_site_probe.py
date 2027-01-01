"""What the parts of `scripts/company_site.py` can reach. Run by `test_company_site.py` inside the site.

`company_site_probe.py CHECK` prints one JSON object. The other forms run inside one part.
"""

import json
import socket
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

from scripts import company_site as site

ADDRESS = {name: address for name, (_, address) in site.PARTS.items()}
SSH = 22
MDNS = ("224.0.0.251", 5353)
WAIT = 1.5


def inside(part: str, *args: str) -> list[str]:
    return [*site.inside(part), sys.executable, __file__, *args]


def serve(port: int) -> None:
    """Answer every connection with the address it came from."""
    with socket.create_server(("", port)) as server:
        print("ready", flush=True)
        while True:
            client, peer = server.accept()
            with client:
                client.sendall(peer[0].encode())


def start(part: str, *args: str) -> subprocess.Popen[str]:
    process = subprocess.Popen(inside(part, *args), stdout=subprocess.PIPE, text=True)
    assert process.stdout is not None
    assert process.stdout.readline() == "ready\n"
    return process


def reach(part: str, address: str, port: int) -> str | None:
    """The address `part` is seen with at `address`, or None when nothing answers."""
    done = subprocess.run(
        inside(part, "connect", address, str(port)), capture_output=True, text=True, check=True
    )
    return json.loads(done.stdout)


def connect(address: str, port: int) -> None:
    try:
        with socket.create_connection((address, port), WAIT) as link:
            print(json.dumps(link.recv(100).decode()))
    except TimeoutError:
        print("null")


def drops(enough: int) -> list[dict[str, Any]]:
    """The firewall's log, once it has `enough` different drops or five seconds have passed."""
    end = time.monotonic() + 5
    while True:
        lines = Path(site.DROPS).read_text().splitlines()
        unique = sorted({tuple(json.loads(line).items()) for line in lines}, key=str)
        seen = [dict(pairs) for pairs in unique]
        if len(seen) >= enough or time.monotonic() > end:
            return seen
        time.sleep(0.1)


def subnets() -> dict[str, Any]:
    for part, port in (
        ("primary", site.DOOR_PORT),
        ("primary", SSH),
        ("node", site.NODE_LINK_PORT),
        ("node", SSH),
        ("staff-1", SSH),
        ("staff-2", SSH),
    ):
        start(part, "serve", str(port))
    return {
        "address": ADDRESS,
        "own_interfaces": [name for _, name in socket.if_nameindex()],
        "staff_to_staff": reach("staff-1", ADDRESS["staff-2"], SSH),
        "staff_to_door": reach("staff-1", ADDRESS["primary"], site.DOOR_PORT),
        "primary_to_node": reach("primary", ADDRESS["node"], site.NODE_LINK_PORT),
        "staff_to_node": reach("staff-1", ADDRESS["node"], site.NODE_LINK_PORT),
        "staff_to_primary_ssh": reach("staff-1", ADDRESS["primary"], SSH),
        "primary_to_node_ssh": reach("primary", ADDRESS["node"], SSH),
        "node_to_staff": reach("node", ADDRESS["staff-1"], SSH),
        "staff_to_router": reach("staff-1", site.gateway("staff"), SSH),
        "drops": drops(5),
    }


def listen() -> None:
    """Print what arrives on the mDNS group and port within WAIT of the last datagram."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as link:
        link.bind(("", MDNS[1]))
        group = socket.inet_aton(MDNS[0]) + bytes(4)
        link.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, group)
        link.settimeout(WAIT)
        print("ready", flush=True)
        while True:
            try:
                print(link.recv(100).decode(), flush=True)
            except TimeoutError:
                return


def say(address: str, text: str) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as link:
        link.sendto(text.encode(), (address, MDNS[1]))


def multicast() -> dict[str, Any]:
    listener = start("staff-2", "listen")
    for address, text in ((MDNS[0], "to the group"), (ADDRESS["staff-2"], "to the computer")):
        subprocess.run(inside("staff-1", "say", address, text), check=True)
    heard, _ = listener.communicate(timeout=30)
    return {"address": ADDRESS, "heard": heard.splitlines(), "drops": drops(3)}


CHECKS = {"subnets": subnets, "multicast": multicast}

if __name__ == "__main__":
    match sys.argv[1:]:
        case ["serve", port]:
            serve(int(port))
        case ["connect", address, port]:
            connect(address, int(port))
        case ["listen"]:
            listen()
        case ["say", address, text]:
            say(address, text)
        case [name]:
            print(json.dumps(CHECKS[name]()))
