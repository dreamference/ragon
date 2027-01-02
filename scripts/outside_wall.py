#!/usr/bin/env python3
"""Run a suite of the release check behind a wall that tells what it asks of the outside (Linux).

    outside_wall.py --state DIR up --dns ADDRESS --allow-net CIDR [--allow-name NAME] [--mode report]
    outside_wall.py --state DIR run --suite ID -- COMMAND [ARGUMENT ...]
    outside_wall.py --state DIR report --suite ID
    outside_wall.py --state DIR down [--force]

Each run builds its own network, process and mount namespace, and everything in them is gone when
the run is, also after a SIGKILL. No route leads out of that network: this program carries what is
allowed through sockets of its own, so a wall that fails lets nothing out. Inside, nftables hands the
first packet of each connection to this program (NFQUEUE), which names it and passes judgement. The
rules, routes, name service and container service of the machine are never changed.

Exit: 0 clean, 1 the suite asked the outside, 2 the wall or its record cannot be trusted; else the
exit status of the command. Needs CAP_NET_ADMIN and CAP_SYS_ADMIN, and the tools ip and nft.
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
from collections.abc import Callable, Coroutine, Iterator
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
DRAIN_S: Final = 5.0  # how long what a command left behind may take to end
CONNECT_S: Final = 20.0
IDLE_S: Final = 120.0
STOP_S: Final = 10.0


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

    def __init__(self, policy: Policy) -> None:
        """Start with nothing asked."""
        self.dns: Place = (ipaddress.ip_address(policy.dns), DNS_PORT)
        self.nets = [ipaddress.ip_network(net) for net in policy.nets]
        self.allowed = set(policy.names)
        self.refusing = policy.mode == REFUSING
        self.outside: set[str] = set()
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
        if name in self.allowed or name in self._own or kind == PTR:
            return None
        self.outside.add(name)  # to look a name up is to ask for it, also if no connection follows
        if kind in {A, AAAA, SVCB, HTTPS} or not self.refusing:
            return None
        # Text and other records carry content: that is a service, not a name.
        return query[:2] + b"\x81\x85\0\1" + bytes(6) + query[12 : end + 4]

    def learn(self, answer: bytes) -> None:
        """Remember which names led to which address."""
        try:
            asked, at = read_name(answer, 12)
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
        for owner, address in found:
            whole = chain[: chain.index(owner) + 1] if owner in chain else [owner]
            self._chains.setdefault(address, set()).add(tuple(whole))

    def names(self) -> list[str]:
        """List what was asked, sorted."""
        return sorted(self.outside)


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
            lines = Path("/proc/self/net/netfilter/nfnetlink_queue").read_text().splitlines()
        mine = [line.split() for line in lines]
        if [fields[5:7] for fields in mine] != [["0", "0"]]:
            raise WallError("the recorder lost packets")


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
        self._ready: dict[tuple[Place, Place], socket.socket | None] = {}
        self._flows: dict[tuple[Place, Place], socket.socket] = {}
        self._mouths: dict[Place, socket.socket] = {}
        self.loop.add_reader(wall.queue.socket, self._guarded)
        for listener in wall.listeners:
            self._start(self._accept(listener))

    def _start(self, work: Coroutine[Any, Any, None]) -> None:
        task = self.loop.create_task(work)
        self._tasks.add(task)
        task.add_done_callback(self._ended)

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
        except Exception as why:  # noqa: BLE001 - told by `failed`
            self.loop.remove_reader(self.wall.queue.socket)
            self._fail(why)

    def drain(self) -> None:
        """Judge every packet that waits."""
        for number, leaving, packet in self.wall.queue.packets():
            mark = self._judge(number, packet, machine=not leaving and packet.target[0].is_loopback)
            if mark != LATER:
                self.wall.queue.verdict(number, mark)

    def _judge(self, number: int, packet: Packet, *, machine: bool) -> int:
        names = packet.target == self.record.dns
        if names and packet.protocol == socket.IPPROTO_TCP:
            return RELAY  # each question in it is judged on its own
        if not names and not self._may_go(packet, machine=machine):
            return REFUSE
        if packet.protocol == socket.IPPROTO_UDP:
            if machine and not names and not _heard(packet.target[1]):
                return PASS
            self._datagram(packet)
            return DROP  # its content went out through a socket of this program
        return self._first(number, packet, machine=machine)

    def _may_go(self, packet: Packet, *, machine: bool) -> bool:
        if not machine:
            return self.record.judge(packet.target[0])
        if packet.target[1] != DNS_PORT:
            return True
        # The machine's own resolver would ask the outside in the suite's place.
        self.record.outside.add(str(packet.target[0]))
        return not self.record.refusing

    def _first(self, number: int, packet: Packet, *, machine: bool) -> int:
        if packet.protocol != socket.IPPROTO_TCP:
            return REFUSE  # only TCP and UDP can be carried
        pair = (packet.source, packet.target)
        if pair in self._ready:  # the same first packet again
            return RELAY if self._ready[pair] else DROP
        self._ready[pair] = None
        self._start(self._connect(number, pair, machine=machine))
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

    async def _accept(self, listener: socket.socket) -> None:
        while True:
            try:
                near, peer = await self.loop.sock_accept(listener)
            except ConnectionError:
                continue
            source, target = _place(peer), _place(near.getsockname())
            if target == self.record.dns:
                self._start(self._names_over_tcp(near))
            elif far := self._ready.pop((source, target), None):
                self._start(self._carry(near, far))
            else:
                near.close()

    async def _carry(self, near: socket.socket, far: socket.socket) -> None:
        async def pump(source: socket.socket, sink: socket.socket) -> None:
            while data := await self.loop.sock_recv(source, 1 << 16):
                await self.loop.sock_sendall(sink, data)
            sink.shutdown(socket.SHUT_WR)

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
        async def exactly(source: socket.socket, size: int) -> bytes:
            data = b""
            while len(data) < size:
                more = await self.loop.sock_recv(source, size - len(data))
                if not more:
                    raise ConnectionError("the other side ended")
                data += more
            return data

        async def message(source: socket.socket) -> bytes:
            return await exactly(source, int.from_bytes(await exactly(source, 2), "big"))

        async def send(sink: socket.socket, data: bytes) -> None:
            await self.loop.sock_sendall(sink, len(data).to_bytes(2, "big") + data)

        # The question comes first: a name is on record also when the name server is silent.
        with near, contextlib.suppress(OSError), contextlib.ExitStack() as opened:
            far = None
            while True:
                query = await message(near)
                answer = self.record.ask(query)
                if answer is None:
                    far = far or opened.enter_context(await self._dial(self.record.dns))
                    await send(far, query)
                    answer = await message(far)
                    self.record.learn(answer)
                await send(near, answer)


def _place(name: tuple[Any, ...]) -> Place:
    return ipaddress.ip_address(name[0]), name[1]


def _pair(place: Place) -> tuple[str, int]:
    return str(place[0]), place[1]


def _heard(port: int) -> bool:
    """Say whether a process of the machine holds this UDP port."""
    tables = [Path("/proc/self/net") / name for name in ("udp", "udp6")]
    lines = [line for table in tables if table.exists() for line in table.read_text().splitlines()]
    return any(line.split()[1].endswith(f":{port:04X}") for line in lines)


# --- the suite's side ---------------------------------------------------------------------------


class Suite:
    """The command in process and mount namespaces of its own, under a first process of ours.

    When that first process ends, the kernel ends every other one in the namespace. It is tied to
    this program by a parent-death signal, so a SIGKILL of this program ends the suite too.
    """

    def __init__(self, wall: Wall, state: Path, dns: str, command: list[str], keep: int) -> None:
        """Start the first process; it waits for `start`."""
        notes, tell = os.pipe()
        wait, go = os.pipe()
        own = os.open("/proc/self/ns/pid", os.O_RDONLY)
        _call("unshare", NEW_PIDS)
        try:
            self.pid = os.fork()
            if self.pid == 0:
                _first_process(wall.net, state, dns, command, (tell, wait, keep))
        finally:
            _call("setns", own, NEW_PIDS)
        os.close(own)
        os.close(tell)
        os.close(wait)
        self._go, self.notes = go, notes
        self.handle = os.pidfd_open(self.pid)
        self._text = b""
        self.status: int | None = None

    def start(self) -> None:
        """Wait until the first process has set itself up, then let it start the command."""
        ready, _, _ = select.select([self.notes], [], [], 30)
        self.read()
        if not ready or self._text != READY:
            why = self._text.decode(errors="replace").strip() or "no answer"
            raise WallError(f"the suite's own process and mount space: {why}")
        self._text = b""
        os.write(self._go, b"g")

    def read(self) -> bytes:
        """Take what the first process wrote."""
        data = os.read(self.notes, 4096)
        self._text += data
        if self._text.startswith(b"exit ") and self._text.endswith(b"\n"):
            self.status = int(self._text[5:])
        return data

    def end(self) -> None:
        """End whatever is left and wait until nothing is."""
        with contextlib.suppress(ProcessLookupError):
            signal.pidfd_send_signal(self.handle, signal.SIGKILL)
        with contextlib.suppress(ChildProcessError):
            os.waitpid(self.pid, 0)


def _first_process(
    net: int, state: Path, dns: str, command: list[str], ends: tuple[int, int, int]
) -> None:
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
        _hide(state, dns)
        os.write(tell, READY)
        if not os.read(wait, 1):
            os._exit(1)  # this program is gone
        first = os.fork()
        if first == 0:
            _command(command)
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
            os.write(tell, b"exit %d\n" % (code if code >= 0 else 128 - code))


def _command(command: list[str]) -> None:
    os.closerange(3, os.sysconf("SC_OPEN_MAX"))
    if not command:
        os._exit(0)
    try:
        os.execvp(command[0], command)
    except OSError as why:
        os.write(2, f"outside wall: {command[0]}: {why.strerror}\n".encode(errors="replace"))
        os._exit(127)


def _hide(state: Path, dns: str) -> None:
    """Change what the suite sees, in its own mount namespace: nothing of the machine changes.

    A socket file is a way round the network namespace: the container service, the system's
    manager and its resolver would all ask the outside in the suite's place.
    """
    read_only, private, bind, remount = 1, 0x44000, 0x1000, 0x20
    _mount("none", "/", "", private)
    _mount("proc", "/proc", "proc", 14)
    for path in [Path(folder, name) for folder, _, files in os.walk("/run") for name in files]:
        with contextlib.suppress(FileNotFoundError):
            if path.is_socket() and not path.is_symlink():
                _mount("/dev/null", str(path), "", bind)
    _mount("tmpfs", str(state), "tmpfs", 14, "mode=755")
    resolver = Path("/etc/resolv.conf").resolve()
    if resolver.is_file():
        mine = state / "resolv.conf"
        mine.write_text(f"nameserver {dns}\n")
        mine.chmod(0o644)
        _mount(str(mine), str(resolver), "", bind)
    _mount("none", str(state), "", remount | bind | read_only | 14)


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
        self.late = False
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


async def _watch(wall: Wall, record: Record, suite: Suite) -> bool:
    """Record until the last process is gone; say whether one had to be ended."""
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
    recorder.drain()
    if suite.status is None:
        raise WallError("the suite's first process ended before the command did")
    return watch.late


def behind(policy: Policy, state: Path, command: list[str], keep: int) -> tuple[int, Record, bool]:
    """Run a command behind a new wall: its exit status, its record, whether it left a process."""
    _check_rights()
    wall, record = Wall(), Record(policy)
    suite = Suite(wall, state, policy.dns, command, keep)
    try:
        late = asyncio.run(_watch(wall, record, suite))
    finally:
        _heed_signals()  # the loop has put the defaults back
        suite.end()
    wall.check()
    return suite.status or 0, record, late


# --- the state folder ---------------------------------------------------------------------------


def _write(path: Path, body: dict[str, Any]) -> None:
    """Write a file whole or not at all, with a sum over its content."""
    text = json.dumps(body, sort_keys=True)
    whole = json.dumps({"body": body, "sha256": hashlib.sha256(text.encode()).hexdigest()})
    fresh = path.with_name(f".{path.name}.new")
    with fresh.open("w", encoding="utf-8") as output:
        output.write(whole + "\n")
        output.flush()
        os.fsync(output.fileno())
    fresh.replace(path)
    folder = os.open(path.parent, os.O_RDONLY)
    os.fsync(folder)
    os.close(folder)


def _read(path: Path) -> dict[str, Any] | None:
    """Read such a file; None if it is not there. One that is damaged is an error."""
    try:
        whole = json.loads(path.read_text(encoding="utf-8"))
        body = whole["body"]
        text = json.dumps(body, sort_keys=True)
        if not isinstance(body, dict) or (
            whole["sha256"] != hashlib.sha256(text.encode()).hexdigest()
        ):
            raise ValueError("its sum does not match")
    except FileNotFoundError:
        return None
    except (ValueError, KeyError, TypeError) as why:
        raise WallError(f"{path.name} is damaged: {why}") from why
    return body


class State:
    """The folder that names a wall: policy, locks, running suites and receipts."""

    def __init__(self, folder: Path) -> None:
        """Name the files in the folder; touch none."""
        self.folder = folder.absolute()
        self.policy = self.folder / "wall.json"
        self.lock_file = self.folder / "wall.lock"
        self.runs = self.folder / "runs"
        self.receipts = self.folder / "receipts"

    def own(self) -> None:
        """Refuse a folder that somebody else could write into."""
        found = self.folder.lstat()
        if not stat.S_ISDIR(found.st_mode) or found.st_uid != os.geteuid() or found.st_mode & 0o22:
            raise WallError("the state folder is not a folder that only this user can write")

    def load(self) -> Policy:
        """Give the policy of the wall that is up."""
        body = _read(self.policy)
        if body is None:
            raise WallError("no wall is up in this state folder")
        return Policy(**body)

    @staticmethod
    def lock(path: Path, how: int) -> int:
        """Lock a file without waiting; the caller's process holds it until it ends."""
        handle = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            fcntl.flock(handle, how | fcntl.LOCK_NB)
        except OSError:
            os.close(handle)
            raise
        return handle


