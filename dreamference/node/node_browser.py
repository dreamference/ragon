"""What a browse of the local network returns, from the node's side.

(specs/DREAMFERENCE_RAGON_NODE.md §5): `ragon-admin node status` shows it so the owner sees what
clients see. Clients themselves browse with the launcher's own code, not with this.

Each machine is kept once, at the address that is easiest to reach: IPv4 first, then an IPv6
address with no scope, then a link-local IPv6 address, which is given its interface (`fe80::1%eth0`)
because without one neither ssh nor a socket can use it (once `node add` passed a bare
`fe80::…` to ssh, which answered "Invalid argument"). The launcher ranks the same way
(`ragon-rs/src/node.rs`, `usable_addresses`), and drops link-local addresses altogether, because a
URL there cannot carry the scope.
"""

import ipaddress
import re
import shutil
import socket
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from typing import Final

from dreamference.node.node_service_file import SERVICE_TYPE

# What NVIDIA's first-boot wizard publishes on every finished unit (FLEET §3, §9.1).
SSH_SERVICE_TYPE: Final[str] = "_ssh._tcp"

# What avahi-browse itself says about a service; a TXT record with one of these keys is ignored.
BASE_FIELDS: Final[frozenset[str]] = frozenset({"interface", "name", "host", "address", "port"})

# Host names a GB10 is shipped with: DGX Spark, ASUS Ascent GX10, HP ZGX.
GB10_NAMES: Final[re.Pattern] = re.compile(r"^(spark|gx10|zgx)-", re.IGNORECASE)

# How many `;`-separated fields a parseable `avahi-browse -rtp` line carries.
BROWSE_LINE_FIELDS: Final[int] = 10

# The marker avahi-browse puts in the first field of a resolved line.
BROWSE_RESOLVED_MARK: Final[str] = "="

# The loopback interface: not a real network, no client sits behind it.
LOOPBACK_INTERFACE: Final[str] = "lo"

# macOS has no Avahi. Its own tools: `dns-sd` never ends by itself, so it is heard for this long.
MACOS: Final[str] = "darwin"
DNS_SD: Final[str] = "/usr/bin/dns-sd"
IFCONFIG: Final[str] = "/sbin/ifconfig"
NETWORKSETUP: Final[str] = "/usr/sbin/networksetup"
MAC_LISTEN_S: Final[float] = 3.0

# How long a second look at a name waits for the answer that comes over the Thunderbolt Bridge.
MAC_BRIDGE_ANSWER_S: Final[float] = 0.5

# One service in the output of `dns-sd -Z`: name, port, `.local` host and TXT record.
MAC_SERVICE: Final[re.Pattern] = re.compile(
    rf"^(\S+)\.{re.escape(SERVICE_TYPE)}\s+SRV\s+\d+ \d+ (\d+) ([^\s;]+\.local)\. .*\n"
    rf'\1\.{re.escape(SERVICE_TYPE)}\s+TXT\s+(".*")\n',
    re.MULTILINE,
)
MAC_NETWORK: Final[re.Pattern] = re.compile(
    r"^(\S+): flags|^\s+inet (\S+) .*?netmask 0x([0-9a-f]{8})", re.MULTILINE
)
MAC_BRIDGE: Final[re.Pattern] = re.compile(
    r"^Hardware Port: Thunderbolt Bridge\nDevice: (\S+)$", re.M
)


