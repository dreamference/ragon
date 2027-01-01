"""The first node whose backup is restored here, and whether it still answers.

A restore makes this node the forge's only node, so it is refused while the first node of before
is up: two forges would take pushes. Only that node counts; another fleet's forge on the same
network does not stop a restore.

0.9.12 could move the forge to a paired node, where it does not run any more. `hand_over` names the
commands that hand it to the primary; the checks here hold for them too.
"""

import getpass
import json
import re
import socket
from pathlib import Path
from typing import Final

from dreamference.forge.forge_settings import (
    HTTP_PORT,
    ROLE_MIRROR,
    ROLE_RECORD,
    SERVICE_TYPE,
    ForgeSettings,
)

SSH_PORT: Final[int] = 22
ANSWER_TIMEOUT_S: Final[float] = 3.0
# The state's key that a move or a restore writes on the node that gets the forge.
BECAME_RECORD: Final[str] = "became_record_at"
# The indented lines are one command: after a copy that failed the machine must stay on, and an older
# set of it must not be restored. It goes off because `look` counts one that is on; the wait is for it.
HAND_OVER: Final[str] = (
    "💡 An earlier version had moved the forge to {host}. If it was not handed over yet, hand it over "
    "with its newest backup: run these lines on the primary node, as one command. It stops at the "
    "first step that fails: put that right and run all of it again. Only if the copy was complete and "
    "{host} is off, run the last line alone. {host} can be turned on again after the last one. "
    "If the name {host}.local is not found, write its address instead. "
    "They need your own SSH login on {host}, as the pairing's key runs no such command, and the right "
    "to use sudo there. Do not run `ragon-admin forge on` before the last one: it would start the "
    "primary's old copy.{other_port}\n"
    "   mkdir -p -m 700 {received} && "
    "scp {scp_port}-rp '{account}{host}.local:{dumps}/forge-*' {received}/ &&\n"
    "   ssh {ssh_port}-t {account}{host}.local sudo shutdown -h now && sleep 60 &&\n"
    "   ragon-admin forge promote"
)
# Only the primary's pairing record holds the port.
OTHER_PORT: Final[str] = (
    " If the primary is paired with {host} on another SSH port than 22, take the commands from "
    "`ragon-admin forge status` on the primary: they name the port."
)


