"""The primary's half of the certificates: issue at pairing, renew before the end (FRONTDOOR R35, R39).

One function, `NodeCertificate.ensure`, gives a paired node its certificate and later renews it.
Pairing calls it, and so does the daily timer (cluster_certificate_timer.py) for every paired
node. It works over the pairing's SSH key, never over the link itself, so a certificate that has
run out can still be replaced.

A node that cannot get one stays paired: the reason is shown at pairing and by `ragon-admin node
certificates`, and the timer tries again.
"""

import contextlib
import json
import queue
import subprocess
import sys
import threading
import time
from collections.abc import Iterator, Sequence
from typing import Any, Final

from cryptography import x509

from dreamference.config.file_lock import FileLock
from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.cluster_generations import ClusterGenerations
from dreamference.node.cluster_tls import (
    DAY_S,
    NODE_SUFFIX,
    PRIMARY_FILE,
    RENEW_DAYS,
    TRUST_FILE,
    ClusterTls,
    ClusterTlsError,
)
from dreamference.node.node_certificate_receiver import (
    INSTALL_OPERATION,
    PURPOSE,
    READ_OPERATION,
    NodeCertificateReceiver,
)
from dreamference.node.node_certificate_record import NodeCertificateRecord
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID, NodePairing
from dreamference.node.node_refusal import NodeRefusal
from dreamference.node.node_settings import PAIRING_ID, NodeSettings

# The name clients find the primary by until the door gives its own (FRONTDOOR R9, #1106).
DEFAULT_NAMES: Final[tuple[str, ...]] = ("ragon.local",)
NODES_DIR: Final[str] = "nodes"
TOKEN_S: Final[int] = 600
# What the root helper gives a certificate, and never more than its authority has.
LEAF_DAYS: Final[int] = 825
REVOKED_KEY: Final[str] = "certificate was revoked; make a new key"  # the helper's words
CLOCK_SLACK_S: Final[int] = 3600
# A renewal that still fails this close to the end is an alert, not only a line in a list.
ALERT_DAYS: Final[int] = 30
TOO_OLD: Final[str] = "it did not answer the certificate request (offline, or an older release)"
REMOVED: Final[str] = "it is being removed, or is not paired any more"
ENDED: Final[str] = "its pairing ended while it was asked; nothing more was sent"
PENDING: Final[str] = "sent; the daily run confirms that the node holds it"
NODE_SAYS: Final[tuple[str, ...]] = ("🔒", "🔓", "⚠️")  # how a line for the person begins
NO_TIMER: Final[str] = (
    "The daily renewal of the certificates is not running; "
    "start it with: ragon-admin node certificates --renew"
)
# A node that takes longer counts as offline, so it does not hold up the others.
NODE_TIMEOUT_S: Final[int] = 60
# How many nodes are asked at once: some that hang do not hold up the others.
ASKED_AT_ONCE: Final[int] = 8
# A node that was just paired may not answer the first request (a Windows node was seen not to):
# right after the pairing it is asked again after each of these pauses, in seconds.
RETRY_AFTER_PAIRING_S: Final[tuple[int, ...]] = (10, 30, 60)
FAILURES: Final = (ClusterAuthorityError, ClusterTlsError, OSError, ValueError)


