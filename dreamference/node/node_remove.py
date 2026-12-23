"""Removing a paired node: detach, or detach and wipe (Admin mode `node.remove`, RQ-44.1, RQ-44.2).

Both modes revoke the node's keys and certificates, here and on the node: the SSH key the
primary was given, the pinned host key, the node's service key in the account store and the
certificate files issued for it. Detach keeps the node's model and leaves it a single node.
Detach and wipe also asks the node to delete its Ragon data. The password step-up (a `danger`
action) is the web layer's; this handler only carries the removal out.

User-facing text sits in `MESSAGES`, keyed, so that the translation table can take it in one step.
"""

import contextlib
import json
import os
import shutil
import sqlite3
import stat
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.node.node_pairing import (
    NODE_ID,
    UNPAIR_CONFIRMED,
    NodePairing,
)
from dreamference.node.service_key import KEY_NAME

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

WIPE_OPERATION: Final[str] = "wipe"
WIPE_CONFIRMED: Final[str] = "wipe_confirmed"
OWNER_PAIRING: Final[str] = "automation-owner-pairing"
MAX_OWNER_PAIRING_BYTES: Final[int] = 32 * 1024
OWNER_PAIRING_SUFFIX: Final[str] = ".json"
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
    "node.remove.wipe_failed": (
        "{name} did not confirm the wipe; the local pairing was kept. "
        "Check whether the wipe completed on the secondary before retrying."
    ),
    "node.remove.detached": "{name} is detached and keeps its model.",
    "node.remove.no_token": (
        "{name} was paired before wipes needed a token; pair it again to wipe it. Nothing was changed."
    ),
    "node.remove.owner_cleanup_failed": "Could not finish removing its automation owner pairing.",
    "node.remove.failed": "{name} was not removed: some keys could not be revoked; try again.",
    "node.remove.wiped": "{name} is detached and its Ragon data is wiped.",
}


