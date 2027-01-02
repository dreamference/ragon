#!/usr/bin/env python3
"""Run a suite of the release check behind a wall that tells what it asks of the outside (Linux).

    outside_wall.py --state DIR up --dns ADDRESS --allow-net CIDR [--allow-name NAME] [--mode report]
    outside_wall.py --state DIR run --suite ID [--run MARK] [--allow-local PORT] -- COMMAND [ARG ...]
    outside_wall.py --state DIR report --suite ID [--run MARK]
    outside_wall.py --state DIR down [--force]

Each run builds its own network, process and mount namespace, which end with the run, also after a
SIGKILL. No route leads out of that network: this program carries what is allowed through sockets of
its own. Inside, nftables hands the first packet of each connection to this program (NFQUEUE), which
names it and passes judgement. Rules, routes and mounts are made only in those namespaces.

A receipt says: the command ended and left no process, the supervisor ended by itself, all that the
suite had sent was judged, the rules were as they were made, and this wall was still up. It does not
say that nothing can get out. Not seen are: what a suite with administrator rights hides on purpose;
a service socket that the machine makes at a new place during the suite; what an allowed service, or
one of the machine that the call names, asks in its turn.

Ports of the machine itself, on its loopback or at its own address in an allowed network, are open to
a suite only if the call names them: with `--allow-local` those alone, else `localhost:PORT`, a URL
with a port, or `localhost PORT` in the command. For a command that says only `localhost`, the first
port that it asks is open, and told as not declared.

`report` and a plain `down` make nothing, and change nothing that they cannot read; `down --force` is
the way out then, and of these it alone makes a missing lock file again.

The lines at the end of `run` are for people, and a suite can print the same ones. A program takes the
exit status, and `report` with the mark that it gave to `run`.

Exit: 0 clean, 1 the suite asked the outside, 2 the wall or its record cannot be trusted, or a process
outlived its command; else the exit status of the command. Needs CAP_NET_ADMIN and CAP_SYS_ADMIN, and
the tools ip and nft.
"""

import argparse
import asyncio
import contextlib
import ctypes
import errno
import hashlib
import ipaddress
import json
import os
import re
import select
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import time
import uuid
from collections.abc import Callable, Coroutine, Iterator, Mapping
from pathlib import Path
from typing import Any, Final, NamedTuple

if not sys.platform.startswith("win"):  # there this program only says that it needs Linux
    import fcntl
    import resource

Address = ipaddress.IPv4Address | ipaddress.IPv6Address
Place = tuple[Address, int]

NEW_MOUNTS: Final = 0x00020000
NEW_PIDS: Final = 0x20000000
NEW_NET: Final = 0x40000000
CAPABILITIES: Final = {"CAP_NET_ADMIN": 12, "CAP_SYS_ADMIN": 21}
LINUX: Final = "linux"

RELAY: Final = 0x72750001  # the mark of a connection that this program carries
REFUSE: Final = 0x72750002  # the mark of a packet that is answered with a refusal
PASS: Final = 0  # let go on unmarked: it stays inside
DROP: Final = -1
LATER: Final = -2  # a task gives the verdict
TABLE: Final = "outside_wall"
RULES: Final = """table inet outside_wall {
  chain leaving {
    type route hook output priority mangle; policy accept;
    oifname != "wall0" accept
    ip6 daddr ff02::/16 meta l4proto icmpv6 drop
    tcp flags & (syn | ack) != syn meta mark set 0x72750001 accept
    queue num 0
  }
  chain arriving {
    type filter hook prerouting priority -150; policy accept;
    iifname "lo" meta mark & 0xffff0000 == 0x72750000 accept
    iifname "lo" ip daddr 127.0.0.0/8 jump machine
    iifname "lo" ip6 daddr ::1 jump machine
    iifname "lo" accept
    fib daddr oifname != "wall0" accept
    tcp flags & (syn | ack) != syn meta mark set 0x72750001 accept
    queue num 0
  }
  chain machine {
    socket transparent 0 accept
    meta l4proto tcp socket transparent 1 accept
    tcp flags & (syn | ack) != syn accept
    meta l4proto { tcp, udp } queue num 0
  }
  chain carried {
    type filter hook prerouting priority -140; policy accept;
    meta mark 0x72750001 meta nfproto ipv4 meta l4proto tcp tproxy ip to 127.0.0.1:PORT4 accept
    meta mark 0x72750001 meta nfproto ipv6 meta l4proto tcp tproxy ip6 to [::1]:PORT6 accept
  }
  chain refused {
    type filter hook input priority 0; policy accept;
    meta mark 0x72750002 meta l4proto tcp reject with tcp reset
    meta mark 0x72750002 reject with icmpx admin-prohibited
  }
}
"""
# wall0 is a cable to itself: it only makes a route for what would leave, for the rules to see.
LINKS: Final = """link set lo up
link add wall0 type veth peer name wall1
link set wall0 addrgenmode none
link set wall1 addrgenmode none
link set wall0 arp off up
link set wall1 arp off up
"""
ROUTES: Final = """addr add SOURCE dev lo NODAD
route add default dev wall0 src SOURCE
rule add fwmark 0x72750000/0xffff0000 lookup 7275
route add local default dev lo table 7275
"""
IPV4: Final = 4
IPV6: Final = 6
SOURCES: Final = {IPV4: "198.18.0.1", IPV6: "fd72:7500::1"}
FAMILIES: Final = {IPV4: socket.AF_INET, IPV6: socket.AF_INET6}
# IP_TRANSPARENT and IPV6_TRANSPARENT: the right to speak as an address of somebody else
TRANSPARENT: Final = {IPV4: (socket.IPPROTO_IP, 19), IPV6: (socket.IPPROTO_IPV6, 75)}
LOOPBACK: Final = {IPV4: ipaddress.ip_address("127.0.0.1"), IPV6: ipaddress.ip_address("::1")}
PROBES: Final = {IPV4: "203.0.113.1", IPV6: "2001:db8:7275::1"}  # documentation addresses

SUITE_ID: Final = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")
HOST_NAME: Final = re.compile(r"(?=.{1,253}$)[a-z0-9_-]{1,63}(\.[a-z0-9_-]{1,63})*")
DNS_PORT: Final = 53
MOST_PORTS: Final = 65535
MACHINE_NAMES: Final = frozenset({"localhost", "127.0.0.1", "::1"})
# A whole word that names a port of the machine: a URL, or the name and the port alone.
MACHINE_PORT: Final = re.compile(
    r"(?:(?P<url>[A-Za-z][A-Za-z0-9+.-]*://)(?:[^/?#@\\\s]*@)?)?"
    r"(?:localhost|127\.0\.0\.1|\[::1\]):(?P<port>[0-9]+)(?(url)(?:[/?#]\S*)?)"
)
UNDECLARED: Final = "local, not declared"
POINTER: Final = 0xC0  # a length from here on points to an earlier name
LONGEST_LABEL: Final = 63
MOST_LABELS: Final = 127
ONE: Final = b"\0\1"
FRAGMENT: Final = 44  # the IPv6 header of a piece
BETWEEN: Final = frozenset({0, 43, FRAGMENT, 60})  # the headers between IPv6 and TCP
SHORTEST: Final = 8  # a UDP header, and the smallest step between IPv6 headers
LEAVING: Final = 3  # the hook number of local output
READY: Final = b"ready\n"
COMMAND: Final = "--"
RUN: Final = "run"
MODES: Final = (REPORT := "report", REFUSING := "refuse")
NETFILTER: Final = 12  # the netlink family; Python has no name for it
A, CNAME, PTR, AAAA, SVCB, HTTPS = 1, 5, 12, 28, 64, 65
DRAIN_S: Final = 5.0  # how long what a command left behind is recorded before it is ended
READY_S: Final = 30.0  # how long the suite's own namespaces may take
SETTLE_S: Final = 5.0  # how long the record may take to be complete after the last process
STEP_S: Final = 0.01
CONNECT_S: Final = 20.0
IDLE_S: Final = 120.0
STOP_S: Final = 10.0
NO_BYTES: Final = "00000000"
LISTENS: Final = "0A"  # the state of a TCP socket that waits for connections
TRUNCATED: Final = 0x0200  # a DNS answer that did not fit: it is asked for again over TCP
REVERSE: Final = {".in-addr.arpa": 4, ".ip6.arpa": 32}  # how many labels make an address
# Where programs of a machine put their service sockets, and how deep. Those that the kernel lists are
# found anywhere; these folders are searched for the ones that belong to another network namespace.
SOCKET_FOLDERS: Final = {
    "/run": 99, "/var/run": 99, "/tmp": 2, "/var/tmp": 2, "/dev/shm": 3,
    "/var/lib": 2, "/var/snap": 4, "/var/spool": 3,
}  # fmt: skip
HOME_SOCKET_FOLDERS: Final = (
    ".docker", ".colima", ".lima", ".rd", ".orbstack", ".gnupg", ".ssh", ".local/share/containers"
)  # fmt: skip
HOME_DEPTH: Final = 4
SEARCH_S: Final = 60.0
MOST_BYTES: Final = 1 << 24
PROXY: Final = "proxy"
NO_PROXY: Final = "no_proxy"  # so end the settings that name what does not go through a proxy
PROXY_NAME: Final = re.compile(
    r"(https?|ftp|all|wss?|rsync|npm_config(_https)?|.*_https?)_proxy", re.IGNORECASE | re.DOTALL
)
ENDPOINT: Final = re.compile(r"://|[A-Za-z0-9_.\]-]:[0-9]{1,5}(?![0-9])")
LOCKED, ALONE, SHARED = "FLOCK", "WRITE", "READ"  # the kernel's words in its lists of locks
LISTED_PATH: Final = 7  # the field of /proc/net/unix that holds the path


