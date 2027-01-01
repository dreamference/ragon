#!/usr/bin/env python3
"""A network that behaves like a company's, built by one command on one Linux machine (tracker #5515).

    python scripts/company_site.py run -- COMMAND [ARGS...]

builds the site in namespaces of its own, runs COMMAND in it and takes everything down when COMMAND
ends. It needs no root, and nothing on the machine's own network changes: the site has no link to it.
It needs bubblewrap, iproute2 and nftables; exit code 75 means that the site cannot be made here.

The site is one router with a subnet on each of its interfaces:

    staff     staff-1, staff-2    people's computers
    services  primary             the Ragon primary
    nodes     node                a node of that primary
    border    proxy               the only way out: an HTTP proxy that inspects TLS
    internet  outside             a web server that stands for the internet

The router passes only the flows in FLOWS and drops the rest. Multicast does not pass at all, not
even between two computers of one subnet, so nothing is found by mDNS. Each drop is one JSON line in
/run/site/drops.jsonl: the rule, both addresses, the protocol and the port; what an incomplete packet
does not say is null. There is no IPv6.

The proxy is at PROXY (see `company_site_proxy.py`). It reaches the names in WEB_SITES that are
allowed and refuses the others; a program must trust /run/site/company-ca.pem to use it. Its log is
/run/site/proxy.jsonl. There is no name server: a program gives the proxy the name.

If the program that logs the drops, the proxy or the web server outside ends while COMMAND runs, the
site is taken down at once, COMMAND with it, and the exit code is 1. So it is when one of them has
ended before COMMAND starts, or is not ready in time.

COMMAND itself has no network. It starts a program in a part with `ip netns exec PART PROGRAM`. It
runs as user 0 of its own user namespace, which is the calling user outside: files it writes stay,
except in /run, which is the site's own.
"""

import contextlib
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import threading
from collections.abc import Iterator
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from dreamference.config.ports import DEFAULT_MODEL_PORT, DOOR_PORT, NODE_LINK_PORT_OFFSET
from scripts.company_site_proxy import PROXY_PORT, WEB_PORT, write_authority

CANNOT_BUILD = 75
NODE_LINK_PORT = DEFAULT_MODEL_PORT + NODE_LINK_PORT_OFFSET
STATE = Path("/run/site")
DROPS = STATE / "drops.jsonl"
PROXY_LOG = STATE / "proxy.jsonl"
COMPANY_CA = STATE / "company-ca.pem"
OUTSIDE_CA = STATE / "outside-ca.pem"
PROXY_PROGRAM = Path(__file__).with_name("company_site_proxy.py")
ROUTER = "router"
SUBNETS = {
    "staff": "10.77.1",
    "services": "10.77.2",
    "nodes": "10.77.3",
    "border": "10.77.4",
    "internet": "203.0.113",
}
# Each part: its subnet and its address.
PARTS = {
    "staff-1": ("staff", "10.77.1.11"),
    "staff-2": ("staff", "10.77.1.12"),
    "primary": ("services", "10.77.2.10"),
    "node": ("nodes", "10.77.3.10"),
    "proxy": ("border", "10.77.4.10"),
    "outside": ("internet", "203.0.113.10"),
}
PROXY = (PARTS["proxy"][1], PROXY_PORT)
# What may cross the router: from a subnet or a part, to a part, on a TCP port.
FLOWS = (
    ("staff", "primary", DOOR_PORT),
    ("primary", "node", NODE_LINK_PORT),
    ("staff", "proxy", PROXY_PORT),
    ("services", "proxy", PROXY_PORT),
    ("nodes", "proxy", PROXY_PORT),
    ("proxy", "outside", WEB_PORT),
)
LOG_GROUP = 5
READY_SECONDS = 60
SANDBOX = (
    *("bwrap", "--unshare-user", "--uid", "0", "--gid", "0", "--cap-add", "ALL"),
    *("--unshare-net", "--unshare-pid", "--die-with-parent"),
    *("--bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/run"),
)


def gateway(subnet: str) -> str:
    return f"{SUBNETS[subnet]}.1"


def inside(part: str) -> list[str]:
    return ["ip", "netns", "exec", part]


def ip(*args: str) -> None:
    subprocess.run(["ip", *args], check=True)