class NodeRemove:
    """Detaches a paired node, optionally wiping its Ragon data."""

    @classmethod
    def remove(
        cls, name: str, store: "AccountsStore", wipe: bool = False, *, local_only: bool = False
    ) -> dict[str, Any]:
        """Removes a paired node and revokes its keys and certificates.

        The order is the safe one: the wipe (it needs the pairing), then the credentials on the
        primary, and the pairing record last, so that a failure leaves the record to retry from.

        Args:
            name: The paired node.
            store: The primary's account store (required: a removal that cannot revoke fails).
            wipe: Also delete the node's Ragon data (detach and wipe).
            local_only: Finish cleanup on the primary without contacting the secondary.

        Returns:
            dict[str, Any]: `removed` (the pairing was removed), `wiped` (the node confirmed the
            wipe), `revoked` (what was revoked: `pairing`, `host-key`, `service-key`,
            `forgejo-client`, `certificates`, `automation-owner-pairing`; `pairing` only when the node
            confirms it dropped the key), `unconfirmed` (a remote key or an owner pairing whose
            removal could not be confirmed), `failed` (the revocation steps that failed) and `message`.
        """
        # Here, not at the top: `dreamference.accounts` needs argon2, which a client lacks.
        from dreamference.accounts.accounts_error import AccountsError

        if local_only and (refusal := cls._local_only_refusal(wipe)):
            return cls.answer(False, False, [], [], refusal)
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
        if (
            wipe
            and record.get(WIPE_CONFIRMED) is not True
            and (failure := cls._confirm_wipe(record, label))
        ):
            return failure
        wiped = record.get(WIPE_CONFIRMED) is True
        revoked: list[str] = []
        failed: list[str] = []
        for kind, step in (
            ("service-key", lambda: cls.revoke_service_key(node_id, store)),
            ("forgejo-client", lambda: cls.revoke_forgejo_client(node_id, store)),
            ("certificates", lambda: cls.revoke_certificates(node_id)),
            (OWNER_PAIRING, lambda: cls.remove_owner_pairings(node_id)),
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
        return cls.finish(record, label, wiped, revoked, local_only=local_only)

    @staticmethod
    def _local_only_refusal(wipe: bool) -> str:
        if wipe:
            return "Choose either wipe or local-only cleanup."
        if not NodePairing.local_only_removal_enabled():
            return (
                "Local-only node removal is disabled. Set [features] node_remove_local_only "
                "to true in the primary's Ragon config to enable it."
            )
        return ""

    @classmethod
    def _confirm_wipe(cls, record: dict[str, Any], label: str) -> dict[str, Any] | None:
        token = str(record.get("wipe_token") or "")
        if not token:
            return cls.answer(
                False, False, [], [], MESSAGES["node.remove.no_token"].format(name=label)
            )
        # The token travels on stdin. The secondary drops the pairing key before wiping.
        if NodePairing.run(record, WIPE_OPERATION, input_text=token + "\n").returncode != 0:
            message = MESSAGES["node.remove.wipe_failed"].format(name=label)
            return cls.answer(False, False, [], [], f"{message}{NodePairing.local_only_guidance()}")
        record[WIPE_CONFIRMED] = True
        try:
            NodePairing._save(record)
        except OSError:
            return cls.answer(
                False,
                True,
                [],
                ["pairing"],
                f"Could not save the wipe confirmation for {label}.{NodePairing.local_only_guidance()}",
            )
        return None

    @classmethod
    def remove_owner_pairings(cls, node_id: str) -> bool:
        """Removes automation hop credentials registered to a fleet node.

        Args:
            node_id: The canonical fleet node ID from the local pairing record.

        Returns:
            bool: Whether at least one owner pairing was removed.
        """
        codex_home = Path(os.environ.get("CODEX_HOME") or "~/.ragon").expanduser()
        owners_dir = codex_home / "web" / "owners"
        try:
            mode = owners_dir.lstat().st_mode
        except FileNotFoundError:
            return False
        if not stat.S_ISDIR(mode):
            raise OSError("automation owner pairing directory is invalid")
        removed = False
        for path in owners_dir.iterdir():
            if path.suffix != OWNER_PAIRING_SUFFIX:
                continue
            try:
                if not stat.S_ISREG(path.lstat().st_mode):
                    continue
                with path.open("rb") as stream:
                    raw = stream.read(MAX_OWNER_PAIRING_BYTES + 1)
                if len(raw) > MAX_OWNER_PAIRING_BYTES:
                    continue
                pairing = json.loads(raw)
            except (FileNotFoundError, RecursionError, ValueError):
                continue
            if (
                isinstance(pairing, dict)
                and (pairing.get("node_id") or pairing.get("owner")) == node_id
            ):
                path.unlink(missing_ok=True)
                removed = True
        return removed

    @classmethod
    def finish(
        cls,
        record: dict[str, Any],
        label: str,
        wiped: bool,
        revoked: list[str],
        *,
        local_only: bool,
    ) -> dict[str, Any]:
        """Reports partial cleanup and keeps the pairing available until revocation completes."""
        unconfirmed = local_only and not wiped and record.get(UNPAIR_CONFIRMED) is not True
        try:
            warning = NodePairing.forget(record, ask_node=not (wiped or local_only))
        except OSError:
            return cls.answer(
                False,
                wiped,
                revoked,
                ["pairing"],
                f"Could not finish local cleanup for {label}; retry removal."
                f"{NodePairing.local_only_guidance()}",
            )
        if warning:
            result = cls.answer(False, wiped, revoked, ["node-key"], warning)
            result["unconfirmed"] = ["node-key"]
            return result
        message = MESSAGES["node.remove.wiped" if wiped else "node.remove.detached"].format(
            name=label
        )
        revoked = ["host-key", *revoked]
        if unconfirmed:
            message = f"{label} was detached on this primary. Remote key removal is unconfirmed."
        else:
            revoked.insert(0, "pairing")
        result = cls.answer(True, wiped, revoked, [], message)
        result["unconfirmed"] = ["node-key"] if unconfirmed else []
        # Registration rechecks the fleet pairing after saving. Sweep once after forget as well
        # to remove a registration that completed between the initial sweep and forget.
        try:
            if cls.remove_owner_pairings(str(record["node"])) and OWNER_PAIRING not in revoked:
                revoked.append(OWNER_PAIRING)
        except OSError:
            result["failed"].append(OWNER_PAIRING)
            result["unconfirmed"].append(OWNER_PAIRING)
            result["message"] += " " + MESSAGES["node.remove.owner_cleanup_failed"]
        return result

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
