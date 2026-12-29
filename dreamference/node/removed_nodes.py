"""The nodes whose removal is not finished yet (FRONTDOOR R44).

A node is removed at once, also one that is off or lost. What is still open is kept in
`nodes/removed/`, with what the primary needs to reach the node, its pairing record and its pinned
host key. The steps, in their order: `list`, the other nodes get the new revocation list; `row`, the
gate loses the node; `node`, the node confirms that it deleted the cluster's secrets. Each is struck
out when it is done, and `ragon-admin node check` resumes the others every minute. When the node
confirmed, its step becomes `pin`: this machine forgets its host key, and asks it nothing more. Before
that each other account of the node that may have this machine's key has to drop it (`KeyAccounts`).

The entry is written before the certificate is revoked and before the pairing record goes, so a
removal that is cut off anywhere is known. As long as it exists the node gets no certificate
(`NodePairing.is_member`); a new pairing ends it (`NodePairing.publish`).
"""

import contextlib
import json
import shlex
import subprocess
import time
import uuid
from functools import partial
from pathlib import Path
from typing import Any, Final

from dreamference.node.cluster_tls import MAC_SERVICE_DIRECTORY, ClusterTls
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.key_accounts import NODE, PIN, STEPS, KeyAccounts
from dreamference.node.node_certificate import FAILURES, NODE_TIMEOUT_S, NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_leave import LEAVE_PURPOSE, OTHER_PAIRING
from dreamference.node.node_pairing import (
    KEY_COMMENT,
    PIN_IN_USE,
    SSH_FAILED,
    UNPAIRED,
    NodePairing,
)
from dreamference.node.node_refusal import NodeRefusal
from dreamference.node.node_settings import PAIRING_ID

LEAVE_OPERATION: Final[str] = "cluster-leave"
UNPAIR_OPERATION: Final[str] = "unpair"
LIST: Final[str] = "list"
ROW: Final[str] = "row"
REMOVAL: Final[str] = "removal"  # one removal of a node, of all it ever had
# How long the other nodes may take for the new list; the daily run repeats it to those that miss it.
SEND_S: Final[float] = 30.0
# How long a pairing may take. Until then an open removal waits for it.
PAIRING_S: Final[float] = 600.0
REASON: Final[str] = "why"
READ: Final[str] = "read"  # a person has the reason; it goes with the last step
REMOVED_AT: Final[str] = "removed_at"
MAX_REASON: Final[int] = 200
LEFT: Final[str] = "left"  # what a node prints once it has left (`NodeLeave.serve`)
NOT_REACHED: Final[str] = "it did not answer"
NO_REASON: Final[str] = "it did not say why"
NOT_ASKED: Final[str] = "it was not asked yet"
KEY_LEFT: Final[str] = (
    f"to delete it, take the line that ends in {KEY_COMMENT} out of ~/.ssh/authorized_keys there"
)
PAIRED_NOW: Final[str] = "a pairing with it has begun, so it was not asked"
NOT_CONFIRMED: Final[str] = "has not confirmed that it deleted the cluster's secrets"
PIN_LATER: Final[str] = (
    "this machine still has its host key; `ragon-admin node check` tries again to forget it"
)
PIN_HELD: Final[str] = (
    "a pairing with it has begun and may need its host key; try again in 10 minutes"
)
KEY_REFUSED: Final[str] = (
    "it takes no request from this primary any more: it may have left already, and its answer "
    "was lost, or it was set up again; this machine cannot check which"
)
STILL_CERTIFIED: Final[str] = "it did not confirm that its certificate is deleted"
CANNOT: Final[str] = (
    "its release cannot delete the cluster's secrets by itself. On it, delete node.pem, node.key and "
    "trust.pem in ~/.local/share/dreamference/cluster-tls and ~/.config/dreamference/service-key. On a "
    f"Mac whose node runs as a service, the three files are in {MAC_SERVICE_DIRECTORY}, or under the "
    "--state-dir it was installed with; delete them there with sudo"
)