def add_namespace(name: str) -> None:
    ip("netns", "add", name)
    settings = ["net.ipv6.conf.all.disable_ipv6=1", "net.ipv6.conf.default.disable_ipv6=1"]
    subprocess.run([*inside(name), "sysctl", "-qw", *settings], check=True)
    ip("-n", name, "link", "set", "lo", "up")


def build_router() -> None:
    add_namespace(ROUTER)
    for subnet in SUBNETS:
        ip("-n", ROUTER, "link", "add", subnet, "type", "bridge", "mcast_snooping", "0")
        ip("-n", ROUTER, "address", "add", f"{gateway(subnet)}/24", "dev", subnet)
        ip("-n", ROUTER, "link", "set", subnet, "up")
    # Where Docker has loaded br_netfilter, traffic within one subnet would meet the router's rules too.
    settings = "sysctl -qw net.ipv4.ip_forward=1; f=/proc/sys/net/bridge/bridge-nf-call-iptables; "
    settings += "! test -e $f || echo 0 >$f"
    subprocess.run([*inside(ROUTER), "sh", "-ec", settings], check=True)
    subprocess.run([*inside(ROUTER), "nft", "-f", "-"], input=rules(), text=True, check=True)


def add_part(name: str) -> None:
    subnet, address = PARTS[name]
    add_namespace(name)
    ip("-n", ROUTER, "link", "add", name, "type", "veth", "peer", "name", "eth0", "netns", name)
    ip("-n", ROUTER, "link", "set", name, "master", subnet, "up")
    ip("-n", name, "address", "add", f"{address}/24", "dev", "eth0")
    ip("-n", name, "link", "set", "eth0", "up")
    ip("-n", name, "route", "add", "default", "via", gateway(subnet))


def rules() -> str:
    """The rules: what FLOWS names and the answers to it pass; the rest and multicast are logged and dropped."""
    allowed = "\n".join(
        f"ip saddr {f'{SUBNETS[source]}.0/24' if source in SUBNETS else PARTS[source][1]} "
        f"ip daddr {PARTS[target][1]} tcp dport {port} accept"
        for source, target, port in FLOWS
    )
    return f"""
table ip site {{
    chain forward {{
        type filter hook forward priority 0; policy drop;
        ct state established,related accept
        {allowed}
        log prefix "forward" group {LOG_GROUP} queue-threshold 1 drop
    }}
    chain router {{
        type filter hook input priority 0; policy drop;
        log prefix "router" group {LOG_GROUP} queue-threshold 1 drop
    }}
}}
table bridge site {{
    chain forward {{
        type filter hook forward priority 0; policy accept;
        ether type ip meta pkttype multicast log prefix "multicast" group {LOG_GROUP} queue-threshold 1 drop
        meta pkttype multicast drop
    }}
}}
"""


def attributes(data: bytes) -> Iterator[tuple[int, bytes]]:
    while len(data) >= 4:
        length, kind = struct.unpack_from("HH", data)
        if length < 4:
            return
        yield kind & 0x7FFF, data[4:length]
        data = data[(length + 3) & ~3 :]


def messages(data: bytes) -> Iterator[bytes]:
    """The logged packets in what one read of the kernel's log returns."""
    while len(data) >= 16:
        length, kind = struct.unpack_from("IH", data)
        if length < 16:
            return
        if kind == 0x400:  # a packet; the other kind marks the end of a batch
            yield data[16:length]
        data = data[(length + 3) & ~3 :]


def dropped(packet: bytes) -> dict[str, str | int | None]:
    """The addresses, protocol and target port of an IPv4 packet; None for what it is too short to say."""
    if len(packet) < 20:
        return dict.fromkeys(("from", "to", "protocol", "port"))
    number = packet[9]
    ports = packet[(packet[0] & 15) * 4 :]
    return {
        "from": socket.inet_ntoa(packet[12:16]),
        "to": socket.inet_ntoa(packet[16:20]),
        "protocol": {1: "icmp", 2: "igmp", 6: "tcp", 17: "udp"}.get(number, str(number)),
        "port": struct.unpack_from("!H", ports, 2)[0]
        if number in (6, 17) and len(ports) >= 4
        else None,
    }


def drop_line(message: bytes) -> dict[str, str | int | None]:
    """What the log says of one record of the kernel's. An incomplete record is a drop all the same."""
    prefix, payload = 10, 9
    found = dict(attributes(message[4:]))
    rule = found[prefix].rstrip(b"\0").decode() if prefix in found else None
    return {"rule": rule, **dropped(found.get(payload, b""))}


