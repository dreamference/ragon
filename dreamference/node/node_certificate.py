"""The primary's half of the certificates: issue at pairing, renew before the end (FRONTDOOR R35, R39).

One function, `NodeCertificate.ensure`, gives a paired node its certificate and later renews it.
Pairing calls it, and so does the daily timer (cluster_certificate_timer.py) for every paired
node. It works over the pairing's SSH key, never over the link itself, so a certificate that has
run out can still be replaced.

A node that cannot get one stays paired: the reason is shown at pairing and by `ragon-admin node
certificates`, and the timer tries again.
"""

import json
import subprocess
import sys
import time
from collections.abc import Sequence
from typing import Any, Final

from cryptography import x509

from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.cluster_tls import (
    DAY_S,
    NODE_SUFFIX,
    PRIMARY_FILE,
    RENEW_DAYS,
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
# A renewal that still fails this close to the end is an alert, not only a line in a list.
ALERT_DAYS: Final[int] = 30
TOO_OLD: Final[str] = "it did not answer the certificate request (offline, or an older release)"
REMOVED: Final[str] = "it is being removed, or is not paired any more"
PENDING: Final[str] = "sent; the daily run confirms that the node holds it"
NODE_SAYS: Final[tuple[str, ...]] = ("🔒", "🔓", "⚠️")  # how a line for the person begins
NO_TIMER: Final[str] = (
    "The daily renewal of the certificates is not running; "
    "start it with: ragon-admin node certificates --renew"
)
# A node that takes longer counts as offline, so it does not hold up the others.
NODE_TIMEOUT_S: Final[int] = 60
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
        node_id = str(record["node"])
        not_after: float | None = None
        number: int | None = None
        try:
            # First: the node takes it as the word that its pairing is saved here, and removes the key
            # of a former primary (`NodeServe.end_former`), whatever this primary can sign.
            held = cls._read(record)
            trust = cls.ensure_primary()
            cls._keep_pairing(record, held.get(PAIRING_ID, ""))
            certificate = held["certificate"]
            fits = not replace and cls._fits(certificate, trust, node_id)
            fresh = "" if fits else held["request"]
            if fresh:
                certificate = cls._sign(node_id, fresh)
            if fresh or held["trust"] != trust:
                cls._send(record, certificate if fresh else "", trust)
            not_after, number = cls._end(certificate), cls._list_number(trust)
            problem = ""
        except FAILURES as error:
            problem = str(error) or type(error).__name__
        cls._note(node_id, not_after, number, problem)
        return problem

    @staticmethod
    def _sign(node_id: str, request: str) -> str:
        """Signs a certificate, unless the node is being removed: a removal revokes what exists."""
        with NodePairing.node_lock(node_id):
            if not NodePairing.is_member(node_id):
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
    def _keep_pairing(record: dict[str, Any], pairing: str) -> None:
        """Notes the pairing's id that the node has, when this machine's record has another.

        So it is after a pairing made while one of the two still had an earlier release.
        """
        node_id = str(record["node"])
        if not isinstance(pairing, str) or pairing == record.get(PAIRING_ID, ""):
            return
        with NodePairing.node_lock(node_id):
            if not NodePairing.is_member(node_id):
                return
            stored = json.loads(NodePairing.record_path(node_id).read_text())
            # Another id than the caller's record: paired again since the node was asked.
            if stored.get(PAIRING_ID, "") == record.get(PAIRING_ID, ""):
                NodePairing._save({**stored, PAIRING_ID: pairing})

    @classmethod
    def answer_request(cls, node_id: str, request: object) -> dict[str, str]:
        """Signs the request that came with a pairing the node itself asked for.

        Args:
            node_id: The node whose pairing was just confirmed.
            request: Its certificate request; an older node sends none.

        Returns:
            dict[str, str]: `certificate` and `trust`, or nothing when it could not be signed.
        """
        if not isinstance(request, str) or not cls.is_primary():
            return {}
        try:
            trust = cls.ensure_primary()
            certificate = cls._sign(node_id, request)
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
        """Forgets what was known of a removed node's certificate."""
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
        return leaf.not_valid_after_utc.timestamp() - time.time() > RENEW_DAYS * DAY_S

    @classmethod
    def signed(cls, record: dict[str, Any], purpose: str, digest: str) -> str:
        """Signs a request to a node, which `NodeCertificateReceiver.check_signed` checks there."""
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
            }
        )
        return token

    @classmethod
    def _install(
        cls, record: dict[str, Any], certificate: str, trust: str
    ) -> subprocess.CompletedProcess[str]:
        token = cls.signed(record, PURPOSE, NodeCertificateReceiver.digest(certificate, trust))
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
        answer = cls._install(record, certificate, trust)
        if answer.returncode != 0:
            raise ClusterTlsError((answer.stderr or "").strip()[-300:] or TOO_OLD)

    @classmethod
    def ensure_primary(cls, names: Sequence[str] | None = None) -> str:
        """Gives the primary its certificate when it has none that fits.

        It also names this machine's id, which a machine that joins at the door compares with the
        id that the primary says (`PrimaryTrust`).

        Args:
            names: The DNS names clients use at the door; None keeps those it has.

        Returns:
            str: The current trust: the authority's certificate and its revocation list.

        Raises:
            ClusterAuthorityError: When the authority could not sign.
            ClusterTlsError: When the certificate could not be read.
            OSError: When it could not be written.
        """
        trust = ClusterAuthority.ensure()
        cls._sign_primary(names, trust, replace=False)
        return trust

    @classmethod
    def _sign_primary(cls, names: Sequence[str] | None, trust: str, *, replace: bool) -> None:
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
                    and leaf.not_valid_after_utc.timestamp() - time.time() > RENEW_DAYS * DAY_S
                )
            except (ValueError, x509.ExtensionNotFound):
                good = False
        door = list(names or [name for name in held if not name.endswith(NODE_SUFFIX)])
        own = NodeIdentity.read()
        wanted = [*(door or DEFAULT_NAMES), *([ClusterTls.node_name(own)] if own else [])]
        if good and not replace and wanted == held:
            return
        key = NodeCertificateReceiver.new_key()
        signed = ClusterAuthority.sign_primary(wanted, NodeCertificateReceiver.request_for(key))
        ClusterTls.write(path, key + signed.encode("ascii"))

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
        from dreamference.node.old_way_nodes import OldWayNodes

        try:
            # Again here: an upgrade that was cut off may have marked none of them.
            OldWayNodes.mark()
            latest = NodeCertificateReceiver.parse_trust(cls.ensure_primary())[1]
            current = NodeCertificateReceiver.list_number(latest)
        except FAILURES as error:
            return [f"primary: {error}"]

        alerts = []
        for record in NodePairing.paired():
            if not NodePairing.is_member(str(record["node"])):
                continue  # removed since this run began, or its removal was cut off
            if OldWayNodes.waits(record):
                continue
            before = cls._noted(str(record["node"]))
            problem = cls.ensure(record, replace=replace)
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
            "problem": "none issued yet",
        }
        try:
            found = json.loads((ClusterTls.directory() / NODES_DIR / f"{node_id}.json").read_text())
            end, number = found["not_after"], found["list_number"]
            return {
                "node": node_id,
                "not_after": None if end is None else float(end),
                "list_number": None if number is None else int(number),
                "problem": str(found["problem"]),
            }
        except (OSError, ValueError, KeyError, TypeError):
            return empty

    @classmethod
    def _note(cls, node_id: str, not_after: float | None, number: int | None, problem: str) -> None:
        if not NODE_ID.fullmatch(node_id) or not NodePairing.is_member(node_id):
            return
        # A failed renewal does not end the certificate the node still holds, or may hold.
        before = cls._noted(node_id)
        if problem and before["problem"] == PENDING:
            problem = PENDING
        row: NodeCertificateRecord = {
            "node": node_id,
            "not_after": before["not_after"] if not_after is None else not_after,
            "list_number": before["list_number"] if number is None else number,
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
        out = []
        for row in ClusterTls.status():
            left = "" if row["days_left"] is None else f", {row['days_left']} days left"
            out.append(f"{row['role']}: {row['state']}{left}")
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
        sys.stdout.write("\n".join(cls.lines()) + "\n")
        for problem in problems:
            sys.stderr.write(f"❌ {problem}\n")
        return int(bool(problems))