class RemovedNodes:
    """Keeps the open removals and finishes them."""

    @classmethod
    def path(cls, node_id: str) -> Path:
        """Returns where a removed node is kept.

        Raises:
            ValueError: It is no node id.
        """
        return NodePairing.removal_path(node_id)

    @classmethod
    def all(cls) -> list[dict[str, Any]]:
        """Returns the entries, by name: the open removals, and those with a text to read."""
        found = []
        for path in NodePairing.removal_path("any").parent.glob("*.json"):
            try:
                record = json.loads(path.read_text(encoding="utf-8"))
                if cls.path(record["node"]) == path:
                    found.append({**record, "name": str(record.get("name") or record["node"])})
            except (OSError, ValueError, KeyError, TypeError):
                continue
        return sorted(found, key=lambda record: record["name"])

    @classmethod
    def waiting(cls) -> list[dict[str, Any]]:
        """Returns the removals with open steps, which go on by themselves.

        One that was cut off while the node still had its pairing record is not among them: some of
        its keys may be valid still, and only `node remove` revokes those.
        """
        return [
            each
            for each in cls.all()
            if (each[STEPS] or KeyAccounts.others(each)) and not cls._still_paired(each)
        ]

    @staticmethod
    def _still_paired(removal: dict[str, Any]) -> bool:
        return NodePairing.record_path(removal["node"]).is_file()

    @classmethod
    def fitting(cls, name: str) -> list[dict[str, Any]]:
        """Finds every removed node with this id or name: two hosts may report one name (#2181).

        Args:
            name: A name or an id. An id is one node's, whatever the others are called.

        Returns:
            list[dict[str, Any]]: Their removals. Only the one of a list of one may be used.
        """
        wanted = name.strip().lower()
        found = [each for each in cls.all() if not cls._still_paired(each)]
        by_id = [each for each in found if each["node"].lower() == wanted]
        return by_id or [each for each in found if each["name"].lower() == wanted]

    @classmethod
    def begin(cls, record: dict[str, Any], *, ask_node: bool) -> dict[str, Any]:
        """Opens a removal and revokes the node's certificates.

        Args:
            record: The node's pairing record.
            ask_node: The node has to delete the cluster's secrets.

        Returns:
            dict[str, Any]: The removal.

        Raises:
            ClusterAuthorityError: They could not be revoked; nothing has changed.
            OSError: As before.
        """
        node_id = str(record["node"])
        steps = [LIST, ROW, *([NODE] if ask_node else [])]
        removal = {**record, REMOVAL: uuid.uuid4().hex, REMOVED_AT: int(time.time()), STEPS: steps}
        removal[REASON] = ""
        removal.pop("wipe_token", None)  # it would delete the owner's sessions too
        with NodePairing.node_lock(node_id):
            cut_off = cls.path(node_id).is_file()  # after its revocation, maybe
            cls._write(removal)
            try:
                NodeCertificate.revoke(node_id)
            except FAILURES:
                if not cut_off:
                    cls.path(node_id).unlink(missing_ok=True)
                raise
        return removal

    @classmethod
    def detach(cls, removal: dict[str, Any]) -> None:
        """Ends the pairing of a node whose keys are revoked, and the advisor stage set up with it.

        Raises:
            OSError: The stage does not stop, the record could not be removed, or it is of a new
                pairing.
        """
        node_id = str(removal["node"])

        def still() -> None:
            if cls._stored(removal) is None:
                raise OSError("the node was paired again meanwhile")

        with NodePairing.stage_ended(removal, still):
            (NodePairing.nodes_dir() / "model-probe" / f"{node_id}.json").unlink(missing_ok=True)
            NodePairing.record_path(node_id).unlink(missing_ok=True)

    @classmethod
    def _write(cls, removal: dict[str, Any]) -> None:
        text = json.dumps(removal, indent=2) + "\n"
        ClusterTls.write(cls.path(removal["node"]), text.encode())

    @classmethod
    def _stored(cls, removal: dict[str, Any]) -> dict[str, Any] | None:
        """Returns the entry as it is now; None when this removal is over, or another one began."""
        try:
            found = json.loads(cls.path(removal["node"]).read_text(encoding="utf-8"))
        except FileNotFoundError:
            return None
        return found if found[REMOVAL] == removal[REMOVAL] else None

    @classmethod
    def _ours(cls, removal: dict[str, Any]) -> bool:
        """Whether this removal is still open and the node has no record; under `member_lock`."""
        return cls._stored(removal) is not None and not cls._still_paired(removal)

    @classmethod
    def close(cls, removal: dict[str, Any], step: str, remark: str = "") -> None:
        """Strikes out a step that is done; the last one ends the entry.

        Does nothing when the node was paired again: what is here is the new pairing's.

        Args:
            removal: The removal.
            step: The step.
            remark: What a person has to do on the node; the entry stays until it was read.

        Raises:
            OSError: Something could not be removed, or a pairing may need it; the step stays open.
            ValueError: The gate's list could not be read; as before.
        """
        node_id = str(removal["node"])
        with NodePairing.node_lock(node_id):
            stored = cls._stored(removal)
            if stored is None or step not in stored[STEPS]:
                return
            if step == PIN and KeyAccounts.others(stored):
                return  # they are asked over a connection that needs it
            if step == ROW:
                DoorNodeList.forget(node_id)
            if step == PIN:
                cls._drop_pin(stored)
            left = [each for each in stored[STEPS] if each != step]
            stored[STEPS] = [*left, PIN] if step == NODE else left
            stored[REASON] = remark if step == NODE else stored[REASON]
            cls._keep_or_end(stored)

    @classmethod
    def _keep_or_end(cls, stored: dict[str, Any]) -> None:
        unread = stored[REASON] and not stored.get(READ)
        if stored[STEPS] or KeyAccounts.others(stored) or unread:
            cls._write(stored)
            return
        NodeCertificate.forget(stored["node"])
        cls.path(stored["node"]).unlink(missing_ok=True)

    @classmethod
    def was_read(cls, removal: dict[str, Any]) -> None:
        """Notes that a person has the text; the entry ends with its last open step.

        Until then the text stays: `node remove` has to say it again, not that all is deleted.
        """
        node_id = removal["node"]
        with NodePairing.member_lock(node_id), NodePairing.node_lock(node_id):
            stored = cls._stored(removal) if cls._ours(removal) else None
            if stored is not None and NODE not in stored[STEPS]:
                cls._keep_or_end({**stored, READ: True})

    @classmethod
    def give_up(cls, removal: dict[str, Any]) -> None:
        """Ends a removal with the steps it has open.

        Raises:
            OSError: The host pin could not be removed, or a pairing may need it; the entry stays
                as it is.
        """
        node_id = removal["node"]
        with NodePairing.member_lock(node_id), NodePairing.node_lock(node_id):
            stored = cls._stored(removal) if cls._ours(removal) else None
            if stored is not None:
                if cls.unfinished_there(stored):
                    cls._drop_pin(stored)
                cls._keep_or_end({**KeyAccounts.given_up(stored), STEPS: [], REASON: ""})

    @classmethod
    def _drop_pin(cls, stored: dict[str, Any]) -> None:
        if cls._being_paired(stored):
            raise OSError(PIN_HELD)
        known_hosts = NodePairing.known_hosts()
        if known_hosts.exists():
            alias = NodePairing.host_alias(stored["node"])
            done = subprocess.run(
                ["ssh-keygen", "-q", "-R", alias, "-f", str(known_hosts)],
                capture_output=True,
                text=True,
                check=False,
            )
            if done.returncode != 0:
                raise OSError("Could not remove the node's host pin")

    @classmethod
    def spread(cls, removals: list[dict[str, Any]]) -> list[str]:
        """Sends the other nodes the new list where that is open, then takes the rows from the gate.

        Returns:
            list[str]: The names of the nodes that did not take the list.

        Raises:
            OSError: The gate's list could not be written; that step stays open.
            ValueError: As before.
        """
        from dreamference.node.node_pool_check import NodePoolCheck
        from dreamference.node.old_way_nodes import OldWayNodes

        missed: list[str] = []
        due = [each for each in removals if LIST in each[STEPS]]
        if due:
            # One that works the old way has no certificate and no list (FRONTDOOR R57).
            others = [
                each
                for each in NodePairing.paired()
                if NodePairing.is_member(each["node"]) and not OldWayNodes.waits(each)
            ]
            sent = NodePoolCheck.each(
                {each["node"]: partial(NodeCertificate.ensure, each) for each in others}, SEND_S
            )
            missed = [str(each["name"]) for each in others if sent.get(each["node"]) != ""]
        for removal in due:
            cls.close(removal, LIST)
        for removal in removals:
            if ROW in removal[STEPS]:
                cls._take_row(removal)
        return missed

    @classmethod
    def _take_row(cls, removal: dict[str, Any]) -> None:
        """Has the gate lose the node; while someone else is at it, that waits for the next check."""
        with (
            contextlib.suppress(BlockingIOError),
            NodePairing.member_lock(removal["node"], wait=False),
        ):
            if cls._ours(removal):
                cls.close(removal, ROW)

    @classmethod
    def tell(cls, removal: dict[str, Any], *, wait: bool = True) -> tuple[bool, str]:
        """Asks a removed node to delete the cluster's secrets.

        The node's `member_lock` is held here, not by the caller, who may give up on this work:
        nothing pairs the node before the last request to it has ended.

        Args:
            removal: Its removal.
            wait: Wait for a removal or a pairing of the node that goes on now. The minute check
                does not; its next run looks again.

        Returns:
            tuple[bool, str]: Whether it is done with, all its accounts too, and what a person should
            know: why it is not, or what is left to do by hand.
        """
        try:
            with NodePairing.member_lock(removal["node"], wait=wait):
                return cls._tell(removal)
        except BlockingIOError:
            return False, NOT_ASKED

    @classmethod
    def _tell(cls, removal: dict[str, Any]) -> tuple[bool, str]:
        if cls._still_paired(removal):
            return True, ""  # Paired again: what it has now is the new pairing's.
        try:
            stored = cls._stored(removal)
            if stored is None:
                # Paired again: what it has now is the new pairing's. Else the minute check ended
                # the entry since the caller read it, and what to do by hand is still to be said.
                again = NODE in removal[STEPS] or NodePairing.is_member(removal["node"])
                return True, "" if again else removal[REASON]
            left, remark = cls._ask_accounts(stored)
            if left and NODE in stored[STEPS]:
                cls.close(removal, NODE, remark)
        except FAILURES as error:
            left, remark = False, str(error) or type(error).__name__
        if not left:
            cls._note(removal, remark)
            return False, remark
        now = cls.now(removal)
        if now is not None and KeyAccounts.others(now):
            return False, remark
        try:
            cls.close(removal, PIN)
        except (OSError, ValueError):
            return True, "; ".join(filter(None, [remark, PIN_LATER]))
        return True, remark

    @classmethod
    def now(cls, removal: dict[str, Any]) -> dict[str, Any] | None:
        """Returns the entry of this removal as it is now; None once it is over or unreadable."""
        try:
            return cls._stored(removal)
        except (OSError, ValueError, KeyError):
            return None

    @classmethod
    def _ask_accounts(cls, removal: dict[str, Any]) -> tuple[bool, str]:
        """Asks each account that may have the key; returns whether the node left, as `_ask`."""
        if NODE not in removal[STEPS]:
            if not cls._pairing_again(removal):
                with NodePairing.others_asked(removal, NODE_TIMEOUT_S):
                    pass
            return True, removal[REASON]
        if cls._pairing_again(removal):
            return False, PAIRED_NOW
        with NodePairing.others_asked(removal, NODE_TIMEOUT_S):
            return cls._ask(removal)

    @classmethod
    def _ask(cls, removal: dict[str, Any]) -> tuple[bool, str]:
        answer = cls._ask_to_leave(removal)
        if OTHER_PAIRING in (answer.stderr or "") and cls._take_pairing(
            removal, NodeCertificate.pairing_there(removal)
        ):
            answer = cls._ask_to_leave(removal)
        if NodePairing.confirmed(answer, LEFT):
            return True, cls._left_there(removal, answer)
        if NodeRefusal.answered(answer.returncode, answer.stderr):
            # An older release, or a Mac or Windows node: it can only let go of this machine's key,
            # and takes no other request afterwards. So its certificate has to be gone first.
            if not NodeCertificate.withdraw(removal):
                return False, STILL_CERTIFIED
            if cls._pairing_again(removal):
                return False, PAIRED_NOW
            answer = NodePairing.run(removal, UNPAIR_OPERATION, timeout=NODE_TIMEOUT_S)
            if NodePairing.confirmed(answer, UNPAIRED):
                return True, "; ".join([CANNOT, *filter(None, [cls._left_there(removal, answer)])])
        lines = (answer.stderr or "").strip().splitlines()
        said = " ".join(lines[-1].split())[:MAX_REASON] if lines else ""
        # 255 and a signal are of the ssh here: nobody knows then what the node did.
        ended = 0 <= answer.returncode < SSH_FAILED
        why = said or (NO_REASON if ended else NOT_REACHED)
        return False, KEY_REFUSED if NodePairing.key_refused(answer) else why

    @staticmethod
    def _left_there(removal: dict[str, Any], answer: subprocess.CompletedProcess[str]) -> str:
        """What is left to do by hand on a node that left, as a part of a sentence."""
        said = NodePairing.left_over_there(str(removal["name"]), answer).removesuffix(".")
        return said[:1].lower() + said[1:]

    @staticmethod
    def _ask_to_leave(removal: dict[str, Any]) -> subprocess.CompletedProcess[str]:
        pairing = str(removal.get(PAIRING_ID, ""))
        token = NodeCertificate.signed(
            removal, LEAVE_PURPOSE, NodeCertificateReceiver.digest(pairing, "")
        )
        body = json.dumps({"token": token, PAIRING_ID: pairing})
        return NodePairing.run(
            removal, LEAVE_OPERATION, input_text=body + "\n", timeout=NODE_TIMEOUT_S
        )

    @classmethod
    def _take_pairing(cls, removal: dict[str, Any], pairing: str) -> bool:
        """Notes the pairing's id that the node has, unless a new pairing began meanwhile.

        The two differ after a pairing with an earlier release on one side, or one that failed.
        """
        with NodePairing.node_lock(removal["node"]):
            stored = cls._stored(removal)
            if stored is None or cls._being_paired(stored):
                return False
            cls._write({**stored, PAIRING_ID: pairing})
        removal[PAIRING_ID] = pairing
        return True

    @classmethod
    def _pairing_again(cls, removal: dict[str, Any]) -> bool:
        stored = cls._stored(removal)
        return stored is None or cls._being_paired(stored)

    @staticmethod
    def _being_paired(stored: dict[str, Any]) -> bool:
        return 0 <= time.time() - stored.get(PIN_IN_USE, 0) < PAIRING_S

    @staticmethod
    def unfinished_there(removal: dict[str, Any]) -> bool:
        """Tells whether an account has not confirmed yet, or this machine still has the host key."""
        steps = removal[STEPS]
        return NODE in steps or PIN in steps or bool(KeyAccounts.others(removal))

    @classmethod
    def lines(cls) -> list[str]:
        """Returns a line for each removal that is not finished, or left something to do."""
        return [f"{each['name']}: {cls._line(each)}" for each in cls.all()]

    @classmethod
    def _line(cls, removal: dict[str, Any]) -> str:
        if cls._still_paired(removal):
            command = f"ragon-admin node remove {shlex.quote(removal['node'])}"
            return f"its removal was cut off. To finish it: {command}"
        accounts = NodePairing.accounts_said(removal, removal)
        if NODE in removal[STEPS] or accounts:
            asking = NODE in removal[STEPS]
            own = f"it {NOT_CONFIRMED} ({removal[REASON] or NOT_ASKED})" if asking else ""
            by_hand = "" if asking or removal.get(READ) else removal[REASON]
            return (
                f"removed, but {'; '.join(filter(None, [own, by_hand, *accounts]))}. "
                "`ragon-admin node check` asks it again. "
                f"If it is gone for good: {cls.give_up_command(removal)}"
            )
        if removal[REASON] and not removal.get(READ):
            done = cls.give_up_command(removal)
            return f"removed, but {removal[REASON]}. To clear this line afterwards: {done}"
        return "removed; `ragon-admin node check` does the rest on this machine"

    @staticmethod
    def give_up_command(removal: dict[str, Any]) -> str:
        """Returns the command that ends a removal; by id, for a name may be another node's now."""
        return f"ragon-admin node remove {shlex.quote(removal['node'])} --local-only"

    @classmethod
    def _note(cls, removal: dict[str, Any], why: str) -> None:
        with NodePairing.node_lock(removal["node"]):
            stored = cls._stored(removal)
            if stored is not None and stored[REASON] != why:
                cls._write({**stored, REASON: why})
