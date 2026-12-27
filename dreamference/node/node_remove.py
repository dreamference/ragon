"""Removing a paired node: detach, or detach and wipe (Admin mode `node.remove`, RQ-44.1, RQ-44.2).

Both modes revoke the node's keys and certificates, here and on the node: the SSH key the
primary was given, the pinned host key, the node's service key in the account store and the
certificate files issued for it. Detach keeps the node's model and leaves it a single node.
Detach and wipe also asks the node to delete its Ragon data.

On a primary the node leaves the cluster (FRONTDOOR R44): its cluster certificate is revoked first,
then the gate loses it, which moves its running answers to other nodes, and the node deletes the
cluster's secrets. A node that is off is removed all the same and asked again. What a removal that
was cut off had left to do is kept, and done later (`removed_nodes.py`).

The password step-up (a `danger`
action) is the web layer's; this handler only carries the removal out.

User-facing text sits in `MESSAGES`, keyed, so that the translation table can take it in one step.
"""

import contextlib
import json
import os
import shutil
import sqlite3
import stat
import sys
from collections.abc import Iterator, Sequence
from functools import partial
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.key_accounts import (
    NODE,
    PAIRING_REQUEST,
    STEPS,
    TAKEN_BACK,
    WIPE_CONFIRMED,
    KeyAccounts,
)
from dreamference.node.node_certificate import FAILURES, NodeCertificate
from dreamference.node.node_pairing import KEY_REFUSED, MAX_REFUSAL, NODE_ID, NodePairing
from dreamference.node.removed_nodes import KEY_LEFT, NOT_CONFIRMED, REASON, RemovedNodes
from dreamference.node.service_key import KEY_NAME

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