class WallError(Exception):
    """The wall or its record cannot be trusted: nothing may be called clean."""


def _call(name: str, *args: object) -> None:
    if getattr(ctypes.CDLL(None, use_errno=True), name)(*args) != 0:
        code = ctypes.get_errno()
        raise OSError(code, f"{name}: {os.strerror(code)}")


def _mount(source: str, target: str, kind: str, flags: int, options: str = "") -> None:
    words = (os.fsencode(source), os.fsencode(target), kind.encode())
    _call("mount", *words, ctypes.c_ulong(flags), options.encode())


def _tool(*command: str, text: str = "") -> str:
    """Run one of the two system tools on fixed arguments."""
    path = shutil.which(command[0], path=os.environ.get("PATH", "") + ":/usr/sbin:/sbin")
    if path is None:
        raise WallError(f"the tool {command[0]} is missing on this machine")
    done = subprocess.run(
        [path, *command[1:]], input=text, capture_output=True, text=True, timeout=60, check=False
    )
    if done.returncode:
        raise WallError(f"{command[0]} failed: {done.stderr.strip()[:500]}")
    return done.stdout


def _check_rights() -> None:
    status = Path("/proc/self/status").read_text(encoding="ascii", errors="replace")
    held = int(status.split("CapEff:")[1].split()[0], 16)
    missing = [name for name, bit in CAPABILITIES.items() if not held >> bit & 1]
    if missing:
        raise WallError(f"missing capability {', '.join(missing)}: no wall without these rights")


# --- what a packet and a name are ---------------------------------------------------------------


class Packet(NamedTuple):
    """The part of a packet that the judgement needs; ports are 0 where there are none."""

    protocol: int
    source: Place
    target: Place
    payload: bytes


def read_packet(data: bytes) -> Packet:
    """Read an IPv4 or IPv6 packet as the kernel queued it."""
    if data[0] >> 4 == IPV4:
        protocol, piece = data[9], struct.unpack_from("!H", data, 6)[0] & 0x1FFF
        source, target = ipaddress.ip_address(data[12:16]), ipaddress.ip_address(data[16:20])
        body = data[(data[0] & 15) * 4 :]
    else:
        protocol, piece, body = data[6], 0, data[40:]
        source, target = ipaddress.ip_address(data[8:24]), ipaddress.ip_address(data[24:40])
        while protocol in BETWEEN and len(body) >= SHORTEST:
            if protocol == FRAGMENT:
                piece = struct.unpack_from("!H", body, 2)[0] >> 3
            protocol, body = body[0], body[8 if protocol == FRAGMENT else body[1] * 8 + 8 :]
    if piece or protocol not in {socket.IPPROTO_TCP, socket.IPPROTO_UDP} or len(body) < SHORTEST:
        return Packet(-1, (source, 0), (target, 0), b"")
    from_port, to_port = struct.unpack_from("!HH", body)
    return Packet(protocol, (source, from_port), (target, to_port), body[8:])


def read_name(message: bytes, at: int) -> tuple[str, int]:
    """Read a name of a DNS message; a byte that no host name has becomes its number."""
    labels: list[str] = []
    end = -1
    while size := message[at]:
        if size >= POINTER:
            end = at + 2 if end < 0 else end
            target = struct.unpack_from("!H", message, at)[0] & 0x3FFF
            if target >= at:
                raise ValueError("a DNS name points forward")
            at = target
            continue
        label = message[at + 1 : at + 1 + size]
        if size > LONGEST_LABEL or len(label) != size or len(labels) > MOST_LABELS:
            raise ValueError("a DNS name is broken")
        safe = b"abcdefghijklmnopqrstuvwxyz0123456789-_"
        labels.append("".join(chr(c) if c in safe else f"\\{c:03d}" for c in label.lower()))
        at += 1 + size
    return ".".join(labels) or ".", at + 1 if end < 0 else end


class Policy(NamedTuple):
    """What `up` was told, and a token that is new each time."""

    dns: str
    nets: list[str]
    names: list[str]
    mode: str
    token: str


class Record:
    """What one suite asked of the outside, by name as far as a name is known."""

    def __init__(self, policy: Policy, ports: frozenset[int] | None = frozenset()) -> None:
        """Start with nothing asked; `ports` are the machine's services that the call names."""
        self.ports = ports  # None: the call names the machine, but no port: the first one asked
        self.first = 0
        self.dns: Place = (ipaddress.ip_address(policy.dns), DNS_PORT)
        self.nets = [ipaddress.ip_network(net) for net in policy.nets]
        self.allowed = set(policy.names)
        self.refusing = policy.mode == REFUSING
        self.outside: set[str] = set()
        self.local: set[str] = (
            set()
        )  # services of the machine that the call named and the suite used
        self.undeclared: set[str] = set()  # the same, by a port that the call did not name
        self.open: set[tuple[str, int]] = set()  # questions whose answer may still name somebody
        self._chains: dict[Address, set[tuple[str, ...]]] = {}
        self._own = {"localhost", socket.gethostname().lower()}

    def judge(self, target: Address) -> bool:
        """Say whether a request to this address may go on, and write it down if it is outside."""
        chains = self._chains.get(target, set())
        foreign = {next((n for n in chain if n not in self.allowed), "") for chain in chains}
        foreign.discard("")
        if not foreign and any(target in net for net in self.nets):
            return True
        self.outside |= foreign or {chain[0] for chain in chains} or {str(target)}
        return not self.refusing

    def ask(self, query: bytes) -> bytes | None:
        """Note the question; return an answer if it must not go to the name server."""
        try:
            name, end = read_name(query, 12)
            kind = struct.unpack_from("!H", query, end)[0]
            if struct.unpack_from("!HH", query, 2)[0] & 0xF800 or query[4:6] != ONE:
                raise ValueError("not one plain question")
        except (ValueError, IndexError, struct.error):
            self.outside.add(str(self.dns[0]))
            return b"" if self.refusing else None
        if self._passes(name, kind):
            return None
        if kind in {A, AAAA, SVCB, HTTPS} or not self.refusing:
            return None
        # Text and other records carry content: that is a service, not a name.
        return query[:2] + b"\x81\x85\0\1" + bytes(6) + query[12 : end + 4]

    def _passes(self, name: str, kind: int) -> bool:
        """Judge a name when it is asked for, whether or not a connection follows."""
        if name in self.allowed or name in self._own:
            self.open.add((name, kind))
            return True
        address = _reversed(name) if kind == PTR else None
        if address is None:
            self.outside.add(name)
            return False
        here = address.is_loopback or str(address) in SOURCES.values()
        return here or self.judge(address)

    def learn(self, answer: bytes) -> None:
        """Remember which names led to which address."""
        try:
            asked, at = read_name(answer, 12)
            question = (asked, struct.unpack_from("!H", answer, at)[0])
            at += 4
            links: dict[str, str] = {}
            found: list[tuple[str, Address]] = []
            for _ in range(struct.unpack_from("!H", answer, 6)[0]):
                owner, at = read_name(answer, at)
                kind, _, _, size = struct.unpack_from("!HHIH", answer, at)
                at += 10
                if kind == CNAME:
                    links[owner] = read_name(answer, at)[0]
                elif (kind, size) in {(A, 4), (AAAA, 16)}:
                    found.append((owner, ipaddress.ip_address(answer[at : at + size])))
                at += size
        except (ValueError, IndexError, struct.error):
            return  # no name is learned: a request that follows is known by its address
        chain = [asked]
        while (target := links.get(chain[-1])) and target not in chain:
            chain.append(target)
        # An allowed name may lead to one that is not: the name server asked for that one as well.
        self.outside |= set(chain[1:]) - self.allowed - self._own
        if not struct.unpack_from("!H", answer, 2)[0] & TRUNCATED:
            self.open.discard(question)
        for owner, address in found:
            whole = chain[: chain.index(owner) + 1] if owner in chain else [owner]
            self._chains.setdefault(address, set()).add(tuple(whole))

    def names(self) -> list[str]:
        """List what was asked, sorted."""
        return sorted(self.outside)


