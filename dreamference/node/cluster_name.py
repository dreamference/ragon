"""The name of a cluster on its network (specs/DREAMFERENCE_FRONTDOOR.md R9, R10, R11).

Clients follow the primary by this name and its certificate, never by an address. The name is
kept with the node's other settings (`node-advertise.json`, key `cluster_name`) and is `ragon`
until an admin chooses another, so the door answers at `ragon.local`.
"""

import re
import socket
from typing import Final

from dreamference.node.avahi_bus import AvahiBus
from dreamference.node.node_settings import NodeSettings

SETTING: Final[str] = "cluster_name"
PRIMARYS_SETTING: Final[str] = "primary_cluster"  # on a node: its primary's cluster
DEFAULT_NAME: Final[str] = "ragon"
DOMAIN: Final[str] = ".local"
LABEL: Final[re.Pattern[str]] = re.compile(r"[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?")


class ClusterName:
    """Reads, sets and checks the cluster's name."""

    @classmethod
    def label(cls) -> str:
        """Returns the cluster's name, for example `ragon`; an unusable setting counts as none."""
        value = NodeSettings.read_value(SETTING)
        return value if isinstance(value, str) and LABEL.fullmatch(value) else DEFAULT_NAME

    @classmethod
    def host(cls) -> str:
        """Returns the name clients connect to, for example `ragon.local`."""
        return cls.label() + DOMAIN

    @classmethod
    def set(cls, label: str) -> None:
        """Sets the name. `ragon web` takes it over at once, a running door within a minute.

        Raises:
            ValueError: When it cannot be a host name's first part.
        """
        wanted = label.strip().lower()
        if not LABEL.fullmatch(wanted):
            raise ValueError(
                f"not a usable name: {label!r} (letters, digits and hyphens, at most 63)"
            )
        NodeSettings.write_value(SETTING, wanted)

    @classmethod
    def remember(cls, label: object) -> None:
        """Keeps the name of the cluster this node joined, which outlives its primary (R6).

        Args:
            label: What the primary advertised; an unusable name forgets an earlier one.
        """
        usable = isinstance(label, str) and LABEL.fullmatch(label)
        NodeSettings.write_value(PRIMARYS_SETTING, label if usable else None)

    @classmethod
    def remembered(cls) -> str | None:
        """Returns the name of the cluster this node joined; None when it was not known then."""
        value = NodeSettings.read_value(PRIMARYS_SETTING)
        return value if isinstance(value, str) and LABEL.fullmatch(value) else None

    @classmethod
    def names(cls) -> list[str]:
        """Returns the names the door's certificate covers: the cluster's, then this machine's."""
        host = socket.gethostname().strip().lower().rstrip(".")
        found = [cls.host()]
        short = host.split(".", 1)[0]
        if LABEL.fullmatch(short):
            found.append(short + DOMAIN)
            if all(LABEL.fullmatch(part) for part in host.split(".")):
                found.append(host)
        return list(dict.fromkeys(found))

    @classmethod
    def holder(cls, label: str) -> str | None:
        """Tells which address on the network answers to a name, before this machine takes it (OP20).

        Args:
            label: The name to try, for example `ragon`.

        Returns:
            str | None: The other machine's address; None when the name is free or is this
            machine's own.

        Raises:
            OSError: When Avahi cannot be asked, so nothing is known.
        """
        address = cls.address(label)
        return None if address in AvahiBus.own_addresses() else address

    @staticmethod
    def address(label: str) -> str | None:
        """Returns the address the network gives for a name now, this machine's own included.

        Raises:
            OSError: When Avahi cannot be asked, so nothing is known.
        """
        with AvahiBus() as bus:
            return bus.resolve(label.strip().lower() + DOMAIN)


__all__ = ["DEFAULT_NAME", "DOMAIN", "LABEL", "SETTING", "ClusterName"]