def put_up(state: State, policy: Policy) -> int:
    """Prove a whole wall with an empty suite, then name it as up."""
    state.folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    state.own()
    try:
        keep = state.lock(state.lock_file, fcntl.LOCK_EX)
    except BlockingIOError as why:
        raise WallError("the wall is in use") from why
    old = _read(state.policy)
    if old is not None and {**old, "token": ""} != {**policy._asdict(), "token": ""}:
        raise WallError("another wall is up in this state folder; take it down first")
    state.policy.unlink(missing_ok=True)
    status, record, late = behind(policy, state.folder, [], keep)
    if status or late or record.names():
        raise WallError("the wall did not pass its own trial")
    for folder in (state.runs, state.receipts):
        folder.mkdir(mode=0o700, exist_ok=True)
    _write(state.policy, policy._asdict())
    return 0


def run_suite(state: State, suite: str, command: list[str]) -> int:
    """Run one suite behind its own wall and write its receipt."""
    if not state.lock_file.exists() or not state.runs.is_dir():
        raise WallError("no wall is up in this state folder")
    state.own()
    try:
        os.set_inheritable(state.lock(state.runs / f"{suite}.lock", fcntl.LOCK_EX), False)
    except BlockingIOError as why:
        raise WallError(f"suite {suite} is running already") from why
    receipt, running = state.receipts / f"{suite}.json", state.runs / f"{suite}.json"
    receipt.unlink(missing_ok=True)
    try:
        keep = state.lock(state.lock_file, fcntl.LOCK_SH)
    except BlockingIOError as why:
        raise WallError("the wall is being put up or taken down") from why
    _write(running, {"pid": os.getpid(), "started": _started(os.getpid())})
    try:
        policy = state.load()  # after the line above: `down --force` takes the policy away first
        status, record, late = behind(policy, state.folder, command, keep)
        names = record.names()
        word = "refused" if record.refusing else "seen"
        lines = [f"suite: {suite}", *(f"outside request {word}: {name}" for name in names)]
        # The empty line: the suite's last output may have had no end of line.
        sys.stdout.write("\n" + "\n".join(lines) + "\n")
        sys.stdout.flush()
        if late:
            raise WallError(f"a process of suite {suite} outlived it and was ended")
        if state.load() != policy:
            raise WallError("the wall was taken down during the suite")
        _write(receipt, {"suite": suite, "outside": names, "mode": policy.mode, "status": status})
    except BaseException:
        receipt.unlink(missing_ok=True)
        raise
    finally:
        running.unlink(missing_ok=True)
    return 1 if names and record.refusing else status