def _reversed(name: str) -> Address | None:
    """Give the address that a reverse lookup asks about, if the name is exactly that."""
    for end, count in REVERSE.items():
        labels = name.removesuffix(end).split(".")[::-1]
        if name.endswith(end) and len(labels) == count:
            whole = (
                ".".join(labels)
                if count == IPV4
                else ":".join("".join(labels[at : at + 4]) for at in range(0, count, 4))
            )
            with contextlib.suppress(ValueError):
                return ipaddress.ip_address(whole)
    return None


# --- the kernel's side --------------------------------------------------------------------------


class Queue:
    """The packets that the rules hand over (NFQUEUE), over a netlink socket."""

    def __init__(self) -> None:
        """Bind queue 0 of the network namespace that this process is in."""
        self.socket = socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, NETFILTER)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1 << 22)
        self.socket.settimeout(10)
        self.socket.bind((0, 0))
        self._send(2, self._field(1, struct.pack("!BBH", 1, 0, 0)), sure=True)
        whole_packet = self._field(2, struct.pack("!IB", 0xFFFF, 2))
        self._send(2, whole_packet + self._field(3, struct.pack("!I", 16384)), sure=True)
        self.socket.setblocking(False)

    @staticmethod
    def _field(kind: int, data: bytes) -> bytes:
        return struct.pack("=HH", 4 + len(data), kind) + data + bytes(-len(data) % 4)

    def _send(self, kind: int, fields: bytes, *, sure: bool = False) -> None:
        flags = 5 if sure else 1
        head = struct.pack("=IHHIIBBH", 20 + len(fields), 3 << 8 | kind, flags, 0, 0, 0, 0, 0)
        self.socket.send(head + fields)
        if sure and (code := struct.unpack_from("=i", self.socket.recv(4096), 16)[0]):
            raise OSError(-code, f"the packet queue: {os.strerror(-code)}")

    def verdict(self, number: int, mark: int) -> None:
        """Let a packet go on with this mark, or drop it."""
        fields = self._field(2, struct.pack("!II", 0 if mark == DROP else 1, number))
        self._send(1, fields + (self._field(3, struct.pack("!I", mark)) if mark > 0 else b""))

    def packets(self) -> Iterator[tuple[int, bool, Packet]]:
        """Give what waits now: number, whether it is leaving from a local process, packet."""
        while True:
            try:
                data = self.socket.recv(1 << 17)
            except BlockingIOError:
                return
            if struct.unpack_from("=H", data, 4)[0] != 3 << 8:
                continue
            fields, at = {}, 20
            while at + 4 <= len(data):
                size, kind = struct.unpack_from("=HH", data, at)
                fields[kind & 0x3FFF] = data[at + 4 : at + size]
                at += max(4, size + -size % 4)
            number, _, hook = struct.unpack_from("!IHB", fields[1])
            yield number, hook == LEAVING, read_packet(fields[10])


class Wall:
    """One network namespace with its rules. It has no name and ends with its last process."""

    def __init__(self) -> None:
        """Build the wall and prove that it holds."""
        self._home = os.open("/proc/self/ns/net", os.O_RDONLY)
        _call("unshare", NEW_NET)
        try:
            self.net = os.open("/proc/self/ns/net", os.O_RDONLY)
            self._build()
        finally:
            _call("setns", self._home, NEW_NET)
        self._probe()

    @contextlib.contextmanager
    def inside(self) -> Iterator[None]:
        """Make sockets and start tools behind the wall."""
        _call("setns", self.net, NEW_NET)
        try:
            yield
        finally:
            _call("setns", self._home, NEW_NET)

    def _build(self) -> None:
        self.versions = [IPV4, IPV6] if Path("/proc/self/net/if_inet6").exists() else [IPV4]
        switch = Path("/proc/sys/net/ipv6/conf/all/disable_ipv6")
        if IPV6 in self.versions and int(switch.read_text()):
            switch.write_text("0")
        _tool("ip", "-batch", "-", text=LINKS)
        rules = RULES
        self.listeners = []
        for version in self.versions:
            routes = ROUTES.replace("SOURCE", SOURCES[version])
            # Without the word an IPv6 address is not ready at once.
            routes = routes.replace("NODAD", "nodad" if version == IPV6 else "")
            _tool("ip", f"-{version}", "-batch", "-", text=routes)
            listener = self.speaker(socket.SOCK_STREAM, (LOOPBACK[version], 0))
            listener.listen(1024)
            rules = rules.replace(f"PORT{version}", str(listener.getsockname()[1]))
            self.listeners.append(listener)
        if IPV6 not in self.versions:
            rules = re.sub(".*PORT6.*\n", "", rules)
        self.queue = Queue()
        _tool("nft", "-f", "-", text=rules)
        self._rules = self._listed()

    @staticmethod
    def speaker(kind: socket.SocketKind, place: Place) -> socket.socket:
        """Make a socket here that may speak as any address."""
        speaker = socket.socket(FAMILIES[place[0].version], kind)
        speaker.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        speaker.setsockopt(*TRANSPARENT[place[0].version], 1)
        speaker.bind((str(place[0]), place[1]))
        speaker.setblocking(False)
        return speaker

    @staticmethod
    def _listed() -> str:
        return _tool("nft", "list", "table", "inet", TABLE)

    def _probe(self) -> None:
        """Ask an outside address from inside: it must come to the queue and be refused."""
        for version in self.versions:
            with self.inside():
                asking = socket.socket(FAMILIES[version])
            with asking:
                asking.setblocking(False)
                asking.connect_ex((PROBES[version], 9))
                select.select([self.queue.socket], [], [], 10)
                seen = list(self.queue.packets())
                for number, _, _ in seen:
                    self.queue.verdict(number, REFUSE)
                select.select([], [asking], [], 10)
                end = asking.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR)
            if [str(packet.target[0]) for _, _, packet in seen] != [PROBES[version]] or (
                end != errno.ECONNREFUSED
            ):
                raise WallError(f"the wall does not hold for IPv{version}")

    def check(self) -> None:
        """Refuse if the rules are not as they were put up, or if a packet was not seen."""
        with self.inside():
            if self._listed() != self._rules:
                raise WallError("the rules of the wall were changed during the suite")
        if self._queued()[5:7] != ["0", "0"]:
            raise WallError("the recorder lost packets")

    def _queued(self) -> list[str]:
        """Read what the kernel says of the queue: 2 is what waits, 5 and 6 what was lost."""
        with self.inside():
            lines = Path("/proc/self/net/netfilter/nfnetlink_queue").read_text().splitlines()
        if len(lines) != 1:
            raise WallError("the packet queue is not as it was made")
        return lines[0].split()

    def waiting(self) -> str:
        """Name what the kernel still holds for this program, or nothing."""
        if int(self._queued()[2]):
            return "packets in the queue"
        if select.select(self.listeners, [], [], 0)[0]:
            return "connections that nobody took yet"
        with self.inside():
            rows = [row for name in ("tcp", "tcp6") for row in _sockets(name)]
        # Only what this program has the other end of: a container of the suite may be gone.
        ends = [[place.removeprefix(MAPPED) for place in row[1:3]] for row in rows]
        unsent = [end for end, row in zip(ends, rows, strict=True) if row[4][:8] != NO_BYTES]
        return "data on its way" if any(end[::-1] in ends for end in unsent) else ""


# --- the recorder, which also carries what is allowed -------------------------------------------