WIPE_OPERATION: Final[str] = "wipe"
WIPED: Final[str] = "wiped"  # the node's answer, "not wiped: ..." and "wiped; ..." included
OWNER_PAIRING: Final[str] = "automation-owner-pairing"
PAIRING_APPROVAL: Final[str] = "pairing-approval"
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
CLUSTER_CERTIFICATE: Final[str] = "cluster-certificate"
# In `unconfirmed`: the node is removed, and has not confirmed that it deleted the cluster's secrets.
CLUSTER_SECRETS: Final[str] = "cluster-secrets"
NODE_KEY: Final[str] = "node-key"  # an account of the node may still have this machine's key
# How long a person waits for the node itself.
TELL_S: Final[float] = 60.0
CERTIFICATE_SUFFIXES: Final[tuple[str, ...]] = (".crt", ".key", ".csr")
MESSAGES: Final[dict[str, str]] = {
    "node.remove.unknown": "No paired node named {name}.",
    "node.remove.several": (
        "{name} fits {count} nodes, so nothing was removed. Name one by its id:\n{nodes}"
    ),
    "node.remove.pin_only": (
        "The host key that was saved for {name} is removed. No pairing with it was on record here."
    ),
    "node.remove.paired_again": (
        "{name} was paired again meanwhile. Nothing was removed; to remove the new pairing, run "
        "this command again."
    ),
    "node.remove.wipe_failed": (
        "{name} did not confirm the wipe; the local pairing was kept. "
        "Check whether the wipe completed on the secondary before retrying."
    ),
    "node.remove.detached": "{name} is detached. Its model was not touched.",
    "node.remove.no_token": (
        "This machine has no wipe token of {name}; pair it again to wipe it. Nothing was changed."
    ),
    "node.remove.owner_cleanup_failed": "Could not finish removing its automation owner pairing.",
    "node.remove.failed": "{name} was not removed: some keys could not be revoked; try again.",
    "node.remove.wiped": "{name} is detached and its Ragon data is wiped.",
    "node.remove.not_revoked": (
        "{name} was not removed: its certificate could not be revoked ({why}). Try again."
    ),
    "node.remove.left": (
        "{name} is removed. Its certificate is revoked and the cluster's secrets on it are deleted. "
        "Its projects, sessions and models were not touched."
    ),
    "node.remove.by_hand": "{name} is removed and its certificate is revoked, but {why}.",
    "node.remove.not_confirmed": (
        f"{{name}} is removed and its certificate is revoked, but it {NOT_CONFIRMED} ({{why}}). "
        "{again} If it is gone for good: {give_up}"
    ),
    "node.remove.paired_since": (
        "{name} was removed and its certificate revoked. It was paired again since, and what it has "
        "now is the new pairing's."
    ),
    "node.remove.given_up": (
        "{name} is not asked any more. The cluster's secrets may still be on it; its certificate is "
        "revoked."
    ),
    "node.remove.read": "{name} is removed; nothing is open any more.",
    "node.remove.ask_again": (
        f"{{name}} is removed already, but it {NOT_CONFIRMED}. Ask it again?\n"
        "  Lost: the cluster's certificate, keys and account copies, if they are still on it.\n"
        "  Kept on it: its projects, sessions, models and the Ragon install."
    ),
    "node.remove.secrets_unknown": "The cluster's secrets may still be on it.",
    "node.remove.wipe_later": (
        "{name} is removed already. To wipe it, pair it again, then remove it with --wipe."
    ),
    "node.remove.account_kept": ("But {accounts}. {again} If it is gone for good: {give_up}"),
    "node.remove.accounts_given_up": f"Not asked any more: {{accounts}}; {KEY_LEFT}.",
    "node.remove.list_later": (
        "These nodes did not confirm the new revocation list and get it from the daily run: {names}."
    ),
    "node.remove.list_by_hand": (
        "These nodes did not confirm the new revocation list: {names}. This machine does not send it "
        "again by itself; run `ragon-admin node certificates --renew` for that."
    ),
    "node.remove.timer": "It is asked every minute to delete them.",
    "node.remove.account_timer": "It is asked every minute to delete it.",
    "node.remove.no_timer": (
        "This machine does not ask it again by itself; run `ragon-admin node check` for that."
    ),
    "node.remove.row": "The gate's list could not be written ({why}); run: ragon-admin node check",
    "node.remove.ask": (
        "Remove {name} from the cluster?\n"
        "  Lost: its certificate is revoked at once, its running answers move to other nodes, and "
        "the cluster's\n  certificate, keys and account copies on it are deleted.\n"
        "  Kept on it: its projects, sessions, models and the Ragon install."
    ),
    "node.remove.ask_detach": (
        "Remove the pairing with {name}?\n"
        "  Lost: this machine cannot use that node until they are paired again.\n"
        "  Kept on it: all its data."
    ),
    "node.remove.ask_wipe": (
        "Remove {name} and delete ALL Ragon data on it?\n"
        "  Lost: its certificate and keys, its sessions, projects and settings under ~/.ragon, and "
        "the Ragon install."
    ),
    "node.remove.not_asked": (
        "Nothing was removed: there is no terminal to ask in. To remove {name} without a "
        "question, add --yes."
    ),
    "node.remove.declined": "Nothing was removed.",
}


