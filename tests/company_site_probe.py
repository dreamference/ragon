"""What the parts of `scripts/company_site.py` can reach. Run by `test_company_site.py` inside the site.

`company_site_probe.py CHECK` prints one JSON object. The other forms run inside one part.
"""

import http.client
import json
import socket
import ssl
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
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


def reach_all(flows: dict[str, tuple[str, str, int]]) -> dict[str, str | None]:
    with ThreadPoolExecutor() as pool:
        return dict(zip(flows, pool.map(lambda flow: reach(*flow), flows.values()), strict=True))


def connect(address: str, port: int) -> None:
    try:
        with socket.create_connection((address, port), WAIT) as link:
            print(json.dumps(link.recv(100).decode()))
    except TimeoutError:
        print("null")


def drops(enough: int, protocol: str = "tcp") -> list[dict[str, Any]]:
    """The protocol's different drops in the log, once there are `enough` or five seconds have passed."""
    end = time.monotonic() + 5
    while True:
        lines = Path(site.DROPS).read_text().splitlines()
        unique = sorted({tuple(json.loads(line).items()) for line in lines}, key=str)
        seen = [drop for drop in map(dict, unique) if drop["protocol"] == protocol]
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
    flows = {
        "staff_to_staff": ("staff-1", ADDRESS["staff-2"], SSH),
        "staff_to_door": ("staff-1", ADDRESS["primary"], site.DOOR_PORT),
        "primary_to_node": ("primary", ADDRESS["node"], site.NODE_LINK_PORT),
        "staff_to_node": ("staff-1", ADDRESS["node"], site.NODE_LINK_PORT),
        "staff_to_primary_ssh": ("staff-1", ADDRESS["primary"], SSH),
        "primary_to_node_ssh": ("primary", ADDRESS["node"], SSH),
        "node_to_staff": ("node", ADDRESS["staff-1"], SSH),
        "staff_to_router": ("staff-1", site.gateway("staff"), SSH),
    }
    return {
        "address": ADDRESS,
        "own_interfaces": [name for _, name in socket.if_nameindex()],
        **reach_all(flows),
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
    return {"address": ADDRESS, "heard": heard.splitlines(), "drops": drops(1, "udp")}


def strict(authority: str) -> ssl.SSLContext:
    """Trust only the authority in that file, as strictly as Python 3.13 does without being asked."""
    trust = ssl.create_default_context(cafile=authority)
    trust.verify_flags |= ssl.VERIFY_X509_STRICT
    return trust


def fetch(host: str, authority: str) -> None:
    """Ask the proxy for https://HOST/hello, trusting only the certificate authority in that file."""
    link = http.client.HTTPSConnection(*site.PROXY, timeout=10, context=strict(authority))
    link.set_tunnel(host, 443)
    try:
        link.request("GET", "/hello")
        issuer = dict(pair for (pair,) in link.sock.getpeercert()["issuer"])["commonName"]
        print(json.dumps({"issuer": issuer, "body": link.getresponse().read().decode()}))
    except OSError as error:
        print(json.dumps({"error": str(error)}))


def greet(host: str, authority: str) -> None:
    """Open TLS straight to the web server outside, which only the proxy's part may do."""
    try:
        with (
            socket.create_connection((ADDRESS["outside"], 443), 10) as link,
            strict(authority).wrap_socket(link, server_hostname=host) as tls,
        ):
            print(json.dumps({"tls": tls.version()}))
    except OSError as error:
        print(json.dumps({"error": str(error)}))


def leave(host: str, authority: str) -> None:
    """Have the proxy open HOST, and go away without a request."""
    link = http.client.HTTPSConnection(*site.PROXY, timeout=10, context=strict(authority))
    link.set_tunnel(host, 443)
    link.connect()
    link.close()
    print("{}")


def upstream() -> int:
    """How many connections the proxy has to the web server outside. Runs in the proxy's part."""
    rows = [line.split() for line in Path("/proc/net/tcp").read_text().splitlines()[1:]]
    return sum(row[2].endswith(f":{443:04X}") and row[3] == "01" for row in rows)


def upstream_after(check: str, authority: Path) -> int:
    """The same once staff-1's CHECK is over: 0 as soon as there is none, else the number after 3 s."""
    asked(check, "staff-1", "allowed.example.test", authority)
    end = time.monotonic() + 3
    while True:
        command = inside("proxy", "upstream")
        left = int(subprocess.run(command, capture_output=True, text=True, check=True).stdout)
        if not left or time.monotonic() > end:
            return left
        time.sleep(0.1)


def cleanup() -> dict[str, Any]:
    return {
        "certificate_refused": upstream_after("fetch", site.OUTSIDE_CA),
        "left_without_request": upstream_after("leave", site.COMPANY_CA),
        "log": [json.loads(line) for line in site.PROXY_LOG.read_text().splitlines()],
    }


def incomplete() -> dict[str, Any]:
    """A UDP packet that ends after its source port, then a complete one, both to be dropped."""
    subprocess.run(inside("staff-1", "say-half", ADDRESS["node"]), check=True)
    subprocess.run(inside("staff-1", "say", ADDRESS["node"], "whole"), check=True)
    return {"address": ADDRESS, "drops": drops(2, "udp")}


def say_half(address: str) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_RAW, socket.IPPROTO_UDP) as link:
        link.sendto(b"\x14\xe9", (address, 0))


def asked(check: str, part: str, host: str, authority: Path) -> dict[str, str]:
    command = inside(part, check, host, str(authority))
    done = subprocess.run(command, capture_output=True, text=True, check=True)
    return json.loads(done.stdout)


def fetched(part: str, host: str, authority: Path) -> dict[str, str]:
    return asked("fetch", part, host, authority)


def proxy() -> dict[str, Any]:
    start("outside", "serve", str(SSH))
    parts = ("staff-1", "primary", "node")
    flows = {part: (part, ADDRESS["outside"], 443) for part in parts}
    return {
        "address": ADDRESS,
        "allowed": {part: fetched(part, "allowed.example.test", site.COMPANY_CA) for part in parts},
        "upstream": asked("greet", "proxy", "allowed.example.test", site.OUTSIDE_CA),
        "outside_ca_only": fetched("staff-1", "allowed.example.test", site.OUTSIDE_CA),
        "blocked": fetched("staff-1", "blocked.example.test", site.COMPANY_CA),
        "direct": reach_all({**flows, "proxy": ("proxy", ADDRESS["outside"], SSH)}),
        "drops": drops(4),
        "log": [json.loads(line) for line in site.PROXY_LOG.read_text().splitlines()],
    }


CHECKS = {
    "subnets": subnets,
    "multicast": multicast,
    "proxy": proxy,
    "cleanup": cleanup,
    "incomplete": incomplete,
}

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
        case ["fetch", host, authority]:
            fetch(host, authority)
        case ["greet", host, authority]:
            greet(host, authority)
        case ["leave", host, authority]:
            leave(host, authority)
        case ["upstream"]:
            print(upstream())
        case ["say-half", address]:
            say_half(address)
        case [name]:
            print(json.dumps(CHECKS[name]()))