class Recorder:
    """Judge each request of one suite and carry those that may go on."""

    def __init__(self, wall: Wall, record: Record) -> None:
        """Start to judge at once."""
        self.wall = wall
        self.record = record
        self.loop = asyncio.get_running_loop()
        self.failed: asyncio.Future[None] = self.loop.create_future()
        self._tasks: set[asyncio.Task[None]] = set()
        self._dials: dict[asyncio.Task[None], int] = {}  # and the packet that waits for each
        self._unread: set[socket.socket] = set()  # the suite may have sent more than was taken in
        self._ready: dict[tuple[Place, Place], socket.socket | None] = {}
        self._flows: dict[tuple[Place, Place], socket.socket] = {}
        self._mouths: dict[Place, socket.socket] = {}
        self.loop.add_reader(wall.queue.socket, self._guarded)
        for listener in wall.listeners:
            self.loop.add_reader(listener, self._guarded)

    def _start(self, work: Coroutine[Any, Any, None]) -> "asyncio.Task[None]":
        task = self.loop.create_task(work)
        self._tasks.add(task)
        task.add_done_callback(self._ended)
        return task

    def _ended(self, task: "asyncio.Task[None]") -> None:
        self._tasks.discard(task)
        if not task.cancelled() and (why := task.exception()):
            self._fail(why)

    def _fail(self, why: BaseException) -> None:
        if not self.failed.done():
            self.failed.set_exception(WallError(f"the recorder stopped: {why!r}"))

    def _guarded(self) -> None:
        try:
            self.drain()
            for listener in self.wall.listeners:
                self._accept(listener)
        except Exception as why:  # noqa: BLE001 - told by `failed`
            for source in (self.wall.queue.socket, *self.wall.listeners):
                self.loop.remove_reader(source)
            self._fail(why)

    def drain(self) -> None:
        """Judge every packet that waits."""
        for number, leaving, packet in self.wall.queue.packets():
            mark = self._judge(number, packet, machine=not leaving and packet.target[0].is_loopback)
            if mark != LATER:
                self.wall.queue.verdict(number, mark)

    async def settle(self) -> str:
        """After the last process: take in all that it sent; name what stays open."""
        end = self.loop.time() + SETTLE_S
        while True:
            self.drain()
            for dial in self._dials:
                dial.cancel()  # judged already, and nobody is left whom the connection could serve
            await asyncio.sleep(0)  # what is ready goes first
            names = ", ".join(sorted({name for name, _ in self.record.open}))
            left = "a relay" if self._unread else self.wall.waiting()
            left = left or (f"no answer about {names}" if names else "")
            if not left or self.failed.done() or self.loop.time() > end:
                return left
            await asyncio.sleep(STEP_S)

    def _judge(self, number: int, packet: Packet, *, machine: bool) -> int:
        names = packet.target == self.record.dns
        if names and packet.protocol == socket.IPPROTO_TCP:
            return RELAY  # each question in it is judged on its own
        if machine and not names and packet.target[1] != DNS_PORT:
            self.record.first = self.record.first or packet.target[1]
        if machine and not names and not _heard(packet):
            # Nobody is there, and the suite shall see that: only the resolver's port is told.
            stub = packet.target[1] == DNS_PORT and not self._may_go(packet, machine=True)
            return REFUSE if stub else PASS
        if not names and not self._may_go(packet, machine=machine):
            return REFUSE
        if packet.protocol == socket.IPPROTO_UDP:
            self._datagram(packet)
            return DROP  # its content went out through a socket of this program
        return self._first(number, packet, machine=machine)

    def _may_go(self, packet: Packet, *, machine: bool) -> bool:
        address, port = packet.target
        if not machine and not (port and _is_own(address)):
            return self.record.judge(address)
        if port == DNS_PORT:  # the machine's own resolver would ask in the suite's place
            self.record.outside.add(str(address))
            return not self.record.refusing
        name = f"{address}:{port}" if address.version == IPV4 else f"[{address}]:{port}"
        alone = self.record.ports is None and 0 < port == self.record.first
        if alone or port in (self.record.ports or ()):
            # An address of the machine in a network must be allowed as that as well.
            if not machine and not self.record.judge(address):
                return False
            (self.record.undeclared if alone else self.record.local).add(name)
            return True
        self.record.outside.add(name)  # a service of the machine may ask in its place as well
        return not self.record.refusing

    def _first(self, number: int, packet: Packet, *, machine: bool) -> int:
        if packet.protocol != socket.IPPROTO_TCP:
            return REFUSE  # only TCP and UDP can be carried
        pair = (packet.source, packet.target)
        if pair in self._ready:  # the same first packet again
            return RELAY if self._ready[pair] else DROP
        self._ready[pair] = None
        dial = self._start(self._connect(number, pair, machine=machine))
        self._dials[dial] = number
        dial.add_done_callback(self._dialled)
        return LATER

    async def _connect(self, number: int, pair: tuple[Place, Place], *, machine: bool) -> None:
        """Connect to the real target first, so that the suite sees a closed port as closed."""
        try:
            self._ready[pair] = await self._dial(pair[1])
        except OSError:  # a timeout is one too
            del self._ready[pair]
            self.wall.queue.verdict(number, PASS if machine else REFUSE)
        else:
            self.wall.queue.verdict(number, RELAY)

    def _dialled(self, dial: "asyncio.Task[None]") -> None:
        number = self._dials.pop(dial)
        if dial.cancelled():
            self.wall.queue.verdict(number, DROP)

    async def _dial(self, target: Place) -> socket.socket:
        out = socket.socket(FAMILIES[target[0].version])
        out.setblocking(False)
        try:
            async with asyncio.timeout(CONNECT_S):
                await self.loop.sock_connect(out, (str(target[0]), target[1]))
        except BaseException:
            out.close()
            raise
        return out

    def _accept(self, listener: socket.socket) -> None:
        """Take one connection; from here on it is open until all in it was read."""
        try:
            near, peer = listener.accept()
        except (BlockingIOError, ConnectionError):
            return
        near.setblocking(False)
        source, target = _place(peer), _place(near.getsockname())
        if target == self.record.dns:
            self._unread.add(near)
            self._start(self._names_over_tcp(near))
        elif far := self._ready.pop((source, target), None):
            self._unread.add(near)
            self._start(self._carry(near, far))
        else:
            near.close()

    async def _carry(self, near: socket.socket, far: socket.socket) -> None:
        async def pump(source: socket.socket, sink: socket.socket) -> None:
            try:
                while data := await self.loop.sock_recv(source, 1 << 16):
                    await self.loop.sock_sendall(sink, data)
                sink.shutdown(socket.SHUT_WR)
            finally:
                self._unread.discard(source)

        with near, far, contextlib.suppress(OSError, BaseExceptionGroup):
            async with asyncio.TaskGroup() as both:
                both.create_task(pump(near, far))
                both.create_task(pump(far, near))

    def _datagram(self, packet: Packet) -> None:
        answer = self.record.ask(packet.payload) if packet.target == self.record.dns else None
        if answer is not None:
            self._mouth(packet.target).sendto(answer, _pair(packet.source))
            return
        pair = (packet.source, packet.target)
        with contextlib.suppress(OSError):  # a datagram may be lost
            if pair not in self._flows:
                out = socket.socket(FAMILIES[packet.target[0].version], socket.SOCK_DGRAM)
                out.setblocking(False)
                out.connect(_pair(packet.target))
                self._flows[pair] = out
                self._start(self._answers(pair, out))
            self._flows[pair].send(packet.payload)

    async def _answers(self, pair: tuple[Place, Place], out: socket.socket) -> None:
        mouth = self._mouth(pair[1])
        with out, contextlib.suppress(TimeoutError):
            while True:
                data = await self._next(out)
                if pair[1] == self.record.dns:
                    self.record.learn(data)
                with contextlib.suppress(OSError):
                    mouth.sendto(data, _pair(pair[0]))
        del self._flows[pair]

    async def _next(self, out: socket.socket) -> bytes:
        async with asyncio.timeout(IDLE_S):
            while True:
                # Refused: the other side said that nobody listens. Asked again it is silent.
                with contextlib.suppress(ConnectionRefusedError):
                    return await self.loop.sock_recv(out, 1 << 16)

    def _mouth(self, place: Place) -> socket.socket:
        """Give the socket behind the wall that answers as this outside address."""
        if place not in self._mouths:
            with self.wall.inside():
                self._mouths[place] = self.wall.speaker(socket.SOCK_DGRAM, place)
        return self._mouths[place]

    async def _names_over_tcp(self, near: socket.socket) -> None:
        """Judge each question as it comes, also while the answer to an earlier one is awaited."""
        asked: asyncio.Queue[tuple[bytes, bytes | None]] = asyncio.Queue()
        with near:
            answers = self._start(self._answered(near, asked))
            with contextlib.suppress(OSError):
                while query := await self._message(near):
                    asked.put_nowait((query, self.record.ask(query)))
            self._unread.discard(near)
            asked.put_nowait((b"", None))
            await asyncio.wait({answers}, timeout=IDLE_S)
            answers.cancel()

    async def _answered(
        self, near: socket.socket, asked: "asyncio.Queue[tuple[bytes, bytes | None]]"
    ) -> None:
        with contextlib.suppress(OSError), contextlib.ExitStack() as opened:
            opened.callback(_no_more, near)
            far = None
            while (question := await asked.get())[0]:
                query, answer = question
                if answer is None:
                    far = far or opened.enter_context(await self._dial(self.record.dns))
                    await self._send(far, query)
                    answer = await self._message(far)
                    self.record.learn(answer)
                with contextlib.suppress(OSError):  # who asked may be gone; the record goes on
                    await self._send(near, answer)

    async def _message(self, source: socket.socket) -> bytes:
        """Read one DNS message from a stream; nothing at its end, a broken one if it is cut."""
        size, data = 2, b""
        while len(data) < size:
            more = await self.loop.sock_recv(source, size - len(data))
            if not more:
                return data[:1]
            data += more
            if len(data) == size == 2:  # noqa: PLR2004 - the length comes in two bytes
                size += int.from_bytes(data, "big")
        return data[2:] or b"\0"

    async def _send(self, sink: socket.socket, data: bytes) -> None:
        await self.loop.sock_sendall(sink, len(data).to_bytes(2, "big") + data)


def _no_more(near: socket.socket) -> None:
    with contextlib.suppress(OSError):
        near.shutdown(socket.SHUT_WR)


def _place(name: tuple[Any, ...]) -> Place:
    return ipaddress.ip_address(name[0]), name[1]


def _pair(place: Place) -> tuple[str, int]:
    return str(place[0]), place[1]


def _sockets(table: str) -> list[list[str]]:
    """Read a socket table of the network namespace that this process is in."""
    path = Path("/proc/self/net", table)
    return [row.split() for row in path.read_text().splitlines()[1:]] if path.exists() else []