class NodeBrowser:
    """Browses `_ragon-node._tcp` through Avahi's own tool."""

    @classmethod
    def parse(
        cls, output: str, service_type: str = SERVICE_TYPE, merge: bool = True
    ) -> list[dict[str, str]]:
        """Reads `avahi-browse -rtp` output.

        Args:
            output: The tool's parseable output.
            service_type: The service to keep (`_ragon-node._tcp` unless told otherwise).
            merge: One entry per node at its best address; False keeps every resolved line, so
                that two advertisers of one name or id stay visible (pinning a primary, §6).

        Returns:
            List[Dict[str, str]]: One entry per node seen on a real network interface, at its best
            address (see the module's docstring): `name`, `host`, `address`, `port`, `interface`
            and the TXT records by key. Docker's bridges and container interfaces are left out:
            Avahi answers on them too, and no client is there.
        """
        best: dict[str, dict[str, str]] = {}
        order: list[str] = []
        for line in output.splitlines():
            fields = line.split(";", 9)
            if (
                len(fields) < BROWSE_LINE_FIELDS
                or fields[0] != BROWSE_RESOLVED_MARK
                or fields[4] != service_type
            ):
                continue
            interface = fields[1]
            if interface == LOOPBACK_INTERFACE or interface.startswith(("docker", "br-", "veth")):
                continue
            entry: dict[str, str] = {}
            for record in fields[9].split('" "'):
                key, _, value = record.strip('"').partition("=")
                if key and key not in BASE_FIELDS:  # a TXT record cannot move the node
                    entry[key] = value
            # What the browse line says about the node wins over what the node says about itself:
            # a node's own record cannot name another machine's address or port.
            entry.update(
                {
                    "interface": interface,
                    "name": fields[3],
                    "host": fields[6],
                    "address": cls.scoped(fields[7], interface),
                    "port": fields[8],
                }
            )
            identity = entry.get("node", entry["name"])
            if not merge:
                identity = f"{len(order)}"
            if identity not in best:
                order.append(identity)
                best[identity] = entry
            elif cls.rank(entry["address"]) < cls.rank(best[identity]["address"]):
                best[identity] = entry
        return [best[identity] for identity in order]

    @classmethod
    def scoped(cls, address: str, interface: str) -> str:
        """Args: address: An address as Avahi printed it. interface: The interface it was seen on.

        Returns:
            str: The address, with `%<interface>` added to a link-local IPv6 one that has no scope.
        """
        try:
            parsed = ipaddress.ip_address(address)
        except ValueError:
            return address
        if (
            isinstance(parsed, ipaddress.IPv6Address)
            and parsed.is_link_local
            and parsed.scope_id is None
            and interface
        ):
            return f"{address}%{interface}"
        return address

    @classmethod
    def rank(cls, address: str) -> int:
        """Args: address: An address, possibly with an IPv6 scope.

        Returns:
            int: 0 for IPv4, 1 for IPv6 that needs no scope, 2 for link-local IPv6, 3 otherwise.
        """
        try:
            parsed = ipaddress.ip_address(address.split("%", 1)[0])
        except ValueError:
            return 3
        if isinstance(parsed, ipaddress.IPv4Address):
            return 0
        return 2 if parsed.is_link_local else 1

    @classmethod
    def title(cls, entry: dict[str, str]) -> str:
        """Args: entry: A machine from `browse`.

        Returns:
            str: Its cluster's name with its own, as clients list it; its own when it has none.
        """
        from dreamference.node.cluster_name import LABEL

        cluster, name = entry.get("cluster", ""), entry.get("name", "?")
        if not LABEL.fullmatch(cluster) or cluster == name.lower():
            return name
        return f"{cluster} ({name})"

    @classmethod
    def unprovisioned(cls, match: str | None = None, timeout: int = 6) -> list[dict[str, str]]:
        """Finds machines `node provision` could set up.

        SSH hosts on the network that are not already advertised as Ragon nodes and whose name
        looks like a GB10's (FLEET §9.1). Nothing is decided from the name alone: provisioning
        checks `/etc/dgx-release` first.

        Args:
            match: A regular expression for names, instead of the GB10 patterns.
            timeout: Seconds for each browse.

        Returns:
            List[Dict[str, str]]: One entry per host (`name`, `host`, `address`, `port`).
        """
        pattern = re.compile(match, re.IGNORECASE) if match else GB10_NAMES
        advertised = cls.browse(timeout=timeout)
        nodes = {entry.get("host", "").lower() for entry in advertised}
        nodes |= {entry.get("name", "").lower() for entry in advertised}
        found: list[dict[str, str]] = []
        seen = set()
        for entry in cls.browse_service(SSH_SERVICE_TYPE, timeout=timeout):
            host = entry["host"].lower()
            short = host.split(".")[0]
            if host in nodes or short in nodes or entry["name"].lower() in nodes:
                continue
            if not (pattern.search(short) or pattern.search(entry["name"])) or short in seen:
                continue
            seen.add(short)
            found.append(entry)
        return found

    @classmethod
    def browse_service(cls, service_type: str, timeout: int = 6) -> list[dict[str, str]]:
        """Args: service_type: The DNS-SD service to browse. timeout: Seconds to allow the tool.

        Returns:
            List[Dict[str, str]]: See `parse`; empty when `avahi-browse` is missing or times out.
        """
        if not shutil.which("avahi-browse"):
            return []
        try:
            result = subprocess.run(
                ["avahi-browse", "-rtp", service_type],
                capture_output=True,
                text=True,
                timeout=timeout,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return []
        return cls.parse(result.stdout, service_type)

    @classmethod
    def browse(
        cls, timeout: int = 6, merge: bool = True, *, local_only: bool = False
    ) -> list[dict[str, str]]:
        """Browses the network once.

        Args:
            timeout: Seconds to allow the tool.
            merge: See `parse`.
            local_only: Limit discovery to the multicast DNS domain.

        Returns:
            List[Dict[str, str]]: See `parse`; empty when `avahi-browse` is missing or times out.
        """
        if sys.platform == MACOS:
            return cls.parse(cls._mac_lines(min(MAC_LISTEN_S, timeout)), merge=merge)
        if not shutil.which("avahi-browse"):
            return []
        command = ["avahi-browse", "-rtp"]
        if local_only:
            command.extend(("-d", "local"))
        try:
            result = subprocess.run(
                [*command, SERVICE_TYPE],
                capture_output=True,
                text=True,
                timeout=timeout,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return []
        return cls.parse(result.stdout, merge=merge)

    @classmethod
    def _mac_lines(cls, listen_s: float) -> str:
        """What macOS sees, written as `avahi-browse -rtp` writes it, so that `parse` decides."""
        text = cls._mac_output([DNS_SD, "-Z", SERVICE_TYPE, "local"], listen_s)
        services = dict.fromkeys(MAC_SERVICE.findall(text))  # it names one more than once
        if not services:
            return ""
        networks, device = [], ""
        for name, address, mask in MAC_NETWORK.findall(cls._mac_output([IFCONFIG], listen_s)):
            device = name or device
            if address:
                bits = int(mask, 16).bit_count()
                networks.append((device, ipaddress.IPv4Interface(f"{address}/{bits}").network))
        found = MAC_BRIDGE.search(
            cls._mac_output([NETWORKSETUP, "-listallhardwareports"], listen_s)
        )
        # A network that the bridge gave itself does not count: macOS routes it to another port.
        bridge = [
            (name, network)
            for name, network in networks
            if found and name == found[1] and not network.is_link_local
        ]
        networks = [*bridge, *networks]
        hosts = sorted({host for _, _, host, _ in services})
        with ThreadPoolExecutor(len(hosts)) as pool:  # a host that is gone takes seconds
            looked_up = pool.map(
                lambda host: cls._mac_addresses(host, networks, len(bridge)), hosts
            )
            addresses = dict(zip(hosts, looked_up, strict=True))
        return "\n".join(
            ";".join(
                (
                    BROWSE_RESOLVED_MARK,
                    interface,
                    "",
                    name.replace(";", r"\059"),
                    SERVICE_TYPE,
                    "local",
                    host,
                    address,
                    port,
                    txt,
                )
            )
            for name, port, host, txt in services
            for interface, address in addresses[host]
        )

    @classmethod
    def _mac_addresses(
        cls, host: str, networks: list[tuple[str, ipaddress.IPv4Network]], bridges: int
    ) -> list[tuple[str, str]]:
        """The interface and address of each way to a host, one over the Thunderbolt Bridge first.

        `networks` are this Mac's own; the first `bridges` of them are the bridge's.
        """
        ways: dict[tuple[int, str, str], None] = {}
        for again in (False, True):
            if again and (not bridges or any(order == 0 for order, _, _ in ways)):
                break
            time.sleep(MAC_BRIDGE_ANSWER_S if again else 0)
            try:
                answers = socket.getaddrinfo(host, None, type=socket.SOCK_STREAM)
            except (OSError, UnicodeError):
                break  # a host that is gone is not asked again
            for family, _, _, _, place in answers:
                address = ipaddress.ip_address(str(place[0]).split("%", 1)[0])
                if address.is_loopback:
                    continue
                if family == socket.AF_INET6:
                    name = socket.if_indextoname(int(place[-1])) if place[-1] else ""
                    order = 1
                else:
                    at = next((i for i, (_, net) in enumerate(networks) if address in net), None)
                    name = "" if at is None else networks[at][0]
                    order = 0 if at is not None and at < bridges else 1
                if not name.startswith(LOOPBACK_INTERFACE):
                    order = 2 if order and address.is_link_local else order
                    ways[order, name, str(address)] = None
        return [(name, address) for _, name, address in sorted(ways, key=lambda way: way[0])]

    @classmethod
    def _mac_output(cls, argv: list[str], timeout: float) -> str:
        """What a tool prints until it ends, or until `run` ends it after `timeout` seconds."""
        try:
            output = subprocess.run(
                argv,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                timeout=timeout,
                check=False,
            ).stdout
        except subprocess.TimeoutExpired as ended:
            output = ended.stdout or b""
        except OSError:
            return ""
        return output.decode(errors="replace")
