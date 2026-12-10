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

import ipaddress
import re
import subprocess
import threading
from collections.abc import Callable
from typing import Final

Run = Callable[[list[str], str], tuple[int, str]]  # (argv, stdin) -> (exit code, output)

NAME_RE: Final[re.Pattern[str]] = re.compile(r"^ragon-task-[A-Za-z0-9_-]{1,64}$")
SLOTS: Final[int] = 1024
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


def subprocess_runner(argv: list[str], stdin: str = "") -> tuple[int, str]:
    """The real runner: no shell, a timeout, output captured; a missing program is exit 127."""
    try:
        done = subprocess.run(
            argv,
            input=stdin,
            capture_output=True,
            text=True,
            timeout=COMMAND_TIMEOUT_S,
            check=False,
        )
    except FileNotFoundError:
        return 127, ""
    except (subprocess.TimeoutExpired, OSError):
        return 124, ""
    return done.returncode, done.stdout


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

    def __init__(self, primary: str, port: int, run: Run = subprocess_runner) -> None:
        """Set up.

        Args:
            primary: The primary's address, one IPv4 literal.
            port: The primary gate's TCP port.
            run: Runs one command; the tests pass a recorder.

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
        ):
            raise ValueError("The primary must be one routable IPv4 address.")
        if not isinstance(port, int) or isinstance(port, bool) or not 0 < port < 65536:  # noqa: PLR2004
            raise ValueError("Bad primary port.")
        self.primary = str(address)
        self.port = port
        self.run = run
        self.slots: dict[str, int] = {}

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
        return (
            f"table inet {TABLE} {{\n"
            "  chain input { type filter hook input priority 0; policy drop;\n"
            '    iif "lo" accept\n    ct state established,related accept\n  }\n'
            "  chain forward { type filter hook forward priority 0; policy drop; }\n"
            "  chain output { type filter hook output priority 0; policy drop;\n"
            '    oif "lo" accept\n    ct state established,related accept\n'
            f"    ip daddr {self.primary} tcp dport {self.port} accept\n  }}\n"
            "}\n"
        )

    def host_rules(self, slot: int) -> str:
        """The host's rules for this task's veth: the primary, then drop; masquerade for it only."""
        host_dev, _ = self.devices(slot)
        network = self.addresses(slot)[0]
        return (
            f"table ip {TABLE}_{slot} {{\n"
            "  chain forward { type filter hook forward priority -10; policy accept;\n"
            f'    iifname "{host_dev}" ip daddr {self.primary} tcp dport {self.port} accept\n'
            f'    iifname "{host_dev}" drop\n'
            f'    oifname "{host_dev}" ct state established,related accept\n'
            f'    oifname "{host_dev}" drop\n'
            "  }\n"
            "  chain postrouting { type nat hook postrouting priority 100; policy accept;\n"
            f"    ip saddr {network} ip daddr {self.primary} masquerade\n  }}\n"
            "}\n"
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
            (["ip", "link", "set", host_dev, "up"], ""),
            ([*inside, "ip", "addr", "add", f"{task_ip}/30", "dev", task_dev], ""),
            ([*inside, "ip", "link", "set", task_dev, "up"], ""),
            ([*inside, "ip", "link", "set", "lo", "up"], ""),
            ([*inside, "ip", "route", "add", "default", "via", host_ip], ""),
            ([*inside, "nft", "-f", "-"], self.inside_rules()),
            (["nft", "-f", "-"], self.host_rules(slot)),
        ]

    def undo_commands(self, name: str, slot: int) -> dict[int, tuple[list[str], str]]:
        """What undoes each creating step of `setup_commands`, by its index (only these own anything)."""
        return {
            0: (["nft", "delete", "table", "ip", f"{TABLE}_{slot}"], ""),
            1: (["ip", "netns", "delete", name], ""),
            2: (["ip", "link", "delete", self.devices(slot)[0]], ""),
        }

    def verify_commands(self, name: str, slot: int) -> list[tuple[list[str], str]]:
        """The read-backs: the rules are really in place (checked by `verified`)."""
        return [
            (["ip", "netns", "exec", name, "nft", "list", "ruleset"], ""),
            (["nft", "list", "table", "ip", f"{TABLE}_{slot}"], ""),
            (["cat", FORWARD_FILE], ""),
        ]

    def teardown_commands(self, name: str, slot: int) -> list[tuple[list[str], str]]:
        """The commands that remove it: veth, namespace, and the slot's table LAST.

        The table is the shared reservation of the slot (`nft create table` refuses a second
        worker while it exists), so it goes only after the veth and the namespace are gone.
        """
        return [
            (["ip", "link", "delete", self.devices(slot)[0]], ""),
            (["ip", "netns", "delete", name], ""),
            (["nft", "delete", "table", "ip", f"{TABLE}_{slot}"], ""),
        ]

    def probe_commands(self, name: str, slot: int) -> list[tuple[list[str], str]]:
        """The read-backs that say whether the veth and the namespace still exist."""
        return [
            (["ip", "link", "show", "dev", self.devices(slot)[0]], ""),
            (["ip", "netns", "list"], ""),
        ]

    def _gone(self, name: str, slot: int, index: int) -> bool:
        """True when the veth (index 0) or the namespace (index 1) is confirmed absent."""
        argv, stdin = self.probe_commands(name, slot)[index]
        try:
            code, out = self.run(argv, stdin)
        except (OSError, ValueError):
            return False
        if index == 0:
            return code != 0
        return code == 0 and name not in [line.split(" ")[0] for line in out.splitlines()]

    # -- the seams `Isolation` takes -------------------------------------------------------------

    def make(self, name: str) -> bool:
        """Make the namespace and prove its rules; False on any failure.

        The first three steps each create something and fail when it already exists (another
        task's namespace, veth or table), so a collision is a refusal and only what this call
        made is removed again. A full teardown follows only a failed read-back.
        """
        if not isinstance(name, str) or not NAME_RE.match(name):
            return False
        with _LOCK:
            if name in self.slots:
                return False
            free = next((n for n in range(SLOTS) if n not in self.slots.values()), None)
            if free is None:
                return False
            self.slots[name] = free
            ok, owned = self._create(name, free)
            if not ok:
                del self.slots[name]
                self._undo(name, free, owned)
            return ok

    def _undo(self, name: str, slot: int, owned: list[int]) -> None:
        """Run the undo of each creating step this call completed, last first, whatever fails."""
        undo = self.undo_commands(name, slot)
        for index in reversed(owned):
            try:
                self.run(*undo[index])
            except (OSError, ValueError):
                continue

    def _create(self, name: str, slot: int) -> tuple[bool, list[int]]:
        """Run the setup and the read-back; (success, the indexes of the creating steps that ran)."""
        undo = self.undo_commands(name, slot)
        owned: list[int] = []
        try:
            for index, (argv, stdin) in enumerate(self.setup_commands(name, slot)):
                if self.run(argv, stdin)[0] != 0:
                    return False, owned
                if index in undo:
                    owned.append(index)
            return self.verified(name, slot), owned
        except (OSError, ValueError):
            return False, owned

    def verified(self, name: str, slot: int) -> bool:
        """True when both installed rulesets are exactly the expected ones and forwarding is on.

        Both read-backs are parsed into tables, chains, policies and ordered rules and compared
        whole, so a missing rule, an extra rule, another order, another policy or another table
        fails; text that does not parse fails.
        """
        (inside_argv, _), (host_argv, _), (forward_argv, _) = self.verify_commands(name, slot)
        code_in, inside = self.run(inside_argv, "")
        code_host, host = self.run(host_argv, "")
        code_fwd, forward = self.run(forward_argv, "")
        if code_in != 0 or code_host != 0 or code_fwd != 0 or forward.strip() != FORWARD_ON:
            return False
        want_in = parse_ruleset(self.inside_rules())
        want_host = parse_ruleset(self.host_rules(slot))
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
            slot = self.slots.get(name)
            if slot is None:
                return
            link, netns, table = self.teardown_commands(name, slot)
            for index, (argv, stdin) in enumerate((link, netns)):
                try:
                    code = self.run(argv, stdin)[0]
                except (OSError, ValueError):
                    code = 1
                if code != 0 and not self._gone(name, slot, index):
                    return
            try:
                code = self.run(*table)[0]
            except (OSError, ValueError):
                return
            if code != 0:
                return
            del self.slots[name]
