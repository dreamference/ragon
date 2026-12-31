"""The Avahi service file that advertises the node (specs/DREAMFERENCE_RAGON_NODE.md §5.1, §5.2).

A static file under `/etc/avahi/services/` needs no running publisher, so the node is advertised
after a reboot with nobody logged in. Creating it needs root once (`NodeAdvertiser.enable`); it
is then owned by the node's user, and `server start`, `server stop` and an update rewrite it in
place. Every method that writes is a no-op when the file does not exist, so a node that was never
enabled is never advertised by a side effect.
"""

import ipaddress
import json
import re
import subprocess
import sys
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from html import escape, unescape
from pathlib import Path
from typing import Final, cast

from dreamference.config.file_lock import FileLock
from dreamference.node.node_settings import DISPLAY_NAME_RECORD, LINUX, NodeSettings

SERVICE_TYPE: Final[str] = "_ragon-node._tcp"
# The forge's own record beside the node's (specs/DREAMFERENCE_RAGON_FORGEJO.md §2.1).
FORGE_SERVICE_TYPE: Final[str] = "_ragon-forge._tcp"
FORGE_ROLES: Final[tuple] = ("record", "mirror")

# Version of the advertised contract. A client refuses a node whose `proto` is higher than its own.
PROTO: Final[int] = 1

STOPPED: Final[str] = "stopped"
STATES: Final[tuple] = (STOPPED, "loading", "ready")

# "Leave this record as it is", for the two records whose value can also be "absent" (None).
KEEP: Final[object] = object()

# The `auth` record's value on the authentication primary (specs/DREAMFERENCE_AUTH.md §7).
AUTH_PRIMARY: Final[str] = "primary"

# The TXT record keys `update()` checks in the installed file.
NODE_RECORD: Final[str] = "node"
WIRED_RECORD: Final[str] = "wired"
TXT_LIMIT: Final[int] = 255
LINK_UP: Final[str] = "LOWER_UP"
GLOBAL_SCOPE: Final[str] = "global"
MAIN_RECORD: Final[str] = "main"
ADVISOR_RECORD: Final[str] = "advisor"
ROLE_RECORD: Final[str] = "role"
# On a node of a cluster, the id of its primary: a client that knows the node uses that one instead.
PRIMARY_RECORD: Final[str] = "primary"
CLUSTER_RECORD: Final[str] = "cluster"

# The `role` record of a machine that a client does not list (specs/DREAMFERENCE_FRONTDOOR.md R11):
# a node of another machine's cluster, and a box that is not paired yet. A primary sends no `role`,
# so an advert from before the record existed counts as a primary's.
ROLE_NODE: Final[str] = "node"
ROLE_UNPAIRED: Final[str] = "unpaired"