class NodeCertificate:
    """Issues, renews and lists the certificates of the paired nodes and of the primary."""

    @staticmethod
    def is_primary() -> bool:
        """Tells whether this machine is a primary; only a primary has an authority."""
        return NodeSettings.auth_primary() and not NodeSettings.pinned_primary()

    @classmethod
    def prepare(cls) -> str:
        """Starts the daily renewal; called before a pairing is saved.

        From then on a node that did not get its certificate, for whatever reason, gets it later.

        Returns:
            str: Empty, or what the person who pairs has to be told: the renewal does not run.
        """
        if not cls.is_primary():
            return ""
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
        from dreamference.node.old_way_nodes import OldWayNodes

        # The renewal gives a certificate to every node that has none, so first of all the ones
        # that an older release paired are set aside.
        OldWayNodes.mark()
        if ClusterCertificateTimer.install():
            return ""
        sys.stderr.write(f"⚠️  {NO_TIMER}\n")
        return NO_TIMER

    @classmethod
    def after_pairing(cls, record: dict[str, Any], *, fresh: bool = True) -> None:
        """Gives a paired node its certificate, and says so when it could not.

        Args:
            record: The node's pairing record.
            fresh: The pairing was just made, so a first try that fails is repeated. A pairing
                that was there before is tried once.
        """
        if not cls.is_primary():
            return
        problem = cls.ensure(record)
        for pause in RETRY_AFTER_PAIRING_S if fresh else ():
            if not problem:
                break
            sys.stdout.write(
                f"Asking {record['name']} for its cluster certificate again in {pause} s.\n"
            )
            sys.stdout.flush()
            time.sleep(pause)
            problem = cls.ensure(record)
        if problem:
            retried = "was asked again a few times and is" if fresh else "is"
            sys.stdout.write(
                f"⚠️  {record['name']} is paired but has no cluster certificate: {problem}\n"
                f"   It {retried} tried again every day; now: ragon-admin node certificates --renew\n"
            )
        else:
            sys.stdout.write(f"🔒 {record['name']} has its cluster certificate.\n")

    @classmethod
    def ensure(cls, record: dict[str, Any], *, replace: bool = False) -> str:
        """Gives a paired node a certificate when it has none that fits, and the current trust.

        Args:
            record: The node's pairing record.
            replace: Sign a new one even when the one it has fits.

        Returns:
            str: Empty when the node now holds both, else why it does not.
        """
        with cls._one_at_a_time(str(record["node"])):
            return cls._ensure(record, replace=replace)

    @staticmethod
    @contextlib.contextmanager
    def _one_at_a_time(node_id: str) -> Iterator[None]:
        """The door and the timer may ask one node at once, and it keeps one pending key."""
        path = ClusterTls.directory() / NODES_DIR / f"{node_id}.lock"
        with contextlib.ExitStack() as held:
            with contextlib.suppress(OSError):  # Without the lock the node is asked all the same.
                path.parent.mkdir(parents=True, exist_ok=True)
                lock = held.enter_context(path.open("a+b"))
                FileLock.lock(lock)
            yield

    @classmethod
    def _ensure(cls, record: dict[str, Any], *, replace: bool) -> str:
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer

        node_id = str(record["node"])
        not_after: float | None = None
        sent: tuple[int, str] | None = None
        try:
            # First: the node takes it as the word that its pairing is saved here, and removes the key
            # of a former primary (`NodeServe.end_former`), whatever this primary can sign.
            held = cls._read(record)
            trust = cls.ensure_primary()
            record = cls._keep_pairing(record, held.get(PAIRING_ID, ""))
            certificate = held["certificate"]
            fits = not replace and cls._fits(certificate, trust, node_id)
            clock = ClusterCertificateTimer.clock()
            if clock and not fits and not replace:
                raise ClusterTlsError(clock)
            fresh = "" if fits else held["request"]
            if fresh:
                certificate = cls._sign_asked(record, fresh)
            if fresh or held["trust"] != trust:
                cls._send(record, certificate if fresh else "", trust)
            not_after = cls._end(certificate)
            sent = cls._list_number(trust), NodeCertificateReceiver.digest("", trust)
            problem = ""
        except FAILURES as error:
            problem = str(error) or type(error).__name__
        with NodePairing.node_lock(node_id):
            if cls._still_paired(record):  # Else the row is of another pairing by now.
                cls._note(node_id, not_after, sent, problem)
        return problem

    @classmethod
    def _sign_asked(cls, record: dict[str, Any], request: str) -> str:
        """Signs what the node asks for; with a new key when the one it has was revoked.

        That key was signed for an earlier pairing, and the node never got the answer, so it
        still asks with it. Told to let go of what it has, it makes another. Only a node that was
        added again comes here: `_sign` refuses any other one before the helper is asked.
        """
        try:
            return cls._sign(record, request)
        except ClusterAuthorityError as error:
            if REVOKED_KEY not in str(error):
                raise
        cls._send(record, "", "")
        return cls._sign(record, cls._read(record)["request"])

    @classmethod
    def _sign(cls, record: dict[str, Any], request: str) -> str:
        """Signs a certificate for this pairing of a node, unless it is being removed or has ended.

        A removal revokes what exists, so nothing may be signed after it.
        """
        node_id = str(record["node"])
        with NodePairing.node_lock(node_id):
            if not cls._still_paired(record):
                raise ClusterTlsError(REMOVED)
            return ClusterAuthority.sign_node(node_id, request)

    @classmethod
    def pairing_there(cls, record: dict[str, Any]) -> str:
        """Asks a node for the id of the pairing it has now; empty when it has none.

        Raises:
            ClusterTlsError: It did not answer.
        """
        return str(cls._read(record).get(PAIRING_ID, ""))

    @staticmethod
    def _still_paired(record: dict[str, Any]) -> bool:
        """Tells whether a record is still of the node's pairing; stable under its `node_lock`."""
        node_id = str(record["node"])
        stored = NodePairing.stored(node_id)
        return (
            stored is not None
            and NodePairing.is_member(node_id)
            and NodePairing.same_pairing(stored, record)
            and stored.get(PAIRING_ID, "") == record.get(PAIRING_ID, "")
        )

    @classmethod
    def _keep_pairing(cls, record: dict[str, Any], pairing: object) -> dict[str, Any]:
        """Notes the pairing's id that the node has, when this machine's record has another.

        So it is after a pairing made while one of the two still had an earlier release.

        Returns:
            dict[str, Any]: The record with that id; as it was when the node was paired again since.
        """
        node_id = str(record["node"])
        if not isinstance(pairing, str) or pairing == record.get(PAIRING_ID, ""):
            return record
        with NodePairing.node_lock(node_id):
            stored = NodePairing.stored(node_id)
            if stored is None or not cls._still_paired(record):
                return record
            NodePairing._save({**stored, PAIRING_ID: pairing})
        return {**record, PAIRING_ID: pairing}

    @classmethod
    def answer_request(cls, node_id: str, request: object) -> dict[str, str]:
        """Signs the request that came with a pairing the node itself asked for.

        Args:
            node_id: The node whose pairing was just confirmed.
            request: Its certificate request; an older node sends none.

        Returns:
            dict[str, str]: `certificate` and `trust`, or nothing when it could not be signed.
        """
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer

        if not isinstance(request, str) or not cls.is_primary():
            return {}
        record = NodePairing.stored(node_id)
        try:
            trust = cls.ensure_primary()
            if clock := ClusterCertificateTimer.clock():
                raise ClusterTlsError(clock)
            certificate = cls._sign(record or {"node": node_id}, request)
            # The answer may be lost, so nothing is claimed until the node itself shows it.
            cls._note(node_id, None, None, PENDING)
        except FAILURES as error:
            cls._note(node_id, None, None, str(error))
            return {}
        return {"certificate": certificate, "trust": trust}

    @classmethod
    def withdraw(cls, record: dict[str, Any]) -> bool:
        """Has a node that is being detached delete its certificate, which closes its port.

        Before `unpair`: afterwards the node takes no request from here.

        Returns:
            bool: False when the node may hold a certificate still.
        """
        if not cls.is_primary():
            return True
        try:
            answer = cls._install(record, "", "")
        except FAILURES:
            return False
        # A release that does not know the request has never installed a certificate.
        return answer.returncode == 0 or NodeRefusal.answered(answer.returncode, answer.stderr)

    @classmethod
    def revoke(cls, node_id: str) -> None:
        """Revokes every certificate of a node that is being removed; the caller holds its lock.

        Only the authority knows whether there is one. The note here may be missing.

        Raises:
            ClusterAuthorityError: The authority did not confirm that none is valid any more.
        """
        ClusterAuthority.revoke_node(node_id)

    @classmethod
    def forget(cls, node_id: str) -> None:
        """Forgets what was known of a removed node's certificate.

        Its lock stays: with another file a new pairing would not wait for who still holds it.
        """
        (ClusterTls.directory() / NODES_DIR / f"{node_id}.json").unlink(missing_ok=True)

    @staticmethod
    def _read(record: dict[str, Any]) -> dict[str, str]:
        answer = NodePairing.run(record, READ_OPERATION, timeout=NODE_TIMEOUT_S)
        try:
            held = json.loads(answer.stdout) if answer.returncode == 0 else None
        except (TypeError, ValueError):
            held = None
        if not isinstance(held, dict) or not all(
            isinstance(held.get(name), str) for name in ("request", "certificate", "trust")
        ):
            raise ClusterTlsError(TOO_OLD)
        return held

    @staticmethod
    def _list_number(trust: str) -> int:
        return NodeCertificateReceiver.list_number(NodeCertificateReceiver.parse_trust(trust)[1])

    @staticmethod
    def _end(certificate: str) -> float:
        leaf = x509.load_pem_x509_certificate(certificate.encode("ascii"))
        return leaf.not_valid_after_utc.timestamp()

    @classmethod
    def _fits(cls, certificate: str, trust: str, node_id: str) -> bool:
        try:
            leaf = NodeCertificateReceiver.check(certificate, trust, node_id)
        except ClusterTlsError:
            return False
        return not cls._due(leaf, NodeCertificateReceiver.parse_trust(trust)[0])

    @classmethod
    def _due(cls, leaf: x509.Certificate, authority: x509.Certificate) -> bool:
        """Tells whether a certificate of this authority has to be replaced, by its dates."""
        return leaf.not_valid_before_utc.timestamp() > time.time() or cls._ends_soon(
            leaf.not_valid_after_utc.timestamp(), authority
        )

    @staticmethod
    def _ends_soon(end: float, authority: x509.Certificate) -> bool:
        """Tells whether an end is near, and a new certificate would last longer."""
        now = time.time()
        if end - now > RENEW_DAYS * DAY_S:
            return False
        return min(now + LEAF_DAYS * DAY_S, authority.not_valid_after_utc.timestamp()) > end

    @classmethod
    def signed(cls, record: dict[str, Any], purpose: str, digest: str, **bound: str) -> str:
        """Signs a request to a node, which `NodeCertificateReceiver.check_signed` checks there.

        Args:
            record: The node's pairing record.
            purpose: What the request is for.
            digest: The digest of what else goes with it.
            bound: The id of the pairing it is for, when only that one may take it.
        """
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        signer = NodeAdminRuntime.signer()
        token: str = signer.sign(
            {
                "iss": signer.issuer,
                "purpose": purpose,
                "primary": NodeIdentity.read(),
                "node": record["node"],
                "digest": digest,
                "exp": int(time.time()) + TOKEN_S,
                **bound,
            }
        )
        return token

    @classmethod
    def _install(
        cls, record: dict[str, Any], certificate: str, trust: str, **bound: str
    ) -> subprocess.CompletedProcess[str]:
        digest = NodeCertificateReceiver.digest(certificate, trust)
        token = cls.signed(record, PURPOSE, digest, **bound)
        body = json.dumps({"token": token, "certificate": certificate, "trust": trust})
        answer = NodePairing.run(
            record, INSTALL_OPERATION, input_text=body + "\n", timeout=NODE_TIMEOUT_S
        )
        if answer.returncode == 0:
            # What changed there (R58) is said here too, where the person is.
            for line in (answer.stderr or "").splitlines():
                if line.startswith(NODE_SAYS) and line.isprintable():
                    sys.stderr.write(f"{record['name']}: {line}\n")
        return answer

    @classmethod
    def _send(cls, record: dict[str, Any], certificate: str, trust: str) -> None:
        """Sends a node what was made for this pairing of it, unless that one ended meanwhile.

        The pairing is locked from that check until the send is done. So a removal on this machine
        waits for it, as long as finding the node and `NODE_TIMEOUT_S` take, or it was first and
        nothing is sent.

        Raises:
            ClusterTlsError: The pairing ended, or the node did not take it.
        """
        with NodePairing.node_lock(str(record["node"])):
            if not cls._still_paired(record):
                raise ClusterTlsError(ENDED)
            bound = {PAIRING_ID: str(record.get(PAIRING_ID, ""))}
            answer = cls._install(record, certificate, trust, **bound)
        if answer.returncode != 0:
            raise ClusterTlsError((answer.stderr or "").strip()[-300:] or TOO_OLD)

    @classmethod
    def ensure_primary(cls, names: Sequence[str] | None = None) -> str:
        """Gives the primary its certificate when it has none that fits.

        It also names this machine's id, which a machine that joins at the door compares with the
        id that the primary says (`PrimaryTrust`).

        A clock that is behind renews nothing: the last pair that works and the trust stay, and
        the root helper, which would renew its own, is not asked (CR-14).

        Args:
            names: The DNS names clients use at the door; None keeps those it has.

        Returns:
            str: The current trust: the authority's certificate and its revocation list.

        Raises:
            ClusterAuthorityError: When the authority could not sign.
            ClusterTlsError: When the certificate could not be read, or when there is none and the
                clock is behind.
            OSError: When it could not be written.
        """
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer

        folder = ClusterTls.directory()
        clock = ClusterCertificateTimer.look()
        ClusterGenerations.recover(folder)
        if clock:
            if not all((folder / name).is_file() for name in (PRIMARY_FILE, TRUST_FILE)):
                raise ClusterTlsError(clock)
            return (folder / TRUST_FILE).read_text(encoding="ascii")
        trust = ClusterAuthority.ensure()
        ClusterCertificateTimer.keep_warning(getattr(trust, "warning", ""))
        cls._sign_primary(names, trust, replace=False)
        return trust

    @classmethod
    def _sign_primary(cls, names: Sequence[str] | None, trust: str, *, replace: bool) -> None:
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer

        with ClusterCertificateTimer.locked():
            cls._sign_primary_locked(names, trust, replace=replace)

    @classmethod
    def _sign_primary_locked(
        cls, names: Sequence[str] | None, trust: str, *, replace: bool
    ) -> None:
        path = ClusterTls.directory() / PRIMARY_FILE
        authority, revoked = NodeCertificateReceiver.parse_trust(trust)
        held: list[str] = []
        good = False
        if path.is_file():
            try:
                leaf = x509.load_pem_x509_certificate(path.read_bytes())
                alternatives = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName)
                held = alternatives.value.get_values_for_type(x509.DNSName)
                good = (
                    leaf.issuer == authority.subject
                    and revoked.get_revoked_certificate_by_serial_number(leaf.serial_number) is None
                    and not cls._due(leaf, authority)
                )
            except (ValueError, x509.ExtensionNotFound):
                good = False
        door = list(names or [name for name in held if not name.endswith(NODE_SUFFIX)])
        own = NodeIdentity.read()
        wanted = [*(door or DEFAULT_NAMES), *([ClusterTls.node_name(own)] if own else [])]
        if good and not replace and wanted == held:
            ClusterGenerations.publish(path.parent, trust)
            return
        key = NodeCertificateReceiver.new_key()
        signed = ClusterAuthority.sign_primary(wanted, NodeCertificateReceiver.request_for(key))
        ClusterGenerations.publish(path.parent, trust, PRIMARY_FILE, key + signed.encode("ascii"))

    @classmethod
    def replace_primary(cls, *, nodes_too: bool = False) -> list[str]:
        """Revokes the primary's certificate, makes a new one and tells every node.

        For a copied key. A node refuses the old certificate as soon as it has the new list; one
        that is offline gets it from the daily timer. The new certificate works at once with all.

        Args:
            nodes_too: Give every node a new certificate as well. A restored authority does not
                know those it signed after the backup, so it could not revoke them later.

        Returns:
            list[str]: What went wrong, as `renew_all`; with it each node that has not the new
            list yet, and so still accepts the old certificate.
        """
        cls._sign_primary(None, ClusterAuthority.revoke_primary(), replace=True)
        return cls.renew_all(replace=nodes_too)

    @classmethod
    def renew_all(cls, *, replace: bool = False) -> list[str]:
        """Renews what is due, on the primary and on every paired node.

        Args:
            replace: Renew every node's certificate, due or not.

        Returns:
            list[str]: What needs a person: the authority or the primary's certificate failed, or
            a node could not be reached and its certificate ends within `ALERT_DAYS` or it is
            not known to have the latest revocations.
        """
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
        from dreamference.node.old_way_nodes import OldWayNodes

        try:
            # Again here: an upgrade that was cut off may have marked none of them.
            OldWayNodes.mark()
            latest = NodeCertificateReceiver.parse_trust(cls.ensure_primary())[1]
            current = NodeCertificateReceiver.list_number(latest)
        except FAILURES as error:
            return [f"primary: {error}"]

        clock = ClusterCertificateTimer.clock()
        alerts = [f"primary: {clock}"] if clock else []
        for record in NodePairing.paired():
            if not NodePairing.is_member(str(record["node"])):
                continue  # removed since this run began, or its removal was cut off
            if OldWayNodes.waits(record):
                continue
            before = cls._noted(str(record["node"]))
            problem = cls.ensure(record, replace=replace)
            if problem and problem == ClusterCertificateTimer.clock():
                continue  # said once, for all of them
            end, number = before["not_after"], before["list_number"]
            # No number: nothing shows that the node ever got a list. That matters only once
            # something was revoked; an older node that cannot answer yet is no alert before.
            missed = len(latest) > 0 if number is None else number < current
            if problem and missed:
                alerts.append(f"{record['name']}: it has not got the latest revocations: {problem}")
            elif problem and end is not None and end - time.time() < ALERT_DAYS * DAY_S:
                alerts.append(f"{record['name']}: {problem}")
        return alerts

    @classmethod
    def works(cls) -> bool:
        """Tells whether the primary's certificate and its authority are valid at this moment."""
        try:
            pair, trust, _ = ClusterTls.used(None, PRIMARY_FILE)
            authority = NodeCertificateReceiver.parse_trust(trust.read_text())[0]
            leaf = x509.load_pem_x509_certificate(pair.read_bytes())
        except (OSError, ValueError, ClusterTlsError):
            return False
        return ClusterTls.valid_now(authority, leaf)

    @classmethod
    def first_contact(cls) -> None:
        """Gives each node what it is owed, as soon as it answers; the door calls it after a look.

        A node that was off when the timer ran does not wait for the next day. One that is known
        to have everything is not asked, and one that was removed is not in the list.

        Raises:
            ClusterTlsError: When this machine's trust cannot be read; also `OSError`.
        """
        from dreamference.node.old_way_nodes import OldWayNodes

        if not cls.is_primary() or not (records := NodePairing.paired()):
            return
        trust = (ClusterTls.directory() / TRUST_FILE).read_text(encoding="ascii")
        authority = NodeCertificateReceiver.parse_trust(trust)[0]
        digest = NodeCertificateReceiver.digest("", trust)
        owed: queue.SimpleQueue[dict[str, Any]] = queue.SimpleQueue()
        for record in records:
            node_id = str(record["node"])
            if not NodePairing.is_member(node_id) or OldWayNodes.waits(record):
                continue
            noted = cls._noted(node_id)
            end = noted["not_after"]
            if (
                noted["problem"]
                or end is None
                or noted["trust"] != digest
                or cls._ends_soon(end, authority)
                # Signed by a clock that was ahead.
                or end - time.time() > LEAF_DAYS * DAY_S + CLOCK_SLACK_S
            ):
                owed.put(record)

        def ask() -> None:
            with contextlib.suppress(queue.Empty):
                while True:
                    cls.ensure(owed.get_nowait())

        # Not an executor: the program would wait for its threads, and so for a node, at its end.
        asking = [
            threading.Thread(target=ask, daemon=True)
            for _ in range(min(ASKED_AT_ONCE, owed.qsize()))
        ]
        for thread in asking:
            thread.start()
        for thread in asking:
            thread.join()

    @classmethod
    def nodes(cls) -> list[NodeCertificateRecord]:
        """Returns the last known state of each paired node's certificate, asking no node."""
        from dreamference.node.old_way_nodes import WAITS, OldWayNodes

        found = []
        for record in NodePairing.paired():
            row = cls._noted(str(record["node"]))
            if OldWayNodes.waits(record):
                row["problem"] = WAITS.format(name=record["name"])
            found.append(row)
        return found

    @classmethod
    def _noted(cls, node_id: str) -> NodeCertificateRecord:
        empty: NodeCertificateRecord = {
            "node": node_id,
            "not_after": None,
            "list_number": None,
            "trust": "",
            "problem": "none issued yet",
        }
        try:
            found = json.loads((ClusterTls.directory() / NODES_DIR / f"{node_id}.json").read_text())
            end, number = found["not_after"], found["list_number"]
            return {
                "node": node_id,
                "not_after": None if end is None else float(end),
                "list_number": None if number is None else int(number),
                "trust": str(found.get("trust", "")),  # An older release did not write it.
                "problem": str(found["problem"]),
            }
        except (OSError, ValueError, KeyError, TypeError):
            return empty

    @classmethod
    def _note(
        cls, node_id: str, not_after: float | None, sent: tuple[int, str] | None, problem: str
    ) -> None:
        if not NODE_ID.fullmatch(node_id) or not NodePairing.is_member(node_id):
            return
        # A failed renewal does not end the certificate the node still holds, or may hold.
        before = cls._noted(node_id)
        if problem and before["problem"] == PENDING:
            problem = PENDING
        number, digest = sent or (before["list_number"], before["trust"])
        row: NodeCertificateRecord = {
            "node": node_id,
            "not_after": before["not_after"] if not_after is None else not_after,
            "list_number": number,
            "trust": digest,
            "problem": problem,
        }
        path = ClusterTls.directory() / NODES_DIR / f"{node_id}.json"
        try:
            ClusterTls.write(path, (json.dumps(row) + "\n").encode())
        except OSError as error:
            sys.stderr.write(f"Could not note the certificate of {node_id}: {error}\n")

    @classmethod
    def lines(cls) -> list[str]:
        """Returns `ragon-admin node certificates`: this machine's certificates, then the nodes'."""
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer

        out = []
        for row in ClusterTls.status():
            left = "" if row["days_left"] is None else f", {row['days_left']} days left"
            out.append(f"{row['role']}: {row['state']}{left}")
        if cls.is_primary():
            said = (ClusterCertificateTimer.clock(), ClusterCertificateTimer.warning())
            out.extend(f"⚠️  {text}" for text in said if text)
        for node in cls.nodes():
            end = node["not_after"]
            state = (
                "no certificate"
                if end is None
                else "expired"
                if end <= time.time()
                else f"{int((end - time.time()) // DAY_S)} days left"
            )
            out.append(
                f"node {node['node']}: {state}" + (f" ({node['problem']})" * bool(node["problem"]))
            )
        return out

    @classmethod
    def run(cls, *, renew: bool, replace_primary: bool) -> int:
        """Carries out `ragon-admin node certificates`.

        Returns:
            int: 0, or 1 when something needs a person (the timer's alert unit then says so).
        """
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer

        problems: list[str] = []
        if (renew or replace_primary) and not cls.is_primary():
            # The daily run of a primary that became a node: nothing is left to renew here.
            # Only when it follows another one: a role file that cannot be read stops nothing.
            if renew and NodeSettings.pinned_primary() and ClusterCertificateTimer.remove():
                sys.stdout.write("This machine is no longer a primary: the renewal is stopped.\n")
            else:
                problems = ["only a primary issues certificates"]
        elif renew or replace_primary:
            try:
                problems = cls.replace_primary() if replace_primary else cls.renew_all()
            except FAILURES as error:
                problems = [f"primary: {error}"]
            if not ClusterCertificateTimer.install():
                problems.append("the daily renewal timer could not be started")
            if warning := ClusterCertificateTimer.warning_today():
                sys.stderr.write(f"⚠️  {warning}\n")
        sys.stdout.write("\n".join(cls.lines()) + "\n")
        for problem in problems:
            sys.stderr.write(f"❌ {problem}\n")
        return int(bool(problems))
