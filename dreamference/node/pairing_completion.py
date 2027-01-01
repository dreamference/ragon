"""Secondary installer adapter for completing an approved pairing request."""

import json
import logging
import os
import tempfile
from collections.abc import Callable, Mapping
from http import HTTPStatus
from pathlib import Path
from typing import Final

from dreamference.config.file_lock import FileLock
from dreamference.node.cluster_tls import ClusterTlsError
from dreamference.node.join_transport import (
    CERTIFICATE_REQUEST,
    PAIRING_APPROVED,
    PAIRING_COMPLETE_PATH,
    PAIRING_COMPLETED,
    PAIRING_PREPARE_PATH,
    SERVICE_KEY,
    SERVICE_KEY_RETRY,
    SERVICE_KEY_WANTED,
)
from dreamference.node.node_admin_runtime import PIN_COMMENT, NodeAdminRuntime
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import MIN_KEY_FIELDS, NODE_ID, PAIRING_PROBE_PREFIX
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings
from dreamference.node.pairing_proof import PairingProof
from dreamference.node.secondary_pairing_record import SecondaryPairingRecord
from dreamference.node.service_key import ServiceKey

LOG: Final[logging.Logger] = logging.getLogger(__name__)

# Bound to the same authenticated primary HTTPS connection used for submission and status.
Post = Callable[[str, Mapping[str, str]], tuple[int, Mapping[str, object]]]
REQUEST_FIELDS: Final = ("id", "receipt", "node_id", "public_key", "primary_id")
COMPLETION_FIELDS: Final = (*REQUEST_FIELDS, "host_key", "ssh_user")
PROBE_TAG: Final = "probe_tag"
TERMINAL_REFUSALS: Final = (HTTPStatus.BAD_REQUEST, HTTPStatus.NOT_FOUND)