def _as_listed(packed: bytes) -> str:
    """Write an address as the kernel's tables do: words in the processor's own byte order."""
    words = struct.unpack_from(f"={len(packed) // 4}I", packed)
    return "".join(f"{word:08X}" for word in words)


MAPPED: Final = _as_listed(bytes(10) + b"\xff\xff")  # before an IPv4 address in an IPv6 table


def _is_own(address: Address) -> bool:
    """Say whether an address is the machine's own: then the kernel would speak to it as itself."""
    kind = FAMILIES[address.version], socket.SOCK_DGRAM
    with socket.socket(*kind) as asking, contextlib.suppress(OSError):  # an error: no way there
        asking.connect((str(address), DNS_PORT))  # nothing is sent
        return ipaddress.ip_address(asking.getsockname()[0]) == address
    return False


def _heard(packet: Packet) -> bool:
    """Say whether a process of the machine would hear this packet."""
    tcp = packet.protocol == socket.IPPROTO_TCP
    address, port = packet.target
    place = _as_listed(address.packed)
    for table in ("tcp", "tcp6") if tcp else ("udp", "udp6"):
        for row in _sockets(table):
            heard, _, number = row[1].removeprefix(MAPPED).partition(":")
            here = heard == place or not int(heard, 16)
            if here and int(number, 16) == port and (not tcp or row[3] == LISTENS):
                return True
    return False


# --- the suite's side ---------------------------------------------------------------------------


class Plan(NamedTuple):
    """What a suite runs and what it may see."""

    state: Path
    dns: str
    command: list[str]
    environment: dict[str, str]
    closed: list[str]  # socket files of the machine


class Suite:
    """The command in process and mount namespaces of its own, under a supervisor of ours.

    When the supervisor ends, the kernel ends every other process in the namespace. It is tied to
    this program by a parent-death signal, so a SIGKILL of this program ends the suite too.
    """

    def __init__(self, wall: Wall, plan: Plan, keep: int) -> None:
        """Start the supervisor; it waits for `start`."""
        notes, tell = os.pipe()
        wait, go = os.pipe()
        own = os.open("/proc/self/ns/pid", os.O_RDONLY)
        _call("unshare", NEW_PIDS)
        try:
            self.pid = os.fork()
            if self.pid == 0:
                _supervise(wall.net, plan, (tell, wait, keep))
        finally:
            _call("setns", own, NEW_PIDS)
        os.close(own)
        os.close(tell)
        os.close(wait)
        self._go, self.notes = go, notes
        self.handle = os.pidfd_open(self.pid)
        self._text = b""
        self.status: int | None = None
        self.left = ""  # what was still running when the command had ended

    def start(self) -> None:
        """Wait until the supervisor has set itself up, then let it start the command."""
        ready, _, _ = select.select([self.notes], [], [], READY_S)
        if not ready:
            raise WallError("the suite's own process and mount space: no answer")
        self.read()  # a short note is written whole
        if self._text != READY:
            why = self._text.decode(errors="replace").strip() or "it ended at once"
            raise WallError(f"the suite's own process and mount space: {why}")
        self._text = b""
        os.write(self._go, b"g")

    def read(self) -> bytes:
        """Take what the supervisor wrote."""
        data = os.read(self.notes, 4096)
        self._text += data
        if self._text.startswith(b"exit ") and self._text.endswith(b"\n"):
            status, _, self.left = self._text.decode()[5:-1].partition(" ")
            self.status = int(status)
        return data

    def ended_well(self) -> bool:
        """Say whether the supervisor ended by itself because no process was left."""
        end = os.waitid(os.P_PIDFD, self.handle, os.WEXITED | os.WNOWAIT)
        return end is not None and (end.si_code, end.si_status) == (os.CLD_EXITED, 0)

    def end(self) -> None:
        """End whatever is left and wait until nothing is."""
        with contextlib.suppress(ProcessLookupError):
            signal.pidfd_send_signal(self.handle, signal.SIGKILL)
        with contextlib.suppress(ChildProcessError):
            os.waitpid(self.pid, 0)


def _supervise(net: int, plan: Plan, ends: tuple[int, int, int]) -> None:
    """Set the namespaces up, start the command, and stay until no process is left."""
    tell, wait, _ = ends
    try:
        _call("prctl", 1, signal.SIGKILL, 0, 0, 0)
        for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGPIPE):
            signal.signal(number, signal.SIG_DFL)
        _call("setns", net, NEW_NET)
        last = 2
        for end in (*sorted(ends), os.sysconf("SC_OPEN_MAX")):
            os.closerange(last + 1, end)
            last = end
        _call("unshare", NEW_MOUNTS)
        _hide(plan)
        os.write(tell, READY)
        if not os.read(wait, 1):
            os._exit(1)  # this program is gone
        first = os.fork()
        if first == 0:
            _command(plan)
        with contextlib.suppress(ChildProcessError):  # no process is left
            _reap(first, tell)
        os._exit(0)
    except BaseException as why:  # noqa: BLE001 - a forked process: it may only tell and end
        os.write(tell, f"failed: {why}\n".encode(errors="replace"))
    os._exit(1)


def _reap(first: int, tell: int) -> None:
    while True:
        pid, status = os.wait()
        if pid == first:
            code = os.waitstatus_to_exitcode(status)
            left = _left()
            os.write(tell, f"exit {code if code >= 0 else 128 - code} {left}\n".encode())


def _left() -> str:
    """Name what still runs now that the command has ended; what ended before it is no such thing.

    Every process whose parent is gone is a child of the supervisor, so to have none left is proof.
    """
    try:
        while os.waitpid(-1, os.WNOHANG)[0]:
            pass
    except ChildProcessError:
        return ""
    names = set()
    for folder in Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if folder.name != str(os.getpid()):
                name = (folder / "comm").read_text(errors="replace").strip()
                names.add(re.sub(r"[^A-Za-z0-9._-]", "?", name))
    return ",".join(sorted(names)[:5]) or "a process"


def _command(plan: Plan) -> None:
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    if not plan.command:
        os._exit(0)
    try:
        os.execvpe(plan.command[0], plan.command, plan.environment)
    except OSError as why:
        text = f"outside wall: {plan.command[0]}: {why.strerror}\n"
        os.write(2, text.encode(errors="replace"))
        os._exit(127)


def _hide(plan: Plan) -> None:
    """Change what the suite sees, in its own mount namespace: nothing of the machine changes.

    A socket file is a way round the network namespace: the container service, the system's
    manager and its resolver would all ask the outside in the suite's place.
    """
    read_only, private, bind, remount = 1, 0x44000, 0x1000, 0x20
    _mount("none", "/", "", private)
    _mount("proc", "/proc", "proc", 14)
    for path in plan.closed:
        with contextlib.suppress(FileNotFoundError):
            _mount("/dev/null", path, "", bind)
    state = plan.state
    _mount("tmpfs", str(state), "tmpfs", 14, "mode=755")
    resolver = Path("/etc/resolv.conf").resolve()
    if resolver.is_file():
        mine = state / "resolv.conf"
        mine.write_text(f"nameserver {plan.dns}\n")
        mine.chmod(0o644)
        _mount(str(mine), str(resolver), "", bind)
    _mount("none", str(state), "", remount | bind | read_only | 14)


def _service_sockets() -> dict[str, tuple[int, int]]:
    """List the socket files of the machine, each with what tells it from a later one.

    The kernel names those of this network namespace wherever they lie. A service in another one is
    found in the folders where the usual programs put their sockets.
    """
    rows = Path("/proc/self/net/unix").read_text(errors="surrogateescape").splitlines()[1:]
    fields = [row.split(maxsplit=LISTED_PATH) for row in rows]
    listed = {row[LISTED_PATH] for row in fields if len(row) > LISTED_PATH}
    paths = set(listed)
    home = Path(os.environ.get("HOME") or "/")
    places = SOCKET_FOLDERS | {str(home / name): HOME_DEPTH for name in HOME_SOCKET_FOLDERS}
    if own := os.environ.get("XDG_RUNTIME_DIR"):
        places |= {own: HOME_DEPTH}
    end = time.monotonic() + SEARCH_S
    for top, depth in places.items():
        paths |= set(_special_files(top, depth, end))
    found = {}
    for path in paths:
        sure = path in listed or path.startswith("/run/")
        if (known := _socket_file(path)) and (sure or _answers(path)):
            found[path] = known
    return found


def _special_files(top: str, depth: int, end: float) -> Iterator[str]:
    """Search a folder for what is neither file, folder nor link, without a look at each file."""
    folders = [(top, depth)]
    while folders:
        folder, left = folders.pop()
        if time.monotonic() > end:
            raise WallError(f"{top} holds too much to find the machine's service sockets in time")
        entries: list[os.DirEntry[str]] = []
        with contextlib.suppress(OSError), os.scandir(folder) as found:
            entries = list(found)
        inner = {entry.path for entry in entries if entry.is_dir(follow_symlinks=False)}
        folders += [(path, left - 1) for path in inner if left > 1]
        plain = {e.path for e in entries if e.is_symlink() or e.is_file(follow_symlinks=False)}
        yield from {entry.path for entry in entries} - inner - plain