def show(state: State, suite: str) -> int:
    """Print the receipt of a suite that ran to its end."""
    body = _read(state.receipts / f"{suite}.json")
    if body is None:
        raise WallError(f"suite {suite} has no complete receipt")
    if body.get("suite") != suite:
        raise WallError(f"the receipt of suite {suite} is that of another suite")
    sys.stdout.write(json.dumps({"suite": suite, "outside": body["outside"]}) + "\n")
    return 0


def _started(pid: int) -> str:
    """Tell one process from a later one with the same number."""
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    return f"{boot} {Path(f'/proc/{pid}/stat').read_text().rpartition(')')[2].split()[19]}"


def _stop(running: Path, number: signal.Signals) -> None:
    """Signal the run that wrote this file, if it is still that process."""
    with contextlib.suppress(OSError, WallError):
        body = _read(running)
        if body is None:
            return
        handle = os.pidfd_open(body["pid"])
        try:
            if _started(body["pid"]) == body["started"]:
                signal.pidfd_send_signal(handle, number)
        finally:
            os.close(handle)


def take_down(state: State, *, force: bool) -> int:
    """Take the wall away. Receipts of suites that ran to their end stay."""
    if not state.lock_file.exists():
        return 0  # none was ever up here
    state.own()
    if force:
        state.policy.unlink(missing_ok=True)
    begun = time.monotonic()
    while True:
        try:
            state.lock(state.lock_file, fcntl.LOCK_EX)
            break
        except BlockingIOError as why:
            waited = time.monotonic() - begun
            if not force:
                raise WallError("a suite is running behind the wall") from why
            if waited > STOP_S:
                raise WallError("a run behind the wall does not end") from why
            for running in state.runs.glob("*.json"):
                _stop(running, signal.SIGKILL if waited > STOP_S / 2 else signal.SIGTERM)
            time.sleep(0.05)
    state.policy.unlink(missing_ok=True)
    for left in state.runs.glob("*.json"):
        left.unlink()  # of a run that was cut off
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
    down = actions.add_parser("down", allow_abbrev=False, help="take the wall down")
    down.add_argument("--force", action="store_true", help="end the suites that are running")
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
    state = State(options.state)
    _heed_signals()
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
        "run": lambda: run_suite(state, options.suite, command),
        "report": lambda: show(state, options.suite),
        "down": lambda: take_down(state, force=options.force),
    }
    try:
        return actions[options.action]()
    except Exception as why:  # noqa: BLE001 - exit 1 would read as a suite that was judged
        sys.stderr.write(f"outside wall: {why or type(why).__name__}\n")
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