class NodeServiceFile:
    """Renders, reads and rewrites `ragon-node.service`."""

    # Where Avahi looks. A class attribute so tests point it at a scratch folder.
    service_path: Path = Path("/etc/avahi/services/ragon-node.service")
    net_interfaces: Path = Path("/sys/class/net")
    # Held by one change at a time inside this process; the file lock covers other processes.
    _in_process: threading.Lock = threading.Lock()

    @classmethod
    def render(  # noqa: PLR0913 - one per TXT record
        cls,
        port: int,
        node_id: str,
        version: str,
        state: str = "stopped",
        web_port: int | None = None,
        search_port: int | None = None,
        main: bool = False,
        remote: str | None = None,
        forge: tuple[str, int] | None = None,
        auth_primary: bool = False,
        platform: str | None = None,
        display_name: str | None = None,
        advisor: bool = False,
        role: str | None = None,
        cluster: str | None = None,
        primary: str | None = None,
    ) -> str:
        """Renders the service file.

        Args:
            port: The model server's port (the SRV port).
            node_id: The node's stable id.
            version: Ragon's version on the node.
            state: `stopped`, `loading` or `ready`.
            web_port: The web UI's port; None when it is not shared.
            search_port: SearXNG's port; None when it is not shared.
            main: Whether the model assigned to the node is one a coding client can use.
            remote: The node's overlay name once remote access is set up (REMOTE_ACCESS §7); a
                name, never an address. None leaves the record out.
            forge: The forge's role (`record` or `mirror`) and HTTP port, advertised as a second
                service, `_ragon-forge._tcp`; None when the forge is off.
            auth_primary: Whether the node is the authentication primary; adds `auth=primary`
                (specs/DREAMFERENCE_AUTH.md §7).
            platform: The node's GPU platform (`gb10`, `strix-halo-linux`); None leaves it out.
            display_name: Optional name set explicitly for bridge refusal messages.
            advisor: Whether the node's model has role `advisor`; adds `advisor=1` and takes
                `main=1` out, so a client never picks the node as its coder.
            role: `node` or `unpaired` on a machine that clients do not list; None on a primary.
            cluster: The cluster's name, which a primary advertises.
            primary: The id of the primary that a node follows.

        Returns:
            str: The file's exact text. The instance name is the host name (`%h`).
        """
        if state not in STATES:
            raise ValueError(f"not a node state: {state!r}")
        records = [f"proto={PROTO}", f"node={node_id}", f"version={version}"]
        if web_port is not None:
            records.append(f"web={web_port}")
        if search_port is not None:
            records.append(f"search={search_port}")
        records.append(f"state={state}")
        if advisor:
            records.append("advisor=1")
        elif main:
            records.append("main=1")
        if remote:
            records.append(f"remote={remote}")
        if auth_primary:
            records.append(f"auth={AUTH_PRIMARY}")
        if platform:
            records.append(f"platform={platform}")
        if display_name:
            records.append(f"{DISPLAY_NAME_RECORD}={display_name}")
        optional = (
            (CLUSTER_RECORD, cluster),
            (ROLE_RECORD, role),
            (PRIMARY_RECORD, primary),
            (WIRED_RECORD, cls._wired_addresses()),
        )
        records += [f"{key}={value}" for key, value in optional if value]
        lines = [
            "<?xml version=\"1.0\" standalone='no'?>",
            '<!DOCTYPE service-group SYSTEM "avahi-service.dtd">',
            "<!-- Written by `ragon-admin node enable`; rewritten by `ragon-admin server start|stop`. -->",
            "<service-group>",
            '  <name replace-wildcards="yes">%h</name>',
            "  <service>",
            f"    <type>{SERVICE_TYPE}</type>",
            f"    <port>{int(port)}</port>",
        ]
        lines += [f"    <txt-record>{escape(record)}</txt-record>" for record in records]
        lines.append("  </service>")
        lines += cls._forge_lines(node_id, forge)
        lines += ["</service-group>", ""]
        return "\n".join(lines)

    @classmethod
    def _wired_addresses(cls) -> str:
        if not cls.net_interfaces.is_dir():
            return ""
        try:
            output = subprocess.run(
                ["ip", "-j", "address", "show", "up"],
                check=True,
                capture_output=True,
                text=True,
                timeout=2,
            )
            interfaces = json.loads(output.stdout)
        except (OSError, ValueError, subprocess.SubprocessError):
            return ""
        addresses: set[str] = set()
        for interface in interfaces:
            device = cls.net_interfaces / interface["ifname"]
            if (
                LINK_UP not in interface["flags"]
                or not device.exists()
                or device.resolve().is_relative_to("/sys/devices/virtual")
                or (device / "wireless").exists()
            ):
                continue
            addresses.update(
                info["local"]
                for info in interface.get("addr_info", ())
                if info["scope"] == GLOBAL_SCOPE
            )
        # One DNS-SD TXT string is limited to 255 bytes, including its key.
        result = ""
        for address in sorted(
            addresses, key=lambda value: (ipaddress.ip_address(value).version, value)
        ):
            entry = f"{result},{address}" if result else address
            if len(f"{WIRED_RECORD}={entry}") > TXT_LIMIT:
                break
            result = entry
        return result

    @classmethod
    def _forge_lines(cls, node_id: str, forge: tuple[str, int] | None) -> list[str]:
        """Renders the optional `_ragon-forge._tcp` service block."""
        if forge is None:
            return []
        role, forge_port = forge
        if role not in FORGE_ROLES:
            raise ValueError(f"not a forge role: {role!r}")
        return [
            "  <service>",
            f"    <type>{FORGE_SERVICE_TYPE}</type>",
            f"    <port>{int(forge_port)}</port>",
            f"    <txt-record>{escape(f'node={node_id}')}</txt-record>",
            f"    <txt-record>{escape(f'role={role}')}</txt-record>",
            "  </service>",
        ]

    @classmethod
    def parse(cls, text: str) -> dict[str, str] | None:
        """Reads a service file back.

        Args:
            text: The file's text.

        Returns:
            Optional[Dict[str, str]]: `port` and every TXT record by key, or None if the text is
            not a `_ragon-node._tcp` service.
        """
        if f"<type>{SERVICE_TYPE}</type>" not in text:
            return None
        text = cls.service_block(text, SERVICE_TYPE) or text
        port = re.search(r"<port>(\d+)</port>", text)
        if not port:
            return None
        records: dict[str, str] = {"port": port.group(1)}
        for record in re.findall(r"<txt-record>(.*?)</txt-record>", text, re.DOTALL):
            key, _, value = unescape(record).partition("=")
            records[key] = value
        return records

    @classmethod
    def service_block(cls, text: str, service_type: str) -> str | None:
        """Find one service's block in a service file.

        Args:
            text: A service file's text.
            service_type: The service whose block is wanted.

        Returns:
            str | None: That `<service>` block, or None when the file has none.
        """
        for block in re.findall(r"<service>.*?</service>", text, re.DOTALL):
            if f"<type>{service_type}</type>" in block:
                return block
        return None

    @classmethod
    def parse_forge(cls, text: str) -> tuple[str, int] | None:
        """Read the advertised forge's role and port back.

        Args:
            text: A service file's text.

        Returns:
            tuple[str, int] | None: The advertised forge's role and port, or None.
        """
        block = cls.service_block(text, FORGE_SERVICE_TYPE)
        role = re.search(r"<txt-record>role=(\w+)</txt-record>", block or "")
        port = re.search(r"<port>(\d+)</port>", block or "")
        if not role or not port or role.group(1) not in FORGE_ROLES:
            return None
        return role.group(1), int(port.group(1))

    @classmethod
    def place(
        cls, previous: dict[str, str] | None, state: str, auth_primary: bool
    ) -> tuple[str | None, str | None, str | None]:
        """Tells what the machine is in its cluster: the `role`, `cluster` and `primary` records.

        The settings decide: a machine that follows a primary or accepts only one is a node, the
        accounts primary is a primary, and one that waits for a primary is unpaired. Any other
        machine serves a model alone, which is a primary with no nodes. It is an unpaired box until
        its model server first starts, and again after it leaves a cluster.

        Args:
            previous: The advertised records, or None when the machine was not advertised.
            state: The state that will be advertised.
            auth_primary: Whether the machine is the accounts primary.

        Returns:
            tuple[str | None, str | None, str | None]: The three records' values, in that order.
        """
        from dreamference.node.cluster_name import ClusterName
        from dreamference.node.node_primary_only import NodePrimaryOnly

        pinned = NodeSettings.pinned_primary() or NodePrimaryOnly.primary()
        if pinned is not None:
            return ROLE_NODE, None, pinned or None
        if NodeSettings.unpaired():
            return ROLE_UNPAIRED, None, None
        waits = previous is None or previous.get(ROLE_RECORD) in (ROLE_NODE, ROLE_UNPAIRED)
        if not auth_primary and state == STOPPED and waits:
            return ROLE_UNPAIRED, None, None
        return None, ClusterName.label(), None

    @classmethod
    def read(cls, *, strict: bool = False) -> dict[str, str] | None:
        """Reads the installed records, or returns None when there is no advertisement.

        With strict=True, only a missing file is treated as absent. An inaccessible or invalid
        installed record raises OSError or ValueError.
        """
        try:
            text = cls.service_path.read_text(encoding="utf-8")
        except FileNotFoundError:
            return None
        except OSError:
            if strict:
                raise
            return None
        current = cls.parse(text)
        if strict and (current is None or NODE_RECORD not in current):
            raise ValueError("Invalid installed node service record")
        return current

    @classmethod
    def write(cls, text: str) -> bool:
        """Rewrites the installed file in place.

        In place, not write-and-rename: the folder belongs to root and only the file is the user's.

        Args:
            text: The new content.

        Returns:
            bool: False when the file does not exist or this user cannot write it (`node enable`
            must then be run again).
        """
        if not cls.service_path.is_file():
            return False
        try:
            cls.service_path.write_text(text, encoding="utf-8")
        except OSError:
            return False
        return True

    @classmethod
    @contextmanager
    def locked(cls) -> Iterator[None]:
        """Holds an exclusive lock on the installed file, so two changes cannot cross.

        The lock is on the file itself: the folder belongs to root, so no lock file can be made
        beside it. Without the file, or without the right to open it, nothing is locked and the
        write that follows reports the failure as before.
        """
        with cls._in_process:
            if sys.platform != LINUX:
                # Off Linux (Windows) a byte lock is mandatory: it would stop `read` and `write`, which open
                # their own handles. A node runs only on Linux, so the one process is enough.
                yield
                return
            try:
                handle = cls.service_path.open("rb")
            except OSError:
                yield
                return
            with handle:
                FileLock.lock(handle)
                try:
                    yield
                finally:
                    FileLock.unlock(handle)

    @classmethod
    def update(  # noqa: PLR0913
        cls,
        state: str | None = None,
        port: int | None = None,
        main: bool | None = None,
        version: str | None = None,
        web_port: object = KEEP,
        search_port: object = KEEP,
        remote: object = KEEP,
        forge: object = KEEP,
        auth_primary: bool | None = None,
        platform: object = KEEP,
        advisor: bool | None = None,
        expected_port: int | None = None,
        node_id: str | None = None,
    ) -> bool | None:
        """Changes records of the installed file and leaves the others as they are.

        `role`, `cluster` and `primary` are written anew from the settings each time (`place`).

        Args:
            state: The new `state`, if it changes.
            port: The model server's port, if it changes.
            main: Whether the node now serves a model a coding client can use, if known.
            version: Ragon's version, if it changes.
            web_port: The web UI's port, or None to stop advertising it; `KEEP` leaves it.
            search_port: SearXNG's port, or None to stop advertising it; `KEEP` leaves it.
            remote: The node's overlay name, or None to stop advertising it; `KEEP` leaves it.
            forge: The forge's (role, port), or None to stop advertising it; `KEEP` leaves it.
            auth_primary: Whether `auth=primary` is advertised; None leaves it as it is.
            platform: The node's GPU platform, or None to stop advertising it; `KEEP` leaves it.
            advisor: Whether `advisor=1` is advertised; None leaves it as it is.
            expected_port: Only update an advertisement for this port, if given.
            node_id: The node's id after a restore replaced it; None leaves the advertised one.

        Returns:
            Optional[bool]: None when the node is not advertised (nothing to do), True when the
            file was rewritten or already said so, False when it could not be written.
        """
        with cls.locked():
            current = cls.read(strict=True) if node_id is not None else cls.read()
            if current is None or NODE_RECORD not in current:
                return None
            if expected_port is not None and current.get("port") != str(expected_port):
                return None
            if forge is KEEP:
                try:
                    forge = cls.parse_forge(cls.service_path.read_text(encoding="utf-8"))
                except OSError:
                    forge = None
            advertised_forge = forge if isinstance(forge, tuple) else None
            new_state = state or current.get("state", "stopped")
            leads = current.get("auth") == AUTH_PRIMARY if auth_primary is None else auth_primary
            role, cluster, primary = cls.place(current, new_state, leads)
            text = cls.render(
                port=int(port if port is not None else current["port"]),
                node_id=current["node"] if node_id is None else node_id,
                version=version or current.get("version", ""),
                state=new_state,
                web_port=(int(current["web"]) if current.get("web", "").isdigit() else None)
                if web_port is KEEP
                else (None if web_port is None else int(cast("int", web_port))),
                search_port=(
                    int(current["search"]) if current.get("search", "").isdigit() else None
                )
                if search_port is KEEP
                else (None if search_port is None else int(cast("int", search_port))),
                main=(MAIN_RECORD in current) if main is None else main,
                remote=(current.get("remote") or None)
                if remote is KEEP
                else (str(remote) if remote else None),
                forge=advertised_forge,
                auth_primary=leads,
                platform=(current.get("platform") or None)
                if platform is KEEP
                else (str(platform) if platform else None),
                display_name=current.get(DISPLAY_NAME_RECORD),
                advisor=(ADVISOR_RECORD in current) if advisor is None else advisor,
                role=role,
                cluster=cluster,
                primary=primary,
            )
            try:
                if cls.service_path.read_text(encoding="utf-8") == text:
                    return True
            except OSError:
                pass
            return cls.write(text)