def _socket_file(path: str) -> tuple[int, int] | None:
    """Tell one socket file from a later one at the same place; None if there is none."""
    with contextlib.suppress(OSError):
        seen = os.lstat(path) if path.startswith("/") else None
        if seen and stat.S_ISSOCK(seen.st_mode):
            return seen.st_dev, seen.st_ino
    return None


def _answers(path: str) -> bool:
    """Tell a service from a file that an ended one left; a later suite may need that place."""
    with socket.socket(socket.AF_UNIX) as asking:
        asking.setblocking(False)
        return asking.connect_ex(path) != errno.ECONNREFUSED


def _came_back(before: dict[str, tuple[int, int]]) -> list[str]:
    """Name the socket files that were made anew: the suite may have reached the new ones."""
    return sorted(path for path, file in before.items() if _socket_file(path) not in {None, file})


def _proxies() -> list[str]:
    """Name the inherited settings that send requests to somebody who asks the outside for them.

    The usual ones are known by name, any other by a value that holds an endpoint. One that names
    what goes past a proxy is none of them, also when its value holds a port.
    """
    return sorted(
        name
        for name, value in os.environ.items()
        if not name.lower().endswith(NO_PROXY)
        and (
            (value and PROXY_NAME.fullmatch(name))
            or (PROXY in name.lower() and ENDPOINT.search(value))
        )
    )


def _interrupted(_number: int, _frame: object) -> None:
    raise WallError("stopped from outside")


def _heed_signals() -> None:
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(number, _interrupted)


class Watch:
    """Hears the end of a suite: its last process is gone, or somebody asks us to stop."""

    def __init__(self, suite: Suite) -> None:
        """Listen to the first process and to the signals that ask for an end."""
        self.suite = suite
        self.late = False  # something had to be ended
        self.loop = asyncio.get_running_loop()
        self.gone: asyncio.Future[None] = self.loop.create_future()
        for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            self.loop.add_signal_handler(number, self._stop)
        self.loop.add_reader(suite.notes, self._note)
        self.loop.add_reader(suite.handle, self._ended)

    def _note(self) -> None:
        if not self.suite.read():
            self.loop.remove_reader(self.suite.notes)
        elif self.suite.status is not None:
            self.loop.call_later(DRAIN_S, self._outlived)

    def _outlived(self) -> None:
        self.late = True
        with contextlib.suppress(ProcessLookupError):
            signal.pidfd_send_signal(self.suite.handle, signal.SIGKILL)

    def _stop(self) -> None:
        if not self.gone.done():
            self.gone.set_exception(WallError("stopped from outside before the suite ended"))

    def _ended(self) -> None:
        self.loop.remove_reader(self.suite.handle)
        if not self.gone.done():
            self.gone.set_result(None)


class Outcome(NamedTuple):
    """How a run ended. `broken` says why its record cannot be trusted; then nothing is clean."""

    status: int
    record: Record
    left: str
    broken: str


async def _watch(wall: Wall, record: Record, suite: Suite) -> str:
    """Record until the last process is gone; say why the record is not whole, if it is not."""
    _, most = resource.getrlimit(resource.RLIMIT_NOFILE)  # the suite keeps its own limit
    resource.setrlimit(resource.RLIMIT_NOFILE, (most, most))
    recorder = Recorder(wall, record)
    watch = Watch(suite)
    suite.start()
    ends = {watch.gone, recorder.failed}
    done, _ = await asyncio.wait(ends, return_when=asyncio.FIRST_COMPLETED)
    for future in done:
        future.result()
    while suite.read():
        pass
    if watch.late:
        return f"what outlived its command had to be ended: {suite.left}"
    if not suite.ended_well():
        return "the supervisor was killed, or ended before the suite did"
    if suite.status is None:
        return "the supervisor ended before the command did"
    unsettled = await recorder.settle()
    if recorder.failed.done():
        recorder.failed.result()
    return f"the recorder has not settled: {unsettled}" if unsettled else ""


def behind(
    policy: Policy, plan: Plan, keep: int, ports: frozenset[int] | None = frozenset()
) -> Outcome:
    """Run a command behind a new wall."""
    _check_rights()
    sockets = _service_sockets()
    wall, record = Wall(), Record(policy, ports)
    suite = Suite(wall, plan._replace(closed=sorted(sockets)), keep)
    try:
        broken = asyncio.run(_watch(wall, record, suite))
    finally:
        _heed_signals()  # the loop has put the defaults back
        suite.end()
    wall.check()
    if again := _came_back(sockets):
        broken = broken or f"a service of the machine came back during the suite: {again[0]!r}"
    return Outcome(suite.status or 0, record, suite.left, broken)


# --- the state folder ---------------------------------------------------------------------------


class Folder:
    """A folder that only this user can write, held open: every name below is looked up in it."""

    handle = -1  # of one that is missing: nothing is in it, and nothing can be made there

    def __init__(self, path: Path | str | None, inside: "Folder | None" = None) -> None:
        """Open it, never through a link, and refuse one that somebody else could write into."""
        if path is None:
            return
        flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
        self.handle = os.open(path, flags, dir_fd=inside.handle if inside else None)
        found = os.fstat(self.handle)
        if found.st_uid != os.geteuid() or found.st_mode & 0o22:
            raise WallError(f"{path} is not a folder that only this user can write")

    def below(self, name: str, *, make: bool = False) -> "Folder":
        """Open a folder in it. One that is missing is made only if the caller says so."""
        if make:
            with contextlib.suppress(FileExistsError):
                os.mkdir(name, 0o700, dir_fd=self.handle)
        return Folder(name, self) if make or self.has(name) else Folder(None)

    def has(self, name: str) -> bool:
        """Say whether something of this name is there."""
        return name in self.names()

    def names(self) -> list[str]:
        """List what is in it."""
        return os.listdir(self.handle) if self.handle >= 0 else []  # noqa: PTH208 - by the handle

    def remove(self, name: str) -> None:
        """Take a file away, if it is there."""
        with contextlib.suppress(FileNotFoundError):
            if self.handle >= 0:
                os.unlink(name, dir_fd=self.handle)

    def file(self, name: str, flags: int) -> int:
        """Open a file of this user's own that nobody else can write."""
        safe = os.O_NOFOLLOW | os.O_NONBLOCK | flags
        handle = os.open(name, safe, 0o600, dir_fd=self.handle)
        found = os.fstat(handle)
        own = stat.S_ISREG(found.st_mode) and found.st_uid == os.geteuid() and found.st_nlink == 1
        if not own or found.st_mode & 0o22 or found.st_size > MOST_BYTES:
            os.close(handle)
            raise WallError(f"{name} is not a file that only this user can write")
        return handle

    def write(self, name: str, body: dict[str, Any]) -> None:
        """Write a record whole or not at all, with a sum over its content."""
        text = json.dumps(body, sort_keys=True)
        whole = json.dumps({"body": body, "sha256": hashlib.sha256(text.encode()).hexdigest()})
        fresh = f".{name}.new"
        self.remove(fresh)
        with open(self.file(fresh, os.O_WRONLY | os.O_CREAT | os.O_EXCL), "w") as output:  # noqa: PTH123
            output.write(whole + "\n")
            output.flush()
            os.fsync(output.fileno())
        os.replace(fresh, name, src_dir_fd=self.handle, dst_dir_fd=self.handle)
        os.fsync(self.handle)

    def read(self, name: str, form: Mapping[str, type]) -> dict[str, Any] | None:
        """Read a record of this form; None if it is not there. A damaged one is an error."""
        try:
            with open(self.file(name, os.O_RDONLY)) as source:  # noqa: PTH123
                whole = json.load(source)
            body = whole["body"]
            text = json.dumps(body, sort_keys=True)
            if whole["sha256"] != hashlib.sha256(text.encode()).hexdigest():
                raise ValueError("its sum does not match")
            if {key: type(value) for key, value in body.items()} != form:
                raise ValueError("it has another form")
            lists = [value for value in body.values() if isinstance(value, list)]
            if not all(isinstance(item, str) for items in lists for item in items):
                raise ValueError("it has another form")
        except FileNotFoundError:
            return None
        except (ValueError, KeyError, TypeError, AttributeError, RecursionError) as why:
            raise WallError(f"{name} is damaged: {why}") from why
        return body

    def lock(self, name: str, how: int, *, patience: float = 0, make: bool = False) -> int:
        """Lock a file; the caller's process holds it until it ends or closes the handle."""
        handle = self.file(name, os.O_RDWR | (os.O_CREAT if make else 0))
        end = time.monotonic() + patience
        while True:
            try:
                fcntl.flock(handle, how | fcntl.LOCK_NB)
            except BlockingIOError:
                if time.monotonic() >= end:
                    os.close(handle)
                    raise
                time.sleep(STEP_S)
            else:
                return handle