class PairingCompletion:
    """Installs the primary's locked key and finishes membership through the installer transport."""

    def __init__(self, primary_id: str, post: Post) -> None:
        """Binds the verified primary identity and the installer's authenticated POST adapter."""
        self.primary_id = primary_id
        self.post = post
        # The primary has the membership, and its key is not here: only a new request pairs.
        self.key_gone = False
        # The service key that this run brought, and whether it still has to be put in use.
        self._service_key = ""
        self._key_waits = False

    def complete(
        self,
        *,
        request_id: str,
        receipt: str,
        public_key: str,
        host_key: str,
        ssh_user: str,
        overlay_name: str | None = None,
    ) -> bool:
        """Completes membership after approval, reusing the original request's receipt.

        Args:
            request_id: The id returned by the primary at request submission.
            receipt: The private receipt generated for the original request.
            public_key: The public key originally submitted by this secondary's request.
            host_key: The Ed25519 host public key from this secondary's SSH listener.
            ssh_user: The local node account whose SSH authorization file is being installed.
            overlay_name: The secondary's overlay DNS name when LAN discovery cannot reach it.

        Returns:
            Whether the primary verified the restricted connection and the secondary follows it.
            A transport failure may be retried with the same arguments.
        """
        attempt = {
            "id": request_id,
            "receipt": receipt,
            "public_key": public_key,
            "host_key": host_key,
            "ssh_user": ssh_user,
        }
        if overlay_name is not None:
            attempt["overlay_name"] = overlay_name
        return self._run_attempt(attempt)

    def resume(self) -> bool:
        """Resumes an approved attempt over a reconnected, authenticated primary transport."""
        return self._run_attempt(None)

    def _run_attempt(self, attempt: dict[str, str] | None) -> bool:
        node_id = NodeIdentity.read()
        if (
            node_id is None
            or not SecondaryPairingRecord.wanted(node_id)
            or node_id == self.primary_id
            or not NODE_ID.fullmatch(self.primary_id)
        ):
            return False
        path = NodeSettings.path().with_name("pairing-completion.json")
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.with_suffix(".lock").open("a+b") as lock:
            FileLock.lock(lock)
            if not self._may_follow():
                return False
            if attempt is None:
                attempt = self._read_attempt(path)
                if (
                    attempt is None
                    or attempt["primary_id"] != self.primary_id
                    or attempt["node_id"] != node_id
                ):
                    return False
                attempt.pop(PROBE_TAG, None)
                attempt.pop(SERVICE_KEY, None)
            else:
                attempt.update(node_id=node_id, primary_id=self.primary_id)
            proof = PairingProof.sign(attempt)
            if proof is None or not self._complete(attempt, proof, path):
                return False
            self._clear_attempt(path, attempt)
            return True

    def _may_follow(self) -> bool:
        """Whether this node follows this primary, or none yet."""
        return NodeSettings.primary_unchosen() or NodeSettings.pinned_primary() == self.primary_id

    @staticmethod
    def _read_attempt(path: Path) -> dict[str, str] | None:
        try:
            attempt = json.loads(path.read_text())
        except (FileNotFoundError, ValueError):
            return None
        if (
            not isinstance(attempt, dict)
            or not all(isinstance(value, str) for value in attempt.values())
            or not all(name in attempt for name in COMPLETION_FIELDS)
        ):
            return None
        return attempt

    @staticmethod
    def _save_attempt(path: Path, attempt: dict[str, str]) -> None:
        descriptor, staged = tempfile.mkstemp(dir=path.parent)
        try:
            with os.fdopen(descriptor, "w") as file:
                json.dump(attempt, file)
                file.flush()
                os.fsync(file.fileno())
            Path(staged).replace(path)
        finally:
            Path(staged).unlink(missing_ok=True)

    @classmethod
    def _clear_attempt(
        cls, path: Path, attempt: dict[str, str], *, revoke_probe: bool = False
    ) -> None:
        saved = cls._read_attempt(path)
        if saved is None:
            return
        probe_tag = saved.pop(PROBE_TAG, "")
        saved.pop(SERVICE_KEY, None)
        if saved != attempt:
            return
        if revoke_probe and probe_tag.startswith(PAIRING_PROBE_PREFIX):
            NodeServe.unauthorize(probe_tag)
        path.unlink()

    def _complete(self, attempt: dict[str, str], proof: str, path: Path) -> bool:
        fields = {name: attempt[name] for name in REQUEST_FIELDS}
        request_id = fields["id"]
        node_id = fields["node_id"]
        status, answer = self.post(PAIRING_PREPARE_PATH, fields)
        if status in TERMINAL_REFUSALS:
            self._clear_attempt(path, attempt, revoke_probe=True)
        if status != HTTPStatus.OK or answer.get("id") != request_id:
            return False
        key = answer.get("key")
        if not isinstance(key, str):
            return False
        parts = key.split()
        if len(parts) <= MIN_KEY_FIELDS or not parts[-1].startswith(
            f"{PIN_COMMENT}:{self.primary_id}:{node_id}:"
        ):
            return False
        approved = answer.get("status") == PAIRING_APPROVED
        kept = self._staged_service_key(path, attempt)
        requested = self._service_key_request()
        recover = (
            answer.get("status") == PAIRING_COMPLETED
            and answer.get(SERVICE_KEY_RETRY) is True
            and not kept
            and bool(requested)
        )
        if approved:
            probe_tag = PAIRING_PROBE_PREFIX + NodeServe.key_tag(key)
            self._save_attempt(path, {**attempt, PROBE_TAG: probe_tag, **kept})
            if not NodeServe.authorize(key, issue_wipe=False, probe_only=True):
                return False
        if approved or recover:
            if recover:
                requested = {SERVICE_KEY: SERVICE_KEY_RETRY}
            status, answer = self._post_completion(attempt, proof, requested, path)
        return (
            status == HTTPStatus.OK
            and answer.get("status") == PAIRING_COMPLETED
            and answer.get("id") == request_id
            and self._confirm(answer, key, attempt, path)
        )

    def _post_completion(
        self, attempt: dict[str, str], proof: str, requested: dict[str, str], path: Path
    ) -> tuple[int, Mapping[str, object]]:
        if requested.get(SERVICE_KEY) == SERVICE_KEY_RETRY:
            signed = PairingProof.sign({**attempt, **requested})
            if signed is None:
                return HTTPStatus.SERVICE_UNAVAILABLE, {}
            proof = signed
        status, answer = self.post(
            PAIRING_COMPLETE_PATH,
            {**attempt, "proof": proof, **self._certificate_request(), **requested},
        )
        if status in TERMINAL_REFUSALS:
            self._clear_attempt(path, attempt, revoke_probe=True)
        return status, answer

    def _confirm(
        self, answer: Mapping[str, object], key: str, attempt: dict[str, str], path: Path
    ) -> bool:
        """Finishes here what the primary has completed; only then is its service key used."""
        # Before the steps that may fail here: a retry brings no second key.
        self._stage_service_key(answer, attempt, path)
        paired = self._promoted(key, attempt, path) and NodeAdminRuntime.follow_authorized_primary(
            self.primary_id, attempt["id"], lambda: self._install_service_key(path, attempt)
        )
        if paired:
            # Keep the certificate even if the staged service key still has to wait.
            self._install_certificate(answer)
            if self._key_waits:
                return False  # The attempt stays, and the next run installs the key.
            self._tell_without_service_key(attempt["node_id"])
        elif not self._may_follow():
            self._clear_attempt(path, attempt, revoke_probe=True)
        return paired

    def _promoted(self, key: str, attempt: dict[str, str], path: Path) -> bool:
        """Lets the primary in, now that it has the membership; notes when its key is gone."""
        if NodeServe.finish_pairing(key):
            return True
        self.key_gone = NodeAdminRuntime.unfollow_without_key(
            self.primary_id, lambda: not NodeServe.holds(key)
        )
        if self.key_gone:
            self._clear_attempt(path, attempt)
        return False

    @staticmethod
    def _certificate_request() -> dict[str, str]:
        """Returns the request to send along; the pairing goes on when none can be made."""
        try:
            return {CERTIFICATE_REQUEST: NodeCertificateReceiver.request()}
        except (ClusterTlsError, OSError, ValueError) as error:
            LOG.warning(f"No cluster certificate could be asked for: {error}")
            return {}

    @staticmethod
    def _service_key_request() -> dict[str, str]:
        """Asks for the node's service key when this machine holds none."""
        return {} if ServiceKey.read() else {SERVICE_KEY: SERVICE_KEY_WANTED}

    def _stage_service_key(
        self, answer: Mapping[str, object], attempt: dict[str, str], path: Path
    ) -> None:
        """Keeps the key of this authenticated answer with its attempt, which names the primary.

        Nothing uses it there. A change of primary deletes the attempt under the same lock.
        """
        key = answer.get(SERVICE_KEY)
        if not isinstance(key, str) or not key:
            return
        self._service_key = key
        try:
            with NodeAdminRuntime.pin_lock():
                if self._may_follow():
                    self._save_attempt(
                        path, {**(self._read_attempt(path) or attempt), SERVICE_KEY: key}
                    )
        except OSError as error:
            LOG.warning(f"The service key could not be stored: {error}")

    @classmethod
    def _staged_service_key(cls, path: Path, attempt: dict[str, str]) -> dict[str, str]:
        """The service key that this same attempt brought before, if any."""
        saved = cls._read_attempt(path) or {}
        key = saved.pop(SERVICE_KEY, "")
        saved.pop(PROBE_TAG, None)
        return {SERVICE_KEY: key} if key and saved == attempt else {}

    def _install_service_key(self, path: Path, attempt: dict[str, str]) -> None:
        """Puts the staged key in use; the caller holds the pin lock and follows its primary."""
        staged = self._staged_service_key(path, attempt).get(SERVICE_KEY)
        key = staged or self._service_key
        if key and not ServiceKey.read():
            try:
                ServiceKey.write(key)
            except OSError as error:
                LOG.warning(f"The service key could not be stored: {error}")
                self._key_waits = True

    @staticmethod
    def _tell_without_service_key(node_id: str) -> None:
        """Says what the admin can do for a paired node that got no key; the pairing stands."""
        if ServiceKey.read():
            return
        # Loading the accounts package imports this module through the pairing queue.
        from dreamference.accounts.accounts_store import AccountsStore

        account = AccountsStore.service_name(node_id)
        LOG.warning(
            "Paired without a service key: the primary gives a node its key once. An admin can "
            f"make a new one there: `ragon-admin node user key {account} --name node` (if that "
            "name is taken, first the same with `--revoke node` in place of `--name node`). Put "
            f"the key in {ServiceKey.path()}, readable by you alone."
        )

    @staticmethod
    def _install_certificate(answer: Mapping[str, object]) -> None:
        """Installs the certificate of this authenticated answer; the pairing stands without one."""
        if answer.get("warning"):
            LOG.warning(f"Paired, but on the primary: {answer['warning']}")
        certificate, trust = answer.get("certificate"), answer.get("trust")
        if not isinstance(certificate, str) or not isinstance(trust, str) or not certificate:
            LOG.warning("Paired without a cluster certificate; the primary tries again every day.")
            return
        try:
            NodeCertificateReceiver.install(certificate, trust)
        except (ClusterTlsError, OSError, ValueError) as error:
            LOG.warning(f"The cluster certificate was not installed: {error}")