def _is_link(path: Path) -> bool:
    """A symbolic link, or the junction that Windows has beside it; what cannot be read is taken for none."""
    try:
        return path.is_symlink() or (hasattr(path, "is_junction") and path.is_junction())
    except OSError:
        return False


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
            removal could not be confirmed; `cluster-secrets` when the node is removed and has not
            confirmed that it deleted them), `failed` (the revocation steps that failed) and `message`.
        """
        if local_only and wipe:
            return cls.answer(False, False, [], [], "Choose either wipe or local-only cleanup.")
        found = NodePairing.fitting(name)
        if len(found) != 1:
            return cls._not_one(name, found, wipe=wipe, local_only=local_only)
        [record] = found
        node_id, label = str(record["node"]), record["name"]
        if not NODE_ID.fullmatch(node_id):
            return cls.answer(
                False, False, [], ["node-id"], MESSAGES["node.remove.failed"].format(name=label)
            )
        with NodePairing.member_lock(node_id):
            now = NodePairing.stored(node_id)
            if now is None or not NodePairing.same_pairing(now, record):
                gone = "unknown" if now is None else "paired_again"
                message = MESSAGES[f"node.remove.{gone}"].format(name=label)
                return cls.answer(False, False, [], [], message)
            result, removal = cls._remove_member(now, store, wipe=wipe, local_only=local_only)
        # The node is told and the others get the list without the lock: each takes it itself.
        return result if removal is None else cls._follow_up(removal, label, result)

    @classmethod
    def _remove_member(
        cls, record: dict[str, Any], store: "AccountsStore", *, wipe: bool, local_only: bool
    ) -> tuple[dict[str, Any], dict[str, Any] | None]:
        """The part of `remove` under the node's `member_lock`; returns what `_take_out` does."""
        wiped = record.get(WIPE_CONFIRMED) is True
        try:  # before a wipe or a revocation: neither can be taken back
            stopped = NodePairing.stop_stage(record)
        except OSError as error:
            return cls.answer(False, wiped, [], ["pairing"], str(error)), None
        failure = cls._confirm_wipe(record, record["name"]) if wipe and not wiped else None
        if failure:
            result, removal = failure, None
        else:
            result, removal = cls._take_out(record, store, local_only=local_only)
        if not result["removed"]:
            result["message"] += stopped
        return result, removal

    @classmethod
    def _take_out(
        cls, record: dict[str, Any], store: "AccountsStore", *, local_only: bool
    ) -> tuple[dict[str, Any], dict[str, Any] | None]:
        """Revokes what a node has and ends its pairing; `remove` has wiped it if that was asked.

        The stage was free to start again while the node was asked. So it is stopped once more, and
        nobody can start it until all is revoked here.

        Returns:
            tuple[dict[str, Any], dict[str, Any] | None]: The answer so far, and the removal that
            goes on without the lock; None when the answer is final.
        """
        label, wiped = record["name"], record.get(WIPE_CONFIRMED) is True
        # An account that gave the key back takes no request any more.
        told = not (local_only or KeyAccounts.own_state(record) == TAKEN_BACK)
        given = KeyAccounts.given_up(record) if local_only else record
        try:
            with NodePairing.stage_stopped(record):
                removal, revoked, failed, why = cls._revoke_here(given, store, ask_node=told)
        except OSError as error:
            return cls.answer(False, wiped, [], ["pairing"], str(error)), None
        if failed:
            return cls.answer(False, wiped, revoked, failed, why), None
        if removal is not None and told:
            result = cls._leave(removal, label, revoked)
        else:
            result = cls.finish(record, label, wiped, revoked, local_only=local_only)
        return result, removal if result["removed"] else None

    @classmethod
    def _revoke_here(
        cls, record: dict[str, Any], store: "AccountsStore", *, ask_node: bool
    ) -> tuple[dict[str, Any] | None, list[str], list[str], str]:
        """Revokes all that this machine gave a node, and asks no other machine.

        Returns:
            tuple[dict[str, Any] | None, list[str], list[str], str]: The removal, on a primary; what
            was revoked; what failed; and the message for a failure.
        """
        label, removal = record["name"], None
        if NodeCertificate.is_primary():
            try:
                removal = RemovedNodes.begin(record, ask_node=ask_node)
            except FAILURES as error:
                why = str(error) or type(error).__name__
                message = MESSAGES["node.remove.not_revoked"].format(name=label, why=why)
                return None, [], [CLUSTER_CERTIFICATE], message
        revoked, failed = cls._revoke(str(record["node"]), store)
        if not cls._end_approval(record, store):
            failed.append(PAIRING_APPROVAL)
        if removal is not None:
            revoked.insert(0, CLUSTER_CERTIFICATE)
        return removal, revoked, failed, MESSAGES["node.remove.failed"].format(name=label)

    @classmethod
    def _follow_up(
        cls, removal: dict[str, Any], label: str, result: dict[str, Any]
    ) -> dict[str, Any]:
        """Does what is left of a removal once the node has no pairing any more."""
        notes = cls._spread(removal)
        if NODE not in removal[STEPS]:
            unknown = [] if result["wiped"] else [MESSAGES["node.remove.secrets_unknown"]]
            result["message"] = " ".join([result["message"], *unknown, *notes])
            return result
        told = cls._tell({**removal, "name": label}, result["revoked"])
        # What the last sweep of the owner pairings found out, before the lock was given back.
        told["failed"] += result["failed"]
        told["unconfirmed"] += result.get("unconfirmed", [])
        told["message"] = " ".join(filter(None, [told["message"], result["message"], *notes]))
        return told

    @staticmethod
    def _end_approval(record: dict[str, Any], store: "AccountsStore") -> bool:
        """Ends the approval that made the node a member, so that it cannot join with it again."""
        request_id = record.get(PAIRING_REQUEST)
        if request_id is None:
            return True
        from dreamference.node.pairing_requests import PairingRequests

        try:
            PairingRequests(store).end_approval(request_id)
        except sqlite3.Error:
            return False
        return True

    @classmethod
    def _revoke(cls, node_id: str, store: "AccountsStore") -> tuple[list[str], list[str]]:
        """Revokes what the primary gave a node beside its cluster certificate.

        Returns:
            tuple[list[str], list[str]]: What was revoked, and what failed.
        """
        # Here, not at the top: `dreamference.accounts` needs argon2, which a client lacks.
        from dreamference.accounts.accounts_error import AccountsError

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
        return revoked, failed

    @classmethod
    def question(cls, name: str, *, wipe: bool) -> str | None:
        """Says what a removal takes away; None when there is no such node or nothing to lose.

        A node that is removed already loses something too, if it has not been told yet.

        Args:
            name: The node.
            wipe: All its Ragon data goes too.
        """
        found = NodePairing.fitting(name)
        if len(found) > 1:
            return None  # `remove` takes none of them, and names them
        record = found[0] if found else None
        if record is None:
            removals = RemovedNodes.fitting(name) if NodeCertificate.is_primary() else []
            if len(removals) != 1 or NODE not in removals[0][STEPS] or wipe:
                return None
            return MESSAGES["node.remove.ask_again"].format(name=removals[0]["name"])
        kind = "ask_wipe" if wipe else "ask" if NodeCertificate.is_primary() else "ask_detach"
        return MESSAGES[f"node.remove.{kind}"].format(name=record["name"])

    @classmethod
    def _leave(cls, removal: dict[str, Any], label: str, revoked: list[str]) -> dict[str, Any]:
        """Ends the pairing of a node that is told to leave afterwards, whether it answers or not."""
        node_id = str(removal["node"])
        try:
            # While it is marked as new, a node without a record looks like one being paired.
            DoorNodeList.settled(node_id)
            RemovedNodes.detach(removal)
        except (OSError, ValueError):
            message = f"Could not finish local cleanup for {label}; retry removal."
            return cls.answer(False, False, revoked, ["pairing"], message)
        result = cls.answer(True, False, revoked, [], "")
        cls._sweep_owner_pairings(node_id, result)
        return result

    @classmethod
    def _spread(cls, removal: dict[str, Any]) -> list[str]:
        """Does what is open of a removal on this side of the link; returns remarks."""
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer

        notes = []
        try:
            with cls._no_long_search():
                missed = RemovedNodes.spread([removal])
            if missed:
                kind = "list_later" if ClusterCertificateTimer.install() else "list_by_hand"
                notes.append(MESSAGES[f"node.remove.{kind}"].format(names=", ".join(missed)))
        except (OSError, ValueError) as error:
            notes.append(MESSAGES["node.remove.row"].format(why=error))
        return notes

    @classmethod
    def _tell(cls, removal: dict[str, Any], revoked: list[str]) -> dict[str, Any]:
        """Asks a removed node to delete the cluster's secrets, and says how that went."""
        from dreamference.node.node_pool_check import NodePoolCheck
        from dreamference.node.node_pool_timer import NodePoolTimer

        node_id, label = str(removal["node"]), str(removal["name"])
        with cls._no_long_search():
            told = NodePoolCheck.each({node_id: partial(RemovedNodes.tell, removal)}, TELL_S)
        left, remark = told.get(node_id, (False, "it did not answer in time"))
        if left and NodePairing.is_member(node_id):
            message = MESSAGES["node.remove.paired_since"].format(name=label)
            result = cls.answer(True, False, revoked, [], message)
            result["unconfirmed"] = []
            return result
        now = RemovedNodes.now(removal)
        accounts = [] if now is None else NodePairing.accounts_said(removal, now)
        if left or (now is not None and NODE not in now[STEPS]):
            remark = remark if left or now is None else now[REASON]
            RemovedNodes.was_read(removal)
            kind = "by_hand" if remark else "left"
            message = MESSAGES[f"node.remove.{kind}"].format(name=label, why=remark)
            gone = ["pairing", "host-key"] if left else []
            result = cls.answer(True, False, [*gone, *revoked], [], message)
            result["unconfirmed"] = []
            if not left:
                again = "account_timer" if NodePoolTimer.install() else "no_timer"
                kept = MESSAGES["node.remove.account_kept"].format(
                    accounts="; ".join(accounts),
                    again=MESSAGES[f"node.remove.{again}"],
                    give_up=RemovedNodes.give_up_command(removal),
                )
                result["message"] += f" {kept}"
                result["unconfirmed"] = [NODE_KEY]
            return result
        again = MESSAGES["node.remove.timer" if NodePoolTimer.install() else "node.remove.no_timer"]
        message = MESSAGES["node.remove.not_confirmed"].format(
            name=label,
            why="; ".join([remark, *accounts]),
            again=again,
            give_up=RemovedNodes.give_up_command(removal),
        )
        result = cls.answer(True, False, revoked, [], message)
        others_left = now is not None and KeyAccounts.others(now)
        result["unconfirmed"] = [CLUSTER_SECRETS, *([NODE_KEY] if others_left else [])]
        return result

    @classmethod
    def _not_one(
        cls, name: str, found: list[dict[str, Any]], *, wipe: bool, local_only: bool
    ) -> dict[str, Any]:
        """Answers for a name that fits no paired node, or several: then nothing changes."""
        if not found:
            return cls._not_paired(name, wipe=wipe, local_only=local_only)
        return cls._several(name, found)

    @classmethod
    def _several(cls, name: str, found: list[dict[str, Any]]) -> dict[str, Any]:
        """Answers for a name that fits several nodes, paired or removed: nothing changes."""
        nodes = "\n".join(
            f"  {record['name']}: `ragon-admin node remove {record['node']}`" for record in found
        )
        message = MESSAGES["node.remove.several"].format(name=name, count=len(found), nodes=nodes)
        return cls.answer(False, False, [], [], message)

    @classmethod
    def _without_record(cls, name: str, *, wipe: bool) -> dict[str, Any]:
        """Answers for a name that nothing here knows but, maybe, the host pin of a node id."""
        try:
            pinned = not wipe and NodePairing.drop_left_pin(name)
        except OSError as error:
            return cls.answer(False, False, [], ["host-key"], f"{error}; try again.")
        message = MESSAGES[f"node.remove.{'pin_only' if pinned else 'unknown'}"].format(name=name)
        return cls.answer(pinned, False, ["host-key"] if pinned else [], [], message)

    @classmethod
    def _not_paired(cls, name: str, *, wipe: bool, local_only: bool) -> dict[str, Any]:
        """Answers for a name that is not paired: unknown, or removed and not confirmed by the node."""
        removals = RemovedNodes.fitting(name) if NodeCertificate.is_primary() else []
        if len(removals) > 1:
            return cls._several(name, removals)
        if not removals:
            return cls._without_record(name, wipe=wipe)
        [removal] = removals
        label, asking = str(removal["name"]), NODE in removal[STEPS]
        if wipe:
            message = MESSAGES["node.remove.wipe_later"].format(name=label)
            return cls.answer(False, False, [], [], message)
        notes = cls._spread(removal)
        if RemovedNodes.unfinished_there(removal) and not local_only:
            result = cls._tell(removal, [])
            result["message"] = " ".join([result["message"], *notes])
            return result
        try:
            if local_only:
                RemovedNodes.give_up(removal)
            else:
                RemovedNodes.was_read(removal)
        except OSError as error:
            return cls.answer(False, False, [], ["host-key"], str(error))
        if local_only and (accounts := NodePairing.accounts_said(removal, removal)):
            kept = MESSAGES["node.remove.accounts_given_up"].format(accounts="; ".join(accounts))
            notes.insert(0, kept)
        kind = "given_up" if asking else "read" if local_only or not removal[REASON] else "by_hand"
        message = MESSAGES[f"node.remove.{kind}"].format(name=label, why=removal[REASON])
        return cls.answer(
            True, False, ["host-key"] if asking else [], [], " ".join([message, *notes])
        )

    @staticmethod
    @contextlib.contextmanager
    def _no_long_search() -> Iterator[None]:
        """A node that is off the network is not looked for a second time while a person waits."""
        before = NodePairing.resolve_wait_s
        NodePairing.resolve_wait_s = 0.0
        try:
            yield
        finally:
            NodePairing.resolve_wait_s = before

    @classmethod
    def _confirm_wipe(cls, record: dict[str, Any], label: str) -> dict[str, Any] | None:
        token = str(record.get("wipe_token") or "")
        if not token:
            return cls.answer(
                False, False, [], [], MESSAGES["node.remove.no_token"].format(name=label)
            )
        # The token travels on stdin. The secondary drops the pairing key once the data is gone.
        done = NodePairing.run(record, WIPE_OPERATION, input_text=token + "\n")
        said = next((line for line in (done.stdout or "").splitlines() if WIPED in line), "")
        confirmed = NodePairing.confirmed(done, WIPED)
        if confirmed and said not in ("", WIPED):
            sys.stderr.write(f"⚠️  {label}: {NodePairing.node_reason(said, MAX_REFUSAL)}\n")
        if not confirmed:
            message = f"{MESSAGES['node.remove.wipe_failed'].format(name=label)} "
            message += NodePairing.node_reason(said or done.stderr, MAX_REFUSAL)
            if NodePairing.key_refused(done):
                message = f"{KEY_REFUSED.format(name=label)} "
            message += NodePairing.local_only_guidance(label).lstrip()
            return cls.answer(False, False, [], [], message)
        record[WIPE_CONFIRMED] = True
        try:
            NodePairing._update(record, WIPE_CONFIRMED)
        except OSError:
            return cls.answer(
                False,
                True,
                [],
                ["pairing"],
                f"Could not save the wipe confirmation for {label}.{NodePairing.local_only_guidance(label)}",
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
        unconfirmed = local_only and bool(KeyAccounts.may_have(record))
        try:
            warning = NodePairing.forget(record, ask_node=not local_only)
        except OSError:
            return cls.answer(
                False,
                wiped,
                revoked,
                ["pairing"],
                f"Could not finish local cleanup for {label}; retry removal."
                f"{NodePairing.local_only_guidance(label)}",
            )
        if warning:
            result = cls.answer(False, wiped, revoked, [NODE_KEY], warning)
            result["unconfirmed"] = [NODE_KEY]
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
        result["unconfirmed"] = [NODE_KEY] if unconfirmed else []
        cls._sweep_owner_pairings(str(record["node"]), result)
        return result

    @classmethod
    def _sweep_owner_pairings(cls, node_id: str, result: dict[str, Any]) -> None:
        """Removes an automation registration that completed while the pairing was being removed.

        Registration rechecks the fleet pairing after saving, so one more sweep finds them all.
        """
        from dreamference.advisor.link_authorization import STATE_REL, LinkAuthorization

        try:
            with LinkAuthorization.lock(Path.home() / STATE_REL):
                found = cls.remove_owner_pairings(node_id)
            if found and OWNER_PAIRING not in result["revoked"]:
                result["revoked"].append(OWNER_PAIRING)
        except OSError:
            result["failed"].append(OWNER_PAIRING)
            result.setdefault("unconfirmed", []).append(OWNER_PAIRING)
            failure = MESSAGES["node.remove.owner_cleanup_failed"]
            result["message"] = " ".join(filter(None, [result["message"], failure]))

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

    @staticmethod
    def data_folders(home: Path | None = None) -> list[Path]:
        """Returns where a home folder, by default the user's own, holds Ragon's data."""
        base = home if home is not None else Path.home()
        return [base / folder.removeprefix("~/") for folder in DATA_FOLDERS]

    @classmethod
    def linked_elsewhere(cls, home: Path | None = None) -> list[str]:
        """Names the data folders that are links to what a wipe does not delete, and where to."""
        places = cls._places(home)
        return [f"{at} leads to {os.path.realpath(at)}" for at, real in places if real is None]

    @classmethod
    def _places(cls, home: Path | None) -> list[tuple[Path, Path | None]]:
        """Returns each data folder with what a wipe empties for it.

        That is the folder itself, or what it leads to as a link, when that is Ragon's own; else
        None. It is Ragon's own when it lies in what is emptied anyway, or as `_own` says.
        """
        reals = [(at, Path(os.path.realpath(at))) for at in cls.data_folders(home)]
        around = {Path(os.path.realpath(at.parent)) for at, _ in reals}
        emptied = [real for at, real in reals if not _is_link(at) or cls._own(at, real, around)]
        return [
            (at, real if any(real.is_relative_to(each) for each in emptied) else None)
            for at, real in reals
        ]

    @classmethod
    def _own(cls, link: Path, real: Path, around: set[Path]) -> bool:
        """Tells whether what a linked data folder leads to was made for Ragon alone.

        It bears the link's name (the dot aside) and is the account's. No git work tree holds it
        but one that holds the links too, and it holds none of the places `around` where Ragon's
        data is looked for. What cannot be read, or is not there, may be on a disk that is away: it
        is not taken for deleted.
        """

        def outer(folder: Path) -> bool:
            return any(place.is_relative_to(folder) for place in around)

        try:
            return (
                cls._mine(real)
                and real.name.lstrip(".") == link.name.lstrip(".")
                and not outer(real)
                and not any((at / ".git").exists() for at in (real, *real.parents) if not outer(at))
            )
        except OSError:
            return False

    @classmethod
    def links_beyond(cls, keep: Sequence[Path] = (), home: Path | None = None) -> list[str]:
        """Names what links inside the data folders lead to outside them: a wipe leaves it.

        Not named: what is another account's, as the system's files are, and what lies in `keep`.
        """
        inside = [Path(os.path.realpath(folder)) for folder in cls.data_folders(home)]
        known = [*inside, *(Path(os.path.realpath(path)) for path in keep)]
        entries = (
            Path(at, name)
            for root in inside
            for at, folders, files in os.walk(root)
            for name in (*folders, *files)
        )
        targets = {Path(os.path.realpath(path)) for path in entries if _is_link(path)}
        return sorted(
            str(real)
            for real in targets
            if cls._mine(real) and not any(real.is_relative_to(each) for each in known)
        )

    @staticmethod
    def _mine(path: Path) -> bool:
        """Tells whether something is there and the account's (Windows names no owner)."""
        try:
            owner = path.stat().st_uid
            return not hasattr(os, "getuid") or owner == os.getuid()
        except OSError:
            return False

    @classmethod
    def wipe_here(cls, home: Path | None = None, keep: Sequence[Path] = ()) -> bool:
        """Deletes this machine's Ragon data (runs on the removed node).

        A data folder that is a link goes with what it leads to, when that is Ragon's own; else
        both stay (`linked_elsewhere`).

        Args:
            home: The home folder (tests pass a mocked one); the user's own by default.
            keep: What a repeat of the wipe needs; it stays, and so does a link that leads to it.

        Returns:
            bool: True once nothing but `keep` remains in the Ragon data folders.
        """
        needed = cls._needed(keep)
        places = [(at, real, _is_link(at)) for at, real in cls._places(home)]
        roots = [real if linked else at for at, real, linked in places if real is not None]
        for root in roots:
            # One refusal does not stop the rest; what it left is seen below.
            with contextlib.suppress(OSError):
                cls._delete(root, needed)
        # The links go last: while one is there, a repeat finds what it leads to.
        for at, real, linked in places:
            if not linked or real is None or any(path.is_relative_to(real) for path in needed):
                continue
            if not any(True for _ in cls._left(real, needed)):
                at.unlink(missing_ok=True)
        # Every folder is looked at again: a program may have written in one after its turn.
        left = any(True for root in roots for _ in cls._left(root, needed))
        return not left and all(real is not None for _, real, _ in places)

    @classmethod
    def left_behind(cls, keep: Sequence[Path] = (), home: Path | None = None) -> list[Path]:
        """Lists what is in the data folders now, but for `keep`: after a wipe, what it left.

        A folder that cannot be looked into is listed itself. Not listed: a link that
        `linked_elsewhere` names.
        """
        needed = cls._needed(keep)
        roots = [real if _is_link(at) else at for at, real in cls._places(home) if real is not None]
        return sorted({path for root in roots for path in cls._left(root, needed)})

    @staticmethod
    def _needed(keep: Sequence[Path]) -> list[Path]:
        return [Path(os.path.realpath(path)) for path in keep if path.exists()]

    @classmethod
    def _left(cls, target: Path, needed: list[Path], top: bool = True) -> Iterator[Path]:
        """Yields what is at `target` and not `needed`: files, links and folders with nothing in them.

        Not so an empty folder at the `top`: the root of a disk, or a folder in one that is not the
        account's, stays. What cannot be read is yielded: nobody knows that it is gone.
        """
        real = Path(os.path.realpath(target))
        holds = any(path.is_relative_to(real) for path in needed)
        try:
            is_folder = stat.S_ISDIR(target.lstat().st_mode) and not _is_link(target)
            inside = sorted(target.iterdir()) if is_folder else []
        except (FileNotFoundError, NotADirectoryError):
            return
        except OSError:
            yield target
            return
        if real in needed or (holds and not is_folder):
            return
        for each in inside:
            yield from cls._left(each, needed, top=holds)
        if not inside and not (is_folder and (top or holds)):
            yield target

    @classmethod
    def _delete(cls, target: Path, needed: list[Path]) -> None:
        """Deletes all of `target` but what is `needed`, as far as the system lets it."""
        real = Path(os.path.realpath(target))
        holds = any(path.is_relative_to(real) for path in needed)
        if _is_link(target):
            if not holds:
                target.unlink()
        elif real in needed:
            return
        elif holds and target.is_dir():
            for each in sorted(target.iterdir()):
                with contextlib.suppress(OSError):
                    cls._delete(each, needed)
        elif target.is_file():
            target.unlink()
        elif target.exists():
            shutil.rmtree(target, ignore_errors=True)