POLICY: Final = "wall.json"
GENERATION: Final = "generation.json"  # of the last wall: it stays when that is taken down
STOPPING: Final = "stopping"  # a forced `down` has begun
WALL_LOCK: Final = "wall.lock"  # shared by the runs; `up` and `down` need it alone
RECORD_LOCK: Final = "record.lock"  # held while a receipt and what it depends on change or are read
FOLDERS: Final = ("runs", "receipts", "marks")
RUN_FORM: Final = {"run": str}
WALL_FORM: Final = {"wall": str}
RECEIPT: Final = {
    "suite": str, "run": str, "wall": str, "outside": list, "local": list, UNDECLARED: list,
    "proxies": list, "mode": str, "status": int,
}  # fmt: skip


class State:
    """The folder that names a wall: policy, locks, running suites and receipts."""

    def __init__(self, path: Path, *, make: bool = False) -> None:
        """Open the folder and those in it. Only with `make` is anything made that is missing."""
        self.path, self.make = path.absolute(), make
        self.top = Folder(self.path)
        self.runs, self.receipts, self.marks = (self.top.below(n, make=make) for n in FOLDERS)

    @classmethod
    def found(cls, path: Path, *, make: bool = False) -> "State":
        """Open the folder of a wall that was put up."""
        if not (path / WALL_LOCK).is_file():
            raise WallError("no wall is up in this state folder")
        return cls(path, make=make)

    def missing(self) -> list[str]:
        """Name what every wall that was put up has, and this folder has not."""
        there = self.top.names()
        return [name for name in (*FOLDERS, RECORD_LOCK, WALL_LOCK) if name not in there]

    def unread(self) -> dict[str, str]:
        """Read all that `down` acts on; give what cannot be trusted, each with the reason."""
        bad: dict[str, str] = {}

        def read(folder: Folder, name: str, form: Mapping[str, type]) -> dict[str, Any]:
            try:
                return folder.read(name, form) or {}
            except (WallError, OSError) as why:
                bad[name] = str(why)
                return {}

        for name in self.runs.names():
            if name.endswith(".json"):
                read(self.runs, name, RUN_FORM)
                read(self.receipts, name, RECEIPT)
        last = read(self.top, GENERATION, WALL_FORM)
        policy = read(self.top, POLICY, _POLICY_FORM)
        if policy and GENERATION not in bad and last.get("wall") != policy["token"]:
            bad[POLICY] = f"{POLICY} is not that of the last wall"
        return bad

    def load(self) -> Policy:
        """Give the policy of the wall that is up."""
        if self.top.has(STOPPING):
            raise WallError("the wall is being taken down")
        body = self.top.read(POLICY, _POLICY_FORM)
        if body is None:
            raise WallError("no wall is up in this state folder")
        return Policy(**body)

    def forget_cut_runs(self) -> None:
        """Take away what runs left that were cut off: such a run has no receipt."""
        for name in self.runs.names():
            if name.endswith(".json"):
                self.receipts.remove(name)
                self.runs.remove(name)

    def still(self, policy: Policy) -> None:
        """Refuse if the wall is not the one that was up when the suite began."""
        if self.load() != policy:
            raise WallError("the wall was taken down during the suite")

    @contextlib.contextmanager
    def settled(self) -> Iterator[None]:
        """Hold the record still: what is looked at inside is not changed by another process."""
        try:
            handle = self.top.lock(RECORD_LOCK, fcntl.LOCK_EX, patience=STOP_S, make=self.make)
        except BlockingIOError as why:
            raise WallError("another process holds the record") from why
        try:
            yield
        finally:
            os.close(handle)


_POLICY_FORM: Final = {"dns": str, "nets": list, "names": list, "mode": str, "token": str}


def put_up(path: Path, policy: Policy) -> int:
    """Prove a whole wall with an empty suite, then name it as up."""
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    state = State(path, make=True)
    # Before the lock that names a wall: where that is, everything else is too.
    os.close(state.top.file(RECORD_LOCK, os.O_RDWR | os.O_CREAT))
    try:
        keep = state.top.lock(WALL_LOCK, fcntl.LOCK_EX, make=True)
    except BlockingIOError as why:
        raise WallError("the wall is in use") from why
    if state.top.has(STOPPING):
        raise WallError("the wall is being taken down, or that was cut off: `down --force` ends it")
    old = state.top.read(POLICY, _POLICY_FORM)
    if old is not None and {**old, "token": ""} != {**policy._asdict(), "token": ""}:
        raise WallError("another wall is up in this state folder; take it down first")
    state.top.remove(POLICY)
    end = behind(policy, Plan(state.path, policy.dns, [], {}, []), keep)
    if end.status or end.left or end.broken or end.record.names():
        raise WallError(f"the wall did not pass its own trial {end.broken}".rstrip())
    state.top.write(GENERATION, {"wall": policy.token})
    state.top.write(POLICY, policy._asdict())
    return 0


class Call(NamedTuple):
    """What the caller of `run` asked for."""

    suite: str
    mark: str
    ports: frozenset[int] | None
    command: list[str]


def _begin(state: State, call: Call) -> None:
    """Make this the suite's last run: from here on no earlier receipt counts."""
    with state.settled():
        last = state.marks.read(f"{call.suite}.json", RUN_FORM)
        if last is not None and last["run"] == call.mark:
            raise WallError(f"suite {call.suite} had a run of the mark {call.mark} already")
        state.receipts.remove(f"{call.suite}.json")
        state.marks.write(f"{call.suite}.json", {"run": call.mark})


def _commit(state: State, policy: Policy, receipt: dict[str, Any]) -> None:
    """Write the receipt if this wall is still up, in one step for `report` and `down --force`."""
    name = f"{receipt['suite']}.json"
    with state.settled():
        for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(number, signal.SIG_IGN)  # the run is over: it cannot be stopped any more
        try:
            state.still(policy)
            state.receipts.write(name, receipt)
            state.still(policy)  # `down --force` may have begun while the receipt was made
        except BaseException:
            state.receipts.remove(name)
            raise
        state.runs.remove(name)


def run_suite(path: Path, call: Call) -> int:
    """Run one suite behind its own wall and write its receipt."""
    state, name = State.found(path, make=True), f"{call.suite}.json"
    try:
        state.runs.lock(f"{call.suite}.lock", fcntl.LOCK_EX, make=True)
    except BlockingIOError as why:
        raise WallError(f"suite {call.suite} is running already") from why
    _begin(state, call)
    try:
        keep = state.top.lock(WALL_LOCK, fcntl.LOCK_SH)
    except BlockingIOError as why:
        raise WallError("the wall is being put up or taken down") from why
    state.runs.write(name, {"run": call.mark})
    policy, proxies = state.load(), _proxies()
    refusing = policy.mode == REFUSING
    environment = {k: v for k, v in os.environ.items() if not refusing or k not in proxies}
    plan = Plan(state.path, policy.dns, call.command, environment, [])
    end = behind(policy, plan, keep, call.ports)
    names, proxies = end.record.names(), [re.sub(r"\W", "?", name) for name in proxies]
    local, undeclared = sorted(end.record.local), sorted(end.record.undeclared)
    lines = [
        f"suite: {call.suite}",
        *(f"outside request {'refused' if refusing else 'seen'}: {name}" for name in names),
        *(f"local service of the machine: {name}" for name in local),
        *(f"{UNDECLARED}: {name}" for name in undeclared),
        *(f"inherited proxy setting {'removed' if refusing else 'kept'}: {p}" for p in proxies),
    ]
    # The empty line: the suite's last output may have had no end of line.
    sys.stdout.write("\n" + "\n".join(lines) + "\n")
    sys.stdout.flush()
    if end.broken:
        raise WallError(f"suite {call.suite}: {end.broken}")
    if end.left:
        sys.stderr.write(f"outside wall: {end.left} of suite {call.suite} outlived its command\n")
        return 1 if names and refusing else 2
    seen = {"outside": names, "local": local, UNDECLARED: undeclared, "proxies": proxies}
    head = {"suite": call.suite, "run": call.mark, "wall": policy.token}
    _commit(state, policy, {**head, **seen, "mode": policy.mode, "status": end.status})
    return 1 if names and refusing else end.status


def show(path: Path, suite: str, mark: str | None) -> int:
    """Print the receipt of the suite's last run, if that ran to its end behind the last wall."""
    state, name = State.found(path), f"{suite}.json"
    if gone := state.missing():
        raise WallError(f"suite {suite} has no complete receipt: {', '.join(gone)} missing")
    with state.settled():
        if state.runs.has(name):
            raise WallError(f"the last run of suite {suite} has not ended, or was cut off")
        body = state.receipts.read(name, RECEIPT)
        last = state.marks.read(name, RUN_FORM)
        wall = state.top.read(GENERATION, WALL_FORM)
    if body is not None and body["suite"] != suite:
        raise WallError(f"the receipt of suite {suite} is that of another suite")
    if body is None or last is None or wall is None:
        raise WallError(f"suite {suite} has no complete receipt")
    if body["run"] != last["run"] or mark not in {None, body["run"]}:
        raise WallError(f"the receipt of suite {suite} is that of another run")
    if body["wall"] != wall["wall"]:
        raise WallError(f"the receipt of suite {suite} is that of another wall")
    sys.stdout.write(json.dumps({"suite": suite, "outside": body["outside"]}) + "\n")
    return 0


