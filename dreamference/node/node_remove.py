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
import sqlite3
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.node.node_pairing import NODE_ID, NodePairing
from dreamference.node.service_key import KEY_NAME

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

WIPE_OPERATION: Final[str] = "wipe"
# Ragon's data in a home folder, as the node keeps it (never the user's own files). The install
# (`~/.local/share/dreamference`, the venv and binaries) goes too: "all Ragon data" (answer 44).
DATA_FOLDERS: Final[tuple[str, ...]] = (
    "~/.config/dreamference",
    "~/.local/share/dreamference",
    "~/.local/state/dreamference",
    "~/.cache/dreamference",
    "~/.ragon",
    "~/.ssh/ragon-node_ed25519",
    "~/.ssh/ragon-node_ed25519.pub",
)
CERTIFICATE_SUFFIXES: Final[tuple[str, ...]] = (".crt", ".key", ".csr")
MESSAGES: Final[dict[str, str]] = {
    "node.remove.unknown": "No paired node named {name}.",
    "node.remove.wipe_failed": "{name} did not confirm the wipe; nothing was removed, try again.",
    "node.remove.detached": "{name} is detached and keeps its model.",
    "node.remove.no_token": (
        "{name} was paired before wipes needed a token; pair it again to wipe it. Nothing was changed."
    ),
    "node.remove.failed": "{name} was not removed: some keys could not be revoked; try again.",
    "node.remove.wiped": "{name} is detached and its Ragon data is wiped.",
}


class NodeRemove:
    """Detaches a paired node, optionally wiping its Ragon data."""

    @classmethod
    def remove(cls, name: str, store: "AccountsStore", wipe: bool = False) -> dict[str, Any]:
        """Removes a paired node and revokes its keys and certificates.

        The order is the safe one: the wipe (it needs the pairing), then the credentials on the
        primary, and the pairing record last, so that a failure leaves the record to retry from.

        Args:
            name: The paired node.
            store: The primary's account store (required: a removal that cannot revoke fails).
            wipe: Also delete the node's Ragon data (detach and wipe).

        Returns:
            dict[str, Any]: `removed` (the pairing was removed), `wiped` (the node confirmed the
            wipe), `revoked` (what was revoked: `pairing`, `host-key`, `service-key`,
            `forgejo-client`, `certificates`), `failed` (what could not be revoked: nothing is
            removed then) and `message`.
        """
        # Here, not at the top: `dreamference.accounts` needs argon2, which a client lacks.
        from dreamference.accounts.accounts_error import AccountsError

        record = NodePairing.find(name, browse=False)
        if record is None:
            return cls.answer(
                False, False, [], [], MESSAGES["node.remove.unknown"].format(name=name)
            )
        node_id, label = str(record["node"]), record["name"]
        if not NODE_ID.fullmatch(node_id):
            return cls.answer(
                False, False, [], ["node-id"], MESSAGES["node.remove.failed"].format(name=label)
            )
        wiped = False
        if wipe:
            token = str(record.get("wipe_token") or "")
            if not token:
                return cls.answer(
                    False, False, [], [], MESSAGES["node.remove.no_token"].format(name=label)
                )
            # Under the pairing key, so before it goes; the node drops its own key line on success.
            wiped = NodePairing.run(record, f"{WIPE_OPERATION} {token}").returncode == 0
            if not wiped:
                return cls.answer(
                    False, False, [], [], MESSAGES["node.remove.wipe_failed"].format(name=label)
                )
        revoked: list[str] = []
        failed: list[str] = []
        for kind, step in (
            ("service-key", lambda: cls.revoke_service_key(node_id, store)),
            ("forgejo-client", lambda: cls.revoke_forgejo_client(node_id, store)),
            ("certificates", lambda: cls.revoke_certificates(node_id)),
        ):
            try:
                if step():
                    revoked.append(kind)
            except (AccountsError, sqlite3.Error, OSError):
                failed.append(kind)
        if failed:
            return cls.answer(
                False, wiped, revoked, failed, MESSAGES["node.remove.failed"].format(name=label)
            )
        NodePairing.forget(record, ask_node=not wiped)
        revoked = ["pairing", "host-key", *revoked]
        key = "node.remove.wiped" if wiped else "node.remove.detached"
        return cls.answer(True, wiped, revoked, [], MESSAGES[key].format(name=label))

    @classmethod
    def answer(
        cls, removed: bool, wiped: bool, revoked: list[str], failed: list[str], message: str
    ) -> dict[str, Any]:
        """Builds the handler's answer."""
        return {
            "removed": removed,
            "wiped": wiped,
            "revoked": revoked,
            "failed": failed,
            "message": message,
        }

    @classmethod
    def revoke_service_key(cls, node_id: str, store: "AccountsStore") -> bool:
        """Revokes the node's service key in the primary's account store.

        Args:
            node_id: The node's id.
            store: The account store.

        Returns:
            bool: True if a live key was revoked; False if there was none (already revoked).

        Raises:
            sqlite3.Error: When the store cannot be written.
        """
        from dreamference.accounts.accounts_error import AccountsError

        try:
            store.revoke_key(store.service_name(node_id), KEY_NAME)
        except AccountsError:
            return False
        return True

    @classmethod
    def revoke_forgejo_client(cls, node_id: str, store: "AccountsStore") -> bool:
        """Deletes the node's Forgejo OAuth client on the primary.

        Args:
            node_id: The node's id.
            store: The account store.

        Returns:
            bool: True if a client was deleted.
        """
        cursor = store.db.execute("DELETE FROM forgejo_clients WHERE node_id = ?", (node_id,))
        store.db.commit()
        if cursor.rowcount:
            store.audit("forgejo_client_revoke", store.service_name(node_id), "admin", "ok")
        return bool(cursor.rowcount)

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
            if target.is_symlink() or target.is_file():
                target.unlink()
            elif target.exists():
                shutil.rmtree(target, ignore_errors=True)
        with contextlib.suppress(OSError):
            return not any((base / f.removeprefix("~/")).exists() for f in DATA_FOLDERS)
        return False
