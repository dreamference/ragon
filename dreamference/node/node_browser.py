"""What a browse of the local network returns, from the node's side.

(specs/DREAMFERENCE_RAGON_NODE.md §5): `ragon-admin node status` shows it so the owner sees what
clients see. Clients themselves browse with the launcher's own code, not with this.

Each machine is kept once, preferring advertised wired addresses. Within a tier, choose IPv4
first, then an IPv6
address with no scope, then a link-local IPv6 address, which is given its interface (`fe80::1%eth0`)
because without one neither ssh nor a socket can use it (once `node add` passed a bare
`fe80::…` to ssh, which answered "Invalid argument"). The launcher ranks the same way
(`ragon-rs/src/node.rs`, `usable_addresses`), and drops link-local addresses altogether, because a
URL there cannot carry the scope.
"""

import ipaddress
import re
import shutil
import subprocess
from pathlib import Path
from typing import Final

from dreamference.node.node_service_file import SERVICE_TYPE, WIRED_RECORD

# What NVIDIA's first-boot wizard publishes on every finished unit (FLEET §3, §9.1).
SSH_SERVICE_TYPE: Final[str] = "_ssh._tcp"

# What avahi-browse itself says about a service; a TXT record with one of these keys is ignored.
BASE_FIELDS: Final[frozenset[str]] = frozenset({"interface", "name", "host", "address", "port"})

# Host names a GB10 is shipped with: DGX Spark, ASUS Ascent GX10, HP ZGX.
GB10_NAMES: Final[re.Pattern] = re.compile(r"^(spark|gx10|zgx)-", re.IGNORECASE)

# How many `;`-separated fields a parseable `avahi-browse -rtp` line carries.
BROWSE_LINE_FIELDS: Final[int] = 10

# How long one browse may take, in seconds.
BROWSE_S: Final[int] = 6

# The marker avahi-browse puts in the first field of a resolved line.
BROWSE_RESOLVED_MARK: Final[str] = "="

# The loopback interface: not a real network, no client sits behind it.
LOOPBACK_INTERFACE: Final[str] = "lo"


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
        grouped: dict[str, list[dict[str, str]]] = {}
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
            identity = entry.get("node", entry["name"]) if merge else str(len(grouped))
            grouped.setdefault(identity, []).append(entry)
        if not merge:
            return [entries[0] for entries in grouped.values()]
        return [cls._preferred(entries) for entries in grouped.values()]

    @classmethod
    def _preferred(cls, entries: list[dict[str, str]]) -> dict[str, str]:
        wired = {
            cls._address_key(address)
            for entry in entries
            for address in entry.get(WIRED_RECORD, "").split(",")
            if address
        }

        def preference(entry: dict[str, str]) -> tuple[bool, int, bool]:
            interface = entry["interface"]
            legacy_wired = (
                interface.startswith(("eth", "en"))
                and not (Path("/sys/class/net") / interface / "wireless").exists()
            )
            address = entry["address"]
            return cls._address_key(address) not in wired, cls.rank(address), not legacy_wired

        preferred = min(entries, key=preference)
        if wired:
            preferred[WIRED_RECORD] = ",".join(sorted(wired))
        return preferred

    @staticmethod
    def _address_key(address: str) -> str:
        try:
            return str(ipaddress.ip_address(address.strip().split("%", 1)[0]))
        except ValueError:
            return address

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
        cls, timeout: float = BROWSE_S, merge: bool = True, *, local_only: bool = False
    ) -> list[dict[str, str]]:
        """Browses the network once.

        Args:
            timeout: Seconds to allow the tool.
            merge: See `parse`.
            local_only: Limit discovery to the multicast DNS domain.

        Returns:
            List[Dict[str, str]]: See `parse`; empty when `avahi-browse` is missing or times out.
        """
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