def _holds(pid: int, file: os.stat_result, how: str) -> bool:
    """Ask the kernel whether a process holds this kind of lock on a file."""
    place = (file.st_dev, file.st_ino)
    for entry in Path(f"/proc/{pid}/fd").iterdir():
        with contextlib.suppress(FileNotFoundError):
            seen = entry.stat()
            told = Path(f"/proc/{pid}/fdinfo/{entry.name}").read_text().split()
            if (seen.st_dev, seen.st_ino) == place and LOCKED in told and how in told:
                return True
    return False


def _stop_runs(state: State, number: signal.Signals) -> None:
    """Signal the runs behind this wall.

    No file is believed for it: a run is a process that, by the kernel's word, holds the lock of a
    suite in this very folder and a share of this wall's lock.
    """
    wall = os.stat(WALL_LOCK, dir_fd=state.top.handle, follow_symlinks=False)
    locks = [name for name in state.runs.names() if name.endswith(".lock")]
    found = [os.stat(n, dir_fd=state.runs.handle, follow_symlinks=False) for n in locks]
    suites = {suite.st_ino: suite for suite in found}
    for row in Path("/proc/locks").read_text().splitlines():
        words = row.split()
        suite = suites.get(int(words[5].rpartition(":")[2])) if words[1] == LOCKED else None
        if suite:
            with contextlib.suppress(OSError):  # it has ended
                _stop(int(words[4]), suite, wall, number)


def _stop(pid: int, suite: os.stat_result, wall: os.stat_result, number: signal.Signals) -> None:
    handle = os.pidfd_open(pid)  # first: what is looked at below is then this very process
    try:
        if _holds(pid, suite, ALONE) and _holds(pid, wall, SHARED):
            signal.pidfd_send_signal(handle, number)
    finally:
        os.close(handle)


def _begin_force(state: State) -> None:
    """Say that the wall goes, tell what cannot be read, and take the policy away by its name.

    A missing lock file is made again, which `report` and a plain `down` never do: without it no run
    could be held off.
    """

    def tell(why: object) -> None:
        sys.stderr.write(f"outside wall: could not be read: {why}\n")

    for name in state.missing():
        tell(f"{name} is missing")
    # First the word, which a run looks for after it wrote its receipt, then the locks.
    try:
        os.close(state.top.file(STOPPING, os.O_WRONLY | os.O_CREAT))
    except (WallError, OSError) as why:
        tell(f"{STOPPING}: {why}")
        state.top.remove(STOPPING)
        os.close(state.top.file(STOPPING, os.O_WRONLY | os.O_CREAT))
    for name in (RECORD_LOCK, WALL_LOCK):
        os.close(state.top.file(name, os.O_RDWR | os.O_CREAT))
    with state.settled():
        unread = state.unread()
        for reason in unread.values():
            tell(reason)
        state.top.remove(POLICY)
        if GENERATION in unread:
            state.top.remove(GENERATION)


def _check_plain(reasons: list[str]) -> None:
    if reasons:
        told = "; ".join(reasons)
        raise WallError(f"nothing was taken away, only `down --force` does it: {told}")


def take_down(path: Path, *, force: bool) -> int:
    """Take the wall away. Receipts of suites that ran to their end stay.

    Without `force` all that it acts on is read first, and what is not understood stays as it is.
    """
    if not any(os.path.lexists(path / name) for name in (WALL_LOCK, POLICY, STOPPING)):
        return 0  # none was ever up here
    state = State(path)
    if force:
        _begin_force(state)
    else:
        _check_plain([f"{name} is missing" for name in state.missing()])
    begun = time.monotonic()
    while True:
        try:
            state.top.lock(WALL_LOCK, fcntl.LOCK_EX)
            break
        except BlockingIOError as why:
            waited = time.monotonic() - begun
            if not force:
                raise WallError("a suite is running behind the wall") from why
            if waited > STOP_S:
                raise WallError("a run behind the wall does not end") from why
            _stop_runs(state, signal.SIGKILL if waited > STOP_S / 2 else signal.SIGTERM)
            time.sleep(0.05)
    with state.settled():
        if not force:
            word = [f"{STOPPING} is there"] if state.top.has(STOPPING) else []
            _check_plain([*word, *state.unread().values()])
        state.top.remove(POLICY)
        state.forget_cut_runs()
        if force:  # else it is the word of another process, which has begun meanwhile
            state.top.remove(STOPPING)
    return 0


# --- the command line ---------------------------------------------------------------------------


def _suite_id(text: str) -> str:
    if not SUITE_ID.fullmatch(text):
        raise argparse.ArgumentTypeError("a suite is letters, digits, dots, dashes, at most 64")
    return text


def _host_name(text: str) -> str:
    name = text.lower().removesuffix(".")
    if not HOST_NAME.fullmatch(name):
        raise argparse.ArgumentTypeError("not a host name")
    return name


def _port(text: str) -> int:
    port = int(text)
    if not 0 < port <= MOST_PORTS or port == DNS_PORT:
        raise argparse.ArgumentTypeError("not a port of a service, or that of a name server")
    return port


def _named_ports(command: list[str]) -> frozenset[int] | None:
    """Give the machine's ports that a command names; None if it names the machine and no port."""
    alone = False
    named: list[str] = []
    for word, after in zip(command, [*command[1:], ""], strict=True):
        if word in MACHINE_NAMES:
            alone = True
            named += [after] if after.isascii() and after.isdigit() else []
        elif place := MACHINE_PORT.fullmatch(word):
            named.append(place["port"])
    if alone and not named:
        return None
    ports = {int(port) for port in named if len(port) <= len(str(MOST_PORTS))}
    return frozenset(port for port in ports if 0 < port <= MOST_PORTS)


def _private_net(text: str) -> str:
    net = ipaddress.ip_network(text)
    if not net.is_private:
        raise argparse.ArgumentTypeError("only a private network can be a test network")
    return str(net)


def _address(text: str) -> str:
    return str(ipaddress.ip_address(text))


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
        allow_abbrev=False,
    )
    parser.add_argument("--state", type=Path, required=True, metavar="DIR")
    actions = parser.add_subparsers(dest="action", required=True)
    up = actions.add_parser("up", allow_abbrev=False, help="prove the wall and name it as up")
    up.add_argument("--dns", type=_address, required=True, metavar="ADDRESS")
    up.add_argument("--allow-net", type=_private_net, action="append", required=True)
    up.add_argument("--allow-name", type=_host_name, action="append", default=[])
    up.add_argument("--mode", choices=MODES, default=REFUSING)
    for name, text in (("run", "run a suite: run --suite ID -- COMMAND"), ("report", "print it")):
        action = actions.add_parser(name, allow_abbrev=False, help=text)
        action.add_argument("--suite", type=_suite_id, required=True, metavar="ID")
        text = "a mark of your own for this run; `report` with it refuses any other run"
        action.add_argument("--run", type=_suite_id, metavar="MARK", help=text)
        if name == RUN:
            text = "let the suite use this port of the machine itself, and no other; it is told"
            action.add_argument(
                "--allow-local", type=_port, action="append", default=[], metavar="PORT", help=text
            )
    down = actions.add_parser("down", allow_abbrev=False, help="take the wall down")
    down.add_argument(
        "--force",
        action="store_true",
        help="also end running suites, and a damaged state; makes a missing lock file again",
    )
    return parser


def main(arguments: list[str]) -> int:
    """Run one command."""
    split = arguments.index(COMMAND) if COMMAND in arguments else len(arguments)
    command = arguments[split + 1 :]
    parser = _parser()
    options = parser.parse_args(arguments[:split])
    if (options.action == RUN) != bool(command):
        parser.error("run, and only run, takes -- COMMAND")
    if sys.platform != LINUX:
        sys.stderr.write("outside wall: this wall works on Linux only\n")
        return 2
    _heed_signals()
    state = options.state
    actions: dict[str, Callable[[], int]] = {
        "up": lambda: put_up(
            state,
            Policy(
                options.dns,
                sorted(set(options.allow_net)),
                sorted(set(options.allow_name)),
                options.mode,
                uuid.uuid4().hex,
            ),
        ),
        "run": lambda: run_suite(
            state,
            Call(
                options.suite,
                options.run or uuid.uuid4().hex,
                frozenset(options.allow_local) or _named_ports(command),
                command,
            ),
        ),
        "report": lambda: show(state, options.suite, options.run),
        "down": lambda: take_down(state, force=options.force),
    }
    try:
        return actions[options.action]()
    except Exception as why:  # noqa: BLE001 - exit 1 would read as a suite that was judged
        sys.stderr.write(f"outside wall: {why or type(why).__name__}\n")
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
