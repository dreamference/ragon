"""A cloud task's network namespace: one way out, to the primary's gate only (RS-1, spec 7.5, T12).

The node makes a namespace per task (`ip netns`), joins it to the host by a veth pair on a private
/30, and applies nftables rules twice: inside the namespace (default drop, loopback, replies, and
the primary's address and port) and on the host (the same one destination for that veth, then
drop). Either layer alone stops everything else; both are checked after they are applied, and a
namespace that does not show the rules is removed again and refused.

Nothing runs here by itself: every command goes through a `Run` seam (argv, stdin) -> (code, output),
so the tests record the commands and the node's service passes the real runner. Fail closed: an
address that is not a single public or private IPv4 literal, a name outside the task pattern, a full
slot table, a failing command or a missing rule is a refusal and a clean-up, never a namespace
without its rules. IPv6 and a hostname for the primary are refused until a later row.
"""

import contextlib
import ipaddress
import os
import re
import select
import subprocess
import tempfile
import threading
import time
from typing import Final

from dreamference.remote.cloud_task_reservation import (
    ACQUISITIONS,
    OUTPUT_LIMIT,
    EgressReservation,
    Run,
)

NAME_RE: Final[re.Pattern[str]] = re.compile(r"^ragon-task-[A-Za-z0-9_-]{1,64}\Z")
SLOTS: Final[int] = 1024
# Slots a make tries in turn when the table of one is taken: by another worker process, or left
# behind by one that died (a stale table refuses only its own slot, never every later task).
SLOT_TRIES: Final[int] = 8
BASE: Final[str] = "10.200"  # slot n gets 10.200.(n // 64).(n % 64 * 4)/30
COMMAND_TIMEOUT_S: Final[float] = 30.0
TABLE: Final[str] = "ragon_task"
FORWARD_ON: Final[str] = "1"
TABLE_WORDS: Final[int] = 4  # table inet name {
CHAIN_WORDS: Final[int] = 3  # chain name {
TYPE_WORDS: Final[int] = 6  # type filter hook input priority 0
POLICY_WORDS: Final[int] = 2
HOOK_KEYS: Final[tuple[str, str]] = ("hook", "priority")
TYPE_KEY: Final[str] = "type"
POLICY_KEY: Final[str] = "policy"
SEMI: Final[str] = ";"
CLOSE: Final[str] = "}"
PRIORITIES: Final[dict[str, str]] = {"filter": "0", "dstnat": "-100", "srcnat": "100"}
_LOCK: Final[threading.RLock] = threading.RLock()  # one slot table decision at a time per process
FORWARD_FILE: Final[str] = "/proc/sys/net/ipv4/ip_forward"  # the node install turns it on
IPV6_OFF: Final[str] = "1"


def ipv6_file(device: str) -> str:
    """The host's switch that keeps IPv6 (also its link-local address) off one veth."""
    return f"/proc/sys/net/ipv6/conf/{device}/disable_ipv6"


READ_CHUNK: Final[int] = 16384


def _read_output(process: "subprocess.Popen[bytes]") -> tuple[int, str]:
    """Collect at most one bounded kernel reply before the command deadline."""
    assert process.stdout is not None
    deadline = time.monotonic() + COMMAND_TIMEOUT_S
    data = bytearray()
    while len(data) <= OUTPUT_LIMIT:
        remaining = max(0.0, deadline - time.monotonic())
        if not select.select([process.stdout], [], [], remaining)[0] or remaining == 0:
            break
        chunk = os.read(process.stdout.fileno(), min(READ_CHUNK, OUTPUT_LIMIT + 1 - len(data)))
        if not chunk:
            return process.wait(timeout=remaining), data.decode()
        data.extend(chunk)
    return 124, ""


def subprocess_runner(argv: list[str], stdin: str = "") -> tuple[int, str]:
    """Run one bounded command with no shell or unbounded output buffers."""
    try:
        with contextlib.ExitStack() as stack:
            source = stack.enter_context(tempfile.TemporaryFile())
            source.write(stdin.encode())
            source.seek(0)
            process = stack.enter_context(
                subprocess.Popen(
                    argv, stdin=source, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
                )
            )
            stack.callback(process.kill)
            return _read_output(process)
    except FileNotFoundError:
        return 127, ""
    except (subprocess.TimeoutExpired, OSError, ValueError):
        return 124, ""