class ForgeFirstNode:
    """Names the first node of before a restore and asks the network for it."""

    @classmethod
    def known(cls, folder: Path) -> list[str]:
        """List the ids that may be the first node of before, the likeliest first.

        Args:
            folder: The backup set to restore.

        Returns:
            list[str]: The node the set came from, the one an old copy followed and the primary
            this node is paired with; never this node.
        """
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_primary_only import NodePrimaryOnly

        mine = NodeIdentity.read()
        ids = [
            cls.origin(folder),
            ForgeSettings.state().get("record_node"),
            NodePrimaryOnly.primary(),
        ]
        return list(dict.fromkeys(str(node) for node in ids if node and node != mine))

    @classmethod
    def origin(cls, folder: Path) -> str | None:
        """Read which node a backup set was taken on.

        Args:
            folder: The backup set.

        Returns:
            str | None: The node's id, or None when the manifest does not say.
        """
        try:
            manifest = json.loads((folder / "manifest.json").read_text())
        except (OSError, ValueError):
            return None
        return manifest.get("node") if isinstance(manifest, dict) else None

    @classmethod
    def was_moved_here(cls) -> bool:
        """Tell whether an earlier version moved the primary's forge to this paired node.

        A machine that ran a forge of its own before it was paired is none of it: its data must not
        replace the primary's.

        Returns:
            bool: Whether this node holds the forge that belongs on its primary.
        """
        from dreamference.forge.forge_service import RESTORED_UNDER
        from dreamference.node.node_primary_only import NodePrimaryOnly

        primary, state = NodePrimaryOnly.primary(), ForgeSettings.state()
        return (
            primary is not None
            and state.get("role") == ROLE_RECORD
            and BECAME_RECORD in state
            and RESTORED_UNDER not in state
            and (not primary or state.get("previous_record") in (None, primary))
        )

    @classmethod
    def moved_to(cls) -> dict[str, str]:
        """Tell which paired node an earlier version moved this primary's forge to.

        Returns:
            dict[str, str]: Its `node` id, host `name`, and the `user` and SSH `port` it is paired
            with; empty when this node is no primary or its forge was not moved.
        """
        from dreamference.node.node_pairing import NodePairing
        from dreamference.node.node_primary_only import NodePrimaryOnly

        state = ForgeSettings.state()
        if state.get("role") != ROLE_MIRROR or NodePrimaryOnly.on():
            return {}
        # Only a node of this primary: the one that a former secondary copied from stays on.
        for record in NodePairing.paired():
            if record["node"] == state.get("record_node"):
                name = state.get("record_name") or record.get("name") or record["node"]
                user = str(record.get("user") or "")
                port = str(record.get("ssh_port") or SSH_PORT)
                return {"node": record["node"], "name": str(name), "user": user, "port": port}
        return {}

    @classmethod
    def set_to_restore(cls) -> Path | None:
        """Find the set that `forge promote` restores here.

        On a primary whose forge was moved it is the newest one of the node that had the forge, however
        new another set is: the primary's own ones are from before the move.

        Returns:
            Path | None: The set, or None when this node holds none.
        """
        from dreamference.forge.forge_backup import ForgeBackup

        moved = cls.moved_to()
        return ForgeBackup.latest(moved["node"]) if moved else ForgeBackup.latest()

    @classmethod
    def hand_over(cls) -> str:
        """Name the commands that hand a forge which an earlier version moved to the primary.

        Returns:
            str: The lines, or "" when no forge was moved. The commands are the same on both nodes,
            but for an SSH port other than 22: that one only the primary knows.
        """
        from dreamference.forge.forge_backup import ForgeBackup
        from dreamference.forge.forge_service import ForgeService

        if cls.was_moved_here():
            host, user, port = ForgeService.host_name(), getpass.getuser(), ""
        elif moved := cls.moved_to():
            host, user, port = moved["name"], moved["user"], moved["port"]
        else:
            return ""
        # The operator pastes the line, so a name that a shell would read otherwise is left out.
        account = f"{user}@" if re.fullmatch(r"\w[\w.-]*", user) else ""
        home = Path.home()
        dumps, received = (
            folder.relative_to(home)
            for folder in (ForgeBackup.local_dir(), ForgeBackup.received_dir())
        )
        named = re.fullmatch(r"[0-9]+", port) and port != str(SSH_PORT)
        return HAND_OVER.format(
            host=host,
            account=account,
            dumps=dumps,
            received=f"~/{received}",
            other_port="" if port else OTHER_PORT.format(host=host),
            scp_port=f"-P {port} " if named else "",
            ssh_port=f"-p {port} " if named else "",
        )

    @classmethod
    def look(cls, known: list[str]) -> tuple[str, str]:
        """Look for the first node on the network.

        Args:
            known: `known()`'s ids.

        Returns:
            tuple[str, str]: What to call the first node (its name when it is still announced, else
            its id, empty when unknown), and the name of a known one that answers, else empty.
        """
        from dreamference.node.node_browser import NodeBrowser
        from dreamference.node.node_pairing import NodePairing

        if not known:
            return "", ""
        ssh_ports = {record["node"]: record.get("ssh_port") for record in NodePairing.paired()}
        forges = NodeBrowser.browse_service(SERVICE_TYPE)
        label, answering = known[0], ""
        # Of the first id any announcement counts; of the others only a running forge does.
        entries = [(entry, True) for entry in forges]
        entries += [(entry, False) for entry in NodeBrowser.browse()]
        for entry, is_forge in entries:
            node = entry.get("node")
            if node not in known:
                continue
            name = entry.get("name") or node
            if node == known[0]:
                label = name
            elif not is_forge or entry.get("role") != ROLE_RECORD:
                continue
            if not answering and cls.answers(entry.get("address") or "", ssh_ports.get(node)):
                answering = name
        return label, answering

    @classmethod
    def answers(cls, address: str, ssh_port: int | None = None) -> bool:
        """Ask one address; the network may still announce a machine that is gone.

        Args:
            address: The address the node was announced with.
            ssh_port: The SSH port it is paired on, asked beside the usual one.

        Returns:
            bool: Whether a machine answers there, also when it refuses the port.
        """
        if not address:
            return False
        for port in dict.fromkeys((HTTP_PORT, SSH_PORT, int(ssh_port or SSH_PORT))):
            try:
                socket.create_connection((address, port), timeout=ANSWER_TIMEOUT_S).close()
            except ConnectionRefusedError:
                return True
            except OSError:
                continue
            return True
        return False