def log_drops() -> None:
    """Write one line for each packet the router's rules log. Runs in the router's namespace."""
    config = 0x401
    link = socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 12)  # NETLINK_NETFILTER
    link.bind((0, 0))
    bind = struct.pack("HHB3x", 5, 1, 1)
    copy_packets = struct.pack("HH", 10, 2) + struct.pack("!IBB", 0xFFFF, 2, 0) + bytes(2)
    for body in (bind, copy_packets):
        message = struct.pack("!BBH", 0, 0, LOG_GROUP) + body
        link.send(struct.pack("IHHII", 16 + len(message), config, 5, 1, 0) + message)
        error = struct.unpack_from("i", link.recv(65536), 16)[0]
        if error:
            raise OSError(-error, "the router's log cannot be read")
    with DROPS.open("a", buffering=1) as log:
        print("ready", flush=True)
        while True:
            for message in messages(link.recv(1 << 20)):
                log.write(json.dumps(drop_line(message)) + "\n")


def start(part: str, program: str | Path, *args: str) -> subprocess.Popen[str]:
    """Start one of the site's own programs in a part, and wait until it is ready, for READY_SECONDS at most."""
    command = [*inside(part), sys.executable, str(program), *args]
    process = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)
    assert process.stdout is not None
    limit = threading.Timer(READY_SECONDS, process.kill)
    limit.start()
    line = process.stdout.readline()
    limit.cancel()
    if line != "ready\n":
        raise SystemExit(f"company_site: {' '.join(args)} did not start")
    return process


def require(programs: dict[str, subprocess.Popen[str]], when: str) -> None:
    """Fail when one of the site's own programs has ended."""
    lost = [name for name, process in programs.items() if process.poll() is not None]
    if lost:
        raise SystemExit(f"company_site: {', '.join(lost)} ended {when}")


def build_and_run(command: list[str]) -> int:
    """Build the site and run the command. Runs in the sandbox, whose end takes everything down."""
    if [name for _, name in socket.if_nameindex()] != ["lo"]:
        raise SystemExit("company_site: refused: this is not an empty network namespace")
    STATE.mkdir(mode=0o700)
    build_router()
    programs = {"log-drops": start(ROUTER, __file__, "log-drops")}
    for name in PARTS:
        add_part(name)
    write_authority(STATE, "company", "Company inspection CA")
    write_authority(STATE, "outside", "Outside web CA")
    programs["outside"] = start("outside", PROXY_PROGRAM, "outside", str(STATE))
    outside = PARTS["outside"][1]
    programs["proxy"] = start("proxy", PROXY_PROGRAM, "proxy", str(STATE), outside)
    require(programs, "before the command started")
    running = subprocess.Popen(command)
    # When several have ended, os.wait collects any one of them: a lost program counts before the command.
    # A process that os.wait has collected is an ended one for poll too.
    _, status = os.wait()
    require(programs, "while the command ran")
    running.returncode = os.waitstatus_to_exitcode(status)
    return running.returncode


def run(command: list[str]) -> int:
    missing = [tool for tool in ("bwrap", "ip", "nft", "sysctl") if shutil.which(tool) is None]
    if missing:
        print(f"company_site: not installed: {', '.join(missing)}", file=sys.stderr)
        return CANNOT_BUILD
    trial = [*SANDBOX, "sh", "-c", "ip netns add trial && nft list tables"]
    tried = subprocess.run(trial, capture_output=True, text=True, check=False)
    if tried.returncode:
        print(f"company_site: no namespaces here: {tried.stderr.strip()}", file=sys.stderr)
        return CANNOT_BUILD
    inner = [*SANDBOX, sys.executable, __file__, "build-and-run", "--", *command]
    return subprocess.run(inner, check=False).returncode


def main(args: list[str]) -> int:
    match args:
        case ["run", "--", _, *_]:
            return run(args[2:])
        case ["build-and-run", "--", _, *_]:
            return build_and_run(args[2:])
        case ["log-drops"]:
            log_drops()
    print("usage: company_site.py run -- COMMAND [ARGS...]", file=sys.stderr)
    return 2


if __name__ == "__main__":
    with contextlib.suppress(KeyboardInterrupt):
        sys.exit(main(sys.argv[1:]))
