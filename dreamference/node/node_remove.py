"""Removing a paired node: detach, or detach and wipe (Admin mode `node.remove`, RQ-44.1, RQ-44.2).

Both modes revoke the node's keys and certificates, here and on the node: the SSH key the
primary was given, the pinned host key, the node's service key in the account store and the
certificate files issued for it. Detach keeps the node's model and leaves it a single node.
Detach and wipe also asks the node to delete its Ragon data. The password step-up (a `danger`
action) is the web layer's; this handler only carries the removal out.

User-facing text sits in `MESSAGES`, keyed, so that the translation table can take it in one step.
"""

import contextlib
import shutil
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.node.node_pairing import NodePairing
from dreamference.node.service_key import KEY_NAME

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

WIPE_OPERATION: Final[str] = "wipe"
# Ragon's data in a home folder, as the node keeps it (never the user's own files).
DATA_FOLDERS: Final[tuple[str, ...]] = (
    "~/.config/dreamference",
    "~/.local/share/dreamference",
    "~/.cache/dreamference",
    "~/.ragon",
)
CERTIFICATE_SUFFIXES: Final[tuple[str, ...]] = (".crt", ".key", ".csr")
MESSAGES: Final[dict[str, str]] = {
    "node.remove.unknown": "No paired node named {name}.",
    "node.remove.wipe_failed": "{name} did not confirm the wipe; its Ragon data may remain.",
    "node.remove.detached": "{name} is detached and keeps its model.",
    "node.remove.wiped": "{name} is detached and its Ragon data is wiped.",
}


class NodeRemove:
    """Detaches a paired node, optionally wiping its Ragon data."""

    @classmethod
    def remove(
        cls, name: str, wipe: bool = False, store: "AccountsStore | None" = None
    ) -> dict[str, Any]:
        """Removes a paired node and revokes its keys and certificates.

        Args:
            name: The paired node.
            wipe: Also delete the node's Ragon data (detach and wipe).
            store: The primary's account store, to revoke the node's service key in.

        Returns:
            dict[str, Any]: `removed` (a pairing was removed), `wiped` (the node confirmed the
            wipe), `revoked` (what was revoked: `pairing`, `host-key`, `service-key`,
            `certificates`) and `message`.
        """
        record = NodePairing.find(name, browse=False)
        if record is None:
            return {
                "removed": False,
                "wiped": False,
                "revoked": [],
                "message": MESSAGES["node.remove.unknown"].format(name=name),
            }
        wiped = False
        if wipe:
            # Before the key goes: the wipe runs under it. The wipe drops the node's line itself.
            answer = NodePairing.run(record, WIPE_OPERATION)
            wiped = answer.returncode == 0
        # `remove` asks the node to unpair (a no-op after a wipe), then drops the record and the
        # pinned host key here.
        NodePairing.remove(record["name"])
        revoked = ["pairing", "host-key"]
        if cls.revoke_service_key(record["node"], store):
            revoked.append("service-key")
        if cls.revoke_certificates(record["node"]):
            revoked.append("certificates")
        key = "node.remove.wiped" if wiped else "node.remove.detached"
        message = MESSAGES[key].format(name=record["name"])
        if wipe and not wiped:
            message = MESSAGES["node.remove.wipe_failed"].format(name=record["name"])
        return {"removed": True, "wiped": wiped, "revoked": revoked, "message": message}

    @classmethod
    def revoke_service_key(cls, node_id: str, store: "AccountsStore | None") -> bool:
        """Revokes the node's service key in the primary's account store.

        Args:
            node_id: The node's id.
            store: The account store, or None.

        Returns:
            bool: True if a live key was revoked.
        """
        if store is None:
            return False
        from dreamference.accounts.accounts_error import AccountsError

        try:
            store.revoke_key(store.service_name(node_id), KEY_NAME)
        except AccountsError:
            return False
        return True

    @classmethod
    def revoke_certificates(cls, node_id: str) -> bool:
        """Deletes the certificate files issued for the node (`certs/node-<id>.*`).

        Args:
            node_id: The node's id.

        Returns:
            bool: True if a file was deleted.
        """
        from dreamference.remote.remote_settings import RemoteSettings

        folder = RemoteSettings.path("certs")
        found = False
        for suffix in CERTIFICATE_SUFFIXES:
            path = folder / f"node-{node_id}{suffix}"
            if path.exists():
                path.unlink()
                found = True
        return found

    @classmethod
    def wipe_here(cls, home: Path | None = None) -> bool:
        """Deletes this machine's Ragon data (runs on the removed node).

        Args:
            home: The home folder (tests pass a mocked one); the user's own by default.

        Returns:
            bool: True once no Ragon data folder remains.
        """
        base = home if home is not None else Path.home()
        for folder in DATA_FOLDERS:
            target = base / folder.removeprefix("~/")
            if target.is_symlink():
                target.unlink()
            elif target.exists():
                shutil.rmtree(target, ignore_errors=True)
        with contextlib.suppress(OSError):
            return not any((base / f.removeprefix("~/")).exists() for f in DATA_FOLDERS)
        return False