Chains = dict[str, tuple[str, tuple[str, ...]]]  # chain -> (type, hook, priority, policy; rules)
Ruleset = dict[tuple[str, str], Chains]  # (family, table) -> chains


def _lines(text: str) -> list[str]:
    """Split nftables text so every brace, semicolon and rule is on a line of its own."""
    flat = re.sub(r"([{};])", r"\1\n", text)
    lines = [" ".join(raw.split()) for raw in flat.splitlines()]
    return [line for line in lines if line and line != SEMI]


def _chain(lines: list[str], start: int) -> tuple[tuple[str, tuple[str, ...]], int] | None:
    """One chain body from `start` up to its closing brace: ((type hook priority policy, rules), next)."""
    head: dict[str, str] = {}
    rules: list[str] = []
    for index in range(start, len(lines)):
        line = lines[index]
        words = line.rstrip(SEMI).split()
        if line == CLOSE:
            kind = " ".join(
                f"{k}={head.get(k, '')}" for k in ("type", "hook", "priority", "policy")
            )
            return (kind, tuple(rules)), index + 1
        if line.endswith("{"):
            return None
        if line.startswith("type ") and line.endswith(SEMI):
            if len(words) != TYPE_WORDS or TYPE_KEY in head or (words[2], words[4]) != HOOK_KEYS:
                return None
            head.update(type=words[1], hook=words[3], priority=PRIORITIES.get(words[5], words[5]))
        elif line.startswith("policy ") and line.endswith(SEMI):
            if len(words) != POLICY_WORDS or POLICY_KEY in head:
                return None
            head[POLICY_KEY] = words[1]
        elif line.endswith(SEMI):
            return None
        else:
            rules.append(line)
    return None


def parse_ruleset(text: str) -> Ruleset | None:
    """Parse nftables text (the rules we write, or `nft list` output) into tables, chains, rules.

    Whitespace, line breaks and the named priorities are normalised; the order of the rules in a
    chain is kept. Anything that does not fit the shape (a stray line, an unbalanced brace, a
    repeated table or chain, text after the last table) is None: an unreadable ruleset is never
    accepted.
    """
    if len(text) > OUTPUT_LIMIT:
        return None
    lines = _lines(text)
    tables: Ruleset = {}
    index = 0
    while index < len(lines):
        done = _table(lines, index)
        if done is None or done[0] in tables:
            return None
        key, chains, index = done
        tables[key] = chains
    return tables or None


def _table(lines: list[str], start: int) -> tuple[tuple[str, str], Chains, int] | None:
    """One table from its opening line to its closing brace: (family and name, chains, next)."""
    words = lines[start].split()
    if len(words) != TABLE_WORDS or [words[0], words[3]] != ["table", "{"]:
        return None
    chains: Chains = {}
    index = start + 1
    while index < len(lines) and lines[index] != CLOSE:
        head = lines[index].split()
        done = _chain(lines, index + 1)
        if len(head) != CHAIN_WORDS or [head[0], head[2]] != ["chain", "{"] or done is None:
            return None
        if head[1] in chains:
            return None
        chains[head[1]], index = done
    if index >= len(lines):
        return None
    return (words[1], words[2]), chains, index + 1


