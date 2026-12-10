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
from collections.abc import Callable
from typing import Final

Run = Callable[[list[str], str], tuple[int, str]]  # (argv, stdin) -> (exit code, output)

NAME_RE: Final[re.Pattern[str]] = re.compile(r"^ragon-task-[A-Za-z0-9_-]{1,64}\Z")
SLOTS: Final[int] = 1024
BASE: Final[str] = "10.200"  # slot n gets 10.200.(n // 64).(n % 64 * 4)/30
COMMAND_TIMEOUT_S: Final[float] = 30.0
TABLE: Final[str] = "ragon_task"
INSIDE_POLICY: Final[str] = "policy drop"
ACCEPT_POLICY: Final[str] = "policy accept"
INPUT_HOOK: Final[str] = "hook input"
FORWARD_ON: Final[str] = "1"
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
            or address in ipaddress.ip_network(f"{BASE}.0.0/16")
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
        """The host's rules for this task's veth: the primary, then drop, on forward and input too.

        The input chain keeps a task off the node's own listeners (gate, ssh, model server) when the
        namespace's own output drop is bypassed; masquerade is for the primary only. The table is
        IPv4 only: IPv6 from the veth is not filtered on the host (the veth has no IPv6 address
        and the namespace's own `inet` output drop is the barrier); a later row loads it on a real
        node and may add an `ip6` table.
        """
        host_dev, _ = self.devices(slot)
        network = self.addresses(slot)[0]
        return (
            f"table ip {TABLE}_{slot} {{\n"
            f"  chain input {{ type filter {INPUT_HOOK} priority -10; policy accept;\n"
            f'    iifname "{host_dev}" ip daddr {self.primary} tcp dport {self.port} accept\n'
            f'    iifname "{host_dev}" drop\n'
            "  }\n"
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
            (["ip", "netns", "add", name], ""),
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

    def verify_commands(self, name: str, slot: int) -> list[tuple[list[str], str]]:
        """The read-backs: the rules are really in place (checked by `verified`)."""
        return [
            (["ip", "netns", "exec", name, "nft", "list", "ruleset"], ""),
            (["nft", "list", "table", "ip", f"{TABLE}_{slot}"], ""),
            (["cat", FORWARD_FILE], ""),
        ]

    def teardown_commands(self, name: str, slot: int) -> list[tuple[list[str], str]]:
        """The commands that remove it (each is tried, whatever the others did)."""
        return [
            (["nft", "delete", "table", "ip", f"{TABLE}_{slot}"], ""),
            (["ip", "netns", "delete", name], ""),
            (["ip", "link", "delete", self.devices(slot)[0]], ""),
        ]

    # -- the seams `Isolation` takes -------------------------------------------------------------

    def make(self, name: str) -> bool:
        """Make the namespace and prove its rules; False (and nothing left behind) on any failure."""
        if not isinstance(name, str) or not NAME_RE.fullmatch(name) or name in self.slots:
            return False
        free = next((n for n in range(SLOTS) if n not in self.slots.values()), None)
        if free is None:
            return False
        self.slots[name] = free
        try:
            ok = all(
                self.run(argv, stdin)[0] == 0 for argv, stdin in self.setup_commands(name, free)
            )
            ok = ok and self.verified(name, free)
        except (OSError, ValueError):
            ok = False
        if not ok:
            self.drop(name)
        return ok

    def verified(self, name: str, slot: int) -> bool:
        """True when both read-backs show the default drop and the single allowed destination."""
        (inside_argv, _), (host_argv, _), (forward_argv, _) = self.verify_commands(name, slot)
        code_in, inside = self.run(inside_argv, "")
        code_host, host = self.run(host_argv, "")
        code_fwd, forward = self.run(forward_argv, "")
        allowed = f"ip daddr {self.primary} tcp dport {self.port} accept"
        return (
            code_in == 0
            and code_host == 0
            and code_fwd == 0
            and forward.strip() == FORWARD_ON
            and inside.count(INSIDE_POLICY) >= 3  # noqa: PLR2004 (input, forward, output)
            and ACCEPT_POLICY not in inside
            and allowed in inside
            and allowed in host
            and self.input_chain_drops(host, slot)  # the veth cannot reach the node's listeners
        )

    def input_chain_drops(self, host: str, slot: int) -> bool:
        """True when the ACTIVE host table's input chain has the hook and EXACTLY the allow, then the drop.

        The whole effective rule sequence of the input chain is compared, so an earlier terminal
        verdict (an accept, a jump, a stray rule) that could make the drop unreachable fails it.
        An allow or drop in the forward chain says nothing about what the veth can reach.
        """
        start = host.find("chain input")
        if start < 0:
            return False
        # The table metadata (everything before the first chain) must name the expected active
        # table: a dormant table lists its hook and rules, but nft does not evaluate them.
        meta = " ".join(host[: host.find("chain ")].replace("{", " ").replace("}", " ").split())
        if not meta.startswith(f"table ip {TABLE}_{slot}") or "dormant" in meta.replace(",", " ").split():
            return False
        end = host.find("chain ", start + len("chain input"))
        chain = host[start : end if end >= 0 else len(host)]
        lines = [
            " ".join(line.replace("{", " ").replace("}", " ").split()) for line in chain.splitlines()
        ]
        lines = [line for line in lines if line]
        header = next((i for i, line in enumerate(lines) if "policy" in line), -1)
        if header < 0 or INPUT_HOOK not in " ".join(lines[: header + 1]):
            return False
        host_dev = self.devices(slot)[0]
        expected = [
            f'iifname "{host_dev}" ip daddr {self.primary} tcp dport {self.port} accept',
            f'iifname "{host_dev}" drop',
        ]
        return lines[header + 1 :] == expected

    def drop(self, name: str) -> None:
        """Remove the namespace's rules, namespace and veth; the slot is free again."""
        slot = self.slots.pop(name, None)
        if slot is None:
            return
        for argv, stdin in self.teardown_commands(name, slot):
            try:
                self.run(argv, stdin)
            except (OSError, ValueError):
                continue