class TaskEgress:
    """Makes and removes the namespaces; its two methods are `Isolation`'s seams."""

    def __init__(
        self, primary: str, port: int, run: Run = subprocess_runner, tries: int = SLOT_TRIES
    ) -> None:
        """Set up.

        Args:
            primary: The primary's address, one IPv4 literal.
            port: The primary gate's TCP port.
            run: Runs one command; the tests pass a recorder.
            tries: How many free slots a make tries when a slot's table is taken.

        Raises:
            ValueError: For an address or port that cannot be the one destination.
        """
        address = ipaddress.ip_address(primary) if isinstance(primary, str) else None
        if (
            not isinstance(address, ipaddress.IPv4Address)
            or address.is_unspecified
            or address.is_loopback
            or address.is_multicast
            or address.is_link_local
            or address.is_reserved
            or address in ipaddress.ip_network(f"{BASE}.0.0/16")
        ):
            raise ValueError("The primary must be one routable IPv4 address.")
        if not isinstance(port, int) or isinstance(port, bool) or not 0 < port < 65536:  # noqa: PLR2004
            raise ValueError("Bad primary port.")
        self.primary = str(address)
        self.port = port
        self.run = run
        self.tries = max(1, tries)
        self.slots: dict[str, int] = {}
        self._cleanup: dict[str, EgressReservation] = {}

    # -- the pure parts ----------------------------------------------------------------------

    @classmethod
    def addresses(cls, slot: int) -> tuple[str, str, str]:
        """The /30 of a slot: its network, the host side address, the task side address."""
        third, fourth = divmod(slot, 64)
        head = f"{BASE}.{third}.{fourth * 4}"
        return head + "/30", f"{BASE}.{third}.{fourth * 4 + 1}", f"{BASE}.{third}.{fourth * 4 + 2}"

    @classmethod
    def devices(cls, slot: int) -> tuple[str, str]:
        """The veth names (host side, task side); at most 15 characters each."""
        return f"rth{slot}", f"rtc{slot}"

    def inside_rules(self) -> str:
        """The nftables rules inside the namespace: loopback, replies, the primary, nothing else."""
        return "\n".join(self._inside_policy()) + "\n"

    def _inside_policy(self) -> tuple[str, ...]:
        return (
            f"table inet {TABLE} {{",
            "  chain input {",
            "    type filter hook input priority 0; policy drop;",
            '    iif "lo" accept',
            "    ct state established,related accept",
            "  }",
            "  chain forward {",
            "    type filter hook forward priority 0; policy drop;",
            "  }",
            "  chain output {",
            "    type filter hook output priority 0; policy drop;",
            '    oif "lo" accept',
            "    ct state established,related accept",
            f"    ip daddr {self.primary} tcp dport {self.port} accept",
            "  }",
            "}",
        )

    def host_rules(self, slot: int) -> str:
        """The host's rules for this task's veth: the primary, then drop, on forward and input too.

        The input chain keeps a task off the node's own listeners (gate, ssh, model server) when the
        namespace's own output drop is bypassed; masquerade is for the primary only. The table is
        IPv4 only because the host side of the veth has IPv6 switched off (`ipv6_file`, set before
        the link comes up and read back), so no IPv6 packet from the task reaches the host's stack;
        the namespace's own `inet` output drop stops IPv6 as well.
        """
        return "\n".join(self._host_policy(slot)) + "\n"

    def _host_policy(self, slot: int) -> tuple[str, ...]:
        host_dev, _ = self.devices(slot)
        network = self.addresses(slot)[0]
        allow = f'    iifname "{host_dev}" ip daddr {self.primary} tcp dport {self.port} accept'
        drop = f'    iifname "{host_dev}" drop'
        return (
            f"table ip {TABLE}_{slot} {{",
            "  chain input {",
            "    type filter hook input priority -10; policy accept;",
            allow,
            drop,
            "  }",
            "  chain forward {",
            "    type filter hook forward priority -10; policy accept;",
            allow,
            drop,
            f'    oifname "{host_dev}" ct state established,related accept',
            f'    oifname "{host_dev}" drop',
            "  }",
            "  chain postrouting {",
            "    type nat hook postrouting priority 100; policy accept;",
            f"    ip saddr {network} ip daddr {self.primary} masquerade",
            "  }",
            "}",
        )

    def setup_commands(self, name: str, slot: int) -> list[tuple[list[str], str]]:
        """The commands that make the namespace, in order, with their stdin."""
        host_dev, task_dev = self.devices(slot)
        _, host_ip, task_ip = self.addresses(slot)
        inside = ["ip", "netns", "exec", name]
        return [
            (["nft", "create", "table", "ip", f"{TABLE}_{slot}"], ""),  # fails if it exists
            (["ip", "netns", "add", name], ""),  # fails if it exists
            (["ip", "link", "add", host_dev, "type", "veth", "peer", "name", task_dev], ""),
            (["ip", "link", "set", task_dev, "netns", name], ""),
            (["ip", "addr", "add", f"{host_ip}/30", "dev", host_dev], ""),
            (["sysctl", "-q", "-w", f"net.ipv6.conf.{host_dev}.disable_ipv6=1"], ""),
            (["ip", "link", "set", host_dev, "up"], ""),
            ([*inside, "ip", "addr", "add", f"{task_ip}/30", "dev", task_dev], ""),
            ([*inside, "ip", "link", "set", task_dev, "up"], ""),
            ([*inside, "ip", "link", "set", "lo", "up"], ""),
            ([*inside, "ip", "route", "add", "default", "via", host_ip], ""),
            ([*inside, "nft", "-f", "-"], self.inside_rules()),
            (["nft", "-f", "-"], self.host_rules(slot)),
        ]

    def verify_commands(self, name: str, slot: int) -> list[tuple[list[str], str]]:
        """The read-backs: the rules are really in place (checked by `verified`)."""
        return [
            (["ip", "netns", "exec", name, "nft", "--numeric-priority", "list", "ruleset"], ""),
            (["nft", "--numeric-priority", "list", "table", "ip", f"{TABLE}_{slot}"], ""),
            (["cat", FORWARD_FILE], ""),
            (["cat", ipv6_file(self.devices(slot)[0])], ""),
        ]

    def make(self, name: str) -> bool:
        """Reserve a slot and record each successful acquisition before the next step.

        A slot whose table another process holds (or a dead one left behind) is skipped for the
        next free one, at most `tries` slots; any later failure is a refusal and a clean-up.
        """
        if not isinstance(name, str) or not NAME_RE.fullmatch(name):
            return False
        with _LOCK:
            if name in self.slots:
                return False
            free = (n for n in range(SLOTS) if n not in self.slots.values())
            for slot, _ in zip(free, range(self.tries), strict=False):
                made = self._make_in(name, slot)
                if made is not None:
                    return made
            return False

    def _make_in(self, name: str, slot: int) -> bool | None:
        """Make the namespace in `slot`: True, False, or None when the slot's table was taken."""
        self.slots[name] = slot
        cleanup = self._cleanup[name] = EgressReservation(
            name, self.devices(slot)[0], f"{TABLE}_{slot}"
        )
        if self._create(name, slot, cleanup):
            return True
        if not cleanup.owned:  # the table claim itself failed: nothing of ours to remove
            del self.slots[name]
            del self._cleanup[name]
            return None
        self.drop(name)
        return False

    def _create(self, name: str, slot: int, cleanup: EgressReservation) -> bool:
        try:
            for index, (argv, stdin) in enumerate(self.setup_commands(name, slot)):
                if self.run(argv, stdin)[0] != 0:
                    return False
                if index < len(ACQUISITIONS):
                    cleanup.owned.append(ACQUISITIONS[index])
            return self.verified(name, slot)
        except (OSError, ValueError):
            return False

    def verified(self, name: str, slot: int) -> bool:
        """True when both installed rulesets are exactly the expected ones and forwarding is on.

        Both read-backs are parsed into tables, chains, policies and ordered rules and compared
        whole, so a missing rule, an extra rule, another order, another policy or another table
        fails; text that does not parse fails.
        """
        (inside_argv, _), (host_argv, _), (forward_argv, _), (ipv6_argv, _) = self.verify_commands(
            name, slot
        )
        code_in, inside = self.run(inside_argv, "")
        code_host, host = self.run(host_argv, "")
        code_fwd, forward = self.run(forward_argv, "")
        code_v6, ipv6 = self.run(ipv6_argv, "")
        if (
            code_in != 0
            or code_host != 0
            or code_fwd != 0
            or code_v6 != 0
            or len(forward) > OUTPUT_LIMIT
            or forward.strip() != FORWARD_ON
            or ipv6.strip() != IPV6_OFF
        ):
            return False
        # The policy itself, not the text sent: a read-back is checked against what should be there.
        want_in = parse_ruleset("\n".join(self._inside_policy()) + "\n")
        want_host = parse_ruleset("\n".join(self._host_policy(slot)) + "\n")
        got_in = parse_ruleset(inside)
        got_host = parse_ruleset(host)
        return (
            want_in is not None
            and want_host is not None
            and got_in == want_in
            and got_host == want_host
        )

    def drop(self, name: str) -> None:
        """Remove the veth, the namespace and last the table; the slot is free only when all are gone.

        The slot stays reserved (here and, by its table, for every other worker) until the veth and
        the namespace are confirmed gone; a removal that fails keeps ownership so a later `drop`
        retries and no worker cleans up by name what a new owner of the slot has made.
        """
        with _LOCK:
            cleanup = self._cleanup.get(name)
            if cleanup is not None and cleanup.release(self.run):
                del self.slots[name]
                del self._cleanup[name]
