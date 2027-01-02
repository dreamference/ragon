"""A node's half of its certificate: it makes the key, asks, and installs the answer (FRONTDOOR R35).

The key never leaves the node. Its primary reads a certificate request over the pairing's SSH key
(`certificate-read`) and sends back the certificate and the trust (`certificate-install`). More
than one machine may hold a pairing key of this node, so the installing request must be signed
with the Admin key of the one primary this node follows, pinned when they were paired. The same
request with nothing in it lets the node go: the certificate is deleted, and the node's port for
its primary (model_gate_report.py) closes.
"""

import contextlib
import hashlib
import json
import sys
import time
from pathlib import Path
from typing import Final, TextIO

from cryptography import x509
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

from dreamference.node.cluster_tls import (
    NODE_FILE,
    PAIRED_FILE,
    TRUST_FILE,
    ClusterTls,
    ClusterTlsError,
)
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_primary_only import CLOSED, NodePrimaryOnly
from dreamference.node.node_settings import PAIRING_ID, NodeSettings

READ_OPERATION: Final[str] = "certificate-read"
INSTALL_OPERATION: Final[str] = "certificate-install"
PURPOSE: Final[str] = "ragon-cluster-certificate-v1"
PENDING_KEY: Final[str] = "node.key"
# The pair that a renewal replaced: a clock that was ahead signed one that is not valid yet.
PREVIOUS: Final[str] = ".previous"
MAX_BYTES: Final[int] = 4 * 1024 * 1024
CRL_BEGIN: Final[str] = "-----BEGIN X509 CRL-----"


class NodeCertificateReceiver:
    """Makes this node's key and request, and installs what its primary signed."""

    @classmethod
    def new_key(cls) -> bytes:
        """Returns a new EC P-256 private key (PEM)."""
        return ec.generate_private_key(ec.SECP256R1()).private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )

    @classmethod
    def request_for(cls, key_pem: bytes) -> str:
        """Returns a certificate request (PEM) for a key; the authority sets every name itself."""
        key = cls._load_key(key_pem)
        name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "ragon")])
        request = x509.CertificateSigningRequestBuilder().subject_name(name)
        return request.sign(key, hashes.SHA256()).public_bytes(serialization.Encoding.PEM).decode()

    @staticmethod
    def _load_key(pem: bytes) -> ec.EllipticCurvePrivateKey:
        key = serialization.load_pem_private_key(pem, None)
        if not isinstance(key, ec.EllipticCurvePrivateKey):
            raise ClusterTlsError("the key is not an EC key")
        return key

    @classmethod
    def request(cls) -> str:
        """Returns this node's certificate request, keeping one pending key until it is answered."""
        path = ClusterTls.directory() / PENDING_KEY
        try:
            return cls.request_for(path.read_bytes())
        except (OSError, ValueError, ClusterTlsError):
            key = cls.new_key()
            ClusterTls.write(path, key)
            return cls.request_for(key)

    @classmethod
    def read(cls) -> dict[str, str]:
        """Returns the request, the certificate and trust in use, and the id of the pairing.

        What there is none of is empty.
        """
        folder = ClusterTls.directory()
        certificate = trust = ""
        with contextlib.suppress(OSError, ValueError, ClusterTlsError):
            held = (folder / TRUST_FILE).read_text(encoding="ascii")
            cls.put_back(folder / NODE_FILE, held)
        try:
            leaf = x509.load_pem_x509_certificate((folder / NODE_FILE).read_bytes())
            certificate = leaf.public_bytes(serialization.Encoding.PEM).decode()
            trust = (folder / TRUST_FILE).read_text(encoding="ascii")
        except (OSError, ValueError):
            pass
        return {
            "request": cls.request(),
            "certificate": certificate,
            "trust": trust,
            PAIRING_ID: NodeSettings.pairing(),
        }

    @staticmethod
    def previous(path: Path) -> Path:
        """Returns where the pair that a renewal replaced is kept."""
        return path.with_name(f"{path.stem}{PREVIOUS}{path.suffix}")

    @classmethod
    def keep(cls, path: Path) -> None:
        """Keeps the pair in use before another one replaces it, when it is valid now.

        Raises:
            OSError: When it could not be written.
        """
        try:
            held = path.read_bytes()
            leaf = x509.load_pem_x509_certificate(held)
        except (OSError, ValueError):
            return
        if ClusterTls.valid_now(leaf):
            ClusterTls.write(cls.previous(path), held)

    @classmethod
    def put_back(cls, path: Path, trust: str) -> None:
        """Takes the kept pair into use when the one in use is not valid yet.

        So after a jump of the clock the link works at once. A kept pair that is no good any more
        is deleted.

        Args:
            path: The pair in use.
            trust: The authority's certificate and its revocation list (PEM).

        Raises:
            ClusterTlsError: When the trust cannot be read.
            OSError: When a file could not be read or replaced.
            ValueError: When the pair in use is damaged.
        """
        kept = cls.previous(path)
        if not kept.is_file():
            return
        authority, revoked = cls.parse_trust(trust)
        try:
            leaf = x509.load_pem_x509_certificate(kept.read_bytes())
            leaf.verify_directly_issued_by(authority)
            good = revoked.get_revoked_certificate_by_serial_number(leaf.serial_number) is None
        except (ValueError, TypeError, InvalidSignature):
            good = False
        if not good or leaf.not_valid_after_utc.timestamp() <= time.time():
            kept.unlink(missing_ok=True)
            return
        used = x509.load_pem_x509_certificate(path.read_bytes())
        if used.not_valid_before_utc.timestamp() > time.time() and ClusterTls.valid_now(leaf):
            kept.replace(path)

    @staticmethod
    def digest(certificate: str, trust: str) -> str:
        """Returns the digest the primary signs over what it sends."""
        return hashlib.sha256(json.dumps([certificate, trust]).encode()).hexdigest()

    @classmethod
    def check(cls, certificate: str, trust: str, node_id: str) -> x509.Certificate:
        """Checks that a certificate is this node's, from this authority, valid and not revoked.

        Raises:
            ClusterTlsError: Naming what does not fit.
        """
        try:
            authority, revoked = cls.parse_trust(trust)
            leaf = x509.load_pem_x509_certificate(certificate.encode())
            leaf.verify_directly_issued_by(authority)
            names = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
            usage = leaf.extensions.get_extension_for_class(x509.ExtendedKeyUsage).value
        except (ValueError, TypeError, InvalidSignature, x509.ExtensionNotFound) as error:
            raise ClusterTlsError("the certificate is not from this authority") from error
        if names.get_values_for_type(x509.DNSName) != [ClusterTls.node_name(node_id)]:
            raise ClusterTlsError("the certificate is for another node")
        if list(usage) != [ExtendedKeyUsageOID.SERVER_AUTH]:
            raise ClusterTlsError("the certificate is not a node's")
        if revoked.get_revoked_certificate_by_serial_number(leaf.serial_number) is not None:
            raise ClusterTlsError("the certificate is revoked")
        if leaf.not_valid_after_utc.timestamp() <= time.time():
            raise ClusterTlsError("the certificate has expired")
        return leaf

    @staticmethod
    def parse_trust(trust: str) -> tuple[x509.Certificate, x509.CertificateRevocationList]:
        """Returns the authority's certificate and its revocation list, which it must have signed.

        Raises:
            ClusterTlsError: When the text is anything else.
        """
        head, begin, tail = trust.partition(CRL_BEGIN)
        try:
            authorities = x509.load_pem_x509_certificates(head.encode("ascii"))
            revoked = x509.load_pem_x509_crl((begin + tail).encode("ascii"))
            key = authorities[0].public_key()
            signed = isinstance(key, ec.EllipticCurvePublicKey) and revoked.is_signature_valid(key)
            constraints = authorities[0].extensions.get_extension_for_class(x509.BasicConstraints)
        except (ValueError, TypeError, x509.ExtensionNotFound) as error:
            raise ClusterTlsError("the trust is not an authority and its list") from error
        if len(authorities) != 1 or not constraints.value.ca or not signed:
            raise ClusterTlsError("the trust is not an authority and its list")
        return authorities[0], revoked

    @staticmethod
    def list_number(revoked: x509.CertificateRevocationList) -> int:
        """Returns the number of a revocation list; a later list has a higher one."""
        return revoked.extensions.get_extension_for_class(x509.CRLNumber).value.crl_number

    @classmethod
    def install(cls, certificate: str, trust: str) -> None:
        """Checks and installs the certificate and the trust; changes nothing when one is refused.

        Args:
            certificate: The signed certificate (PEM), or empty to keep the one in use.
            trust: The authority's certificate and its revocation list (PEM). Empty, without a
                certificate, when the primary detaches this node.

        Raises:
            ClusterTlsError: When they do not belong together or to this node.
            OSError: When a file cannot be written, or a port of this machine did not close.
        """
        if not certificate and not trust:
            cls.remove()
            NodePrimaryOnly.apply(reconcile=True)  # its ports open again
            return
        folder = ClusterTls.directory()
        node_id = NodeIdentity.read()
        if not node_id:
            raise ClusterTlsError("this node has no id")
        cls._refuse_older(trust)
        if certificate:
            leaf = cls.check(certificate, trust, node_id)
            key_pem = (folder / PENDING_KEY).read_bytes()
            if cls._load_key(key_pem).public_key() != leaf.public_key():
                raise ClusterTlsError("the certificate is for another key")
            before = (folder / NODE_FILE).read_bytes() if (folder / NODE_FILE).is_file() else None
            cls.keep(folder / NODE_FILE)
            ClusterTls.write(folder / NODE_FILE, key_pem + certificate.encode("ascii"))
        else:
            before = (folder / NODE_FILE).read_bytes()
            cls.check(before.decode("ascii"), trust, node_id)
        try:
            ClusterTls.write(folder / TRUST_FILE, trust.encode("ascii"))
        except OSError:
            # Beside the trust of an earlier pairing the new certificate would close the ports, or
            # would not fit the one in use.
            if before is None:
                (folder / NODE_FILE).unlink(missing_ok=True)
            elif certificate:
                ClusterTls.write(folder / NODE_FILE, before)
            raise
        if certificate:
            (folder / PENDING_KEY).unlink(missing_ok=True)
        cls._close_if_paired()

    @classmethod
    def remove(cls) -> None:
        """Deletes this node's certificate and keys.

        The folder stays, because the gate's container has it mounted. The trust stays too: it is
        no secret, and its revocation list may not be replaced by an older one at the next pairing.
        """
        for name in (NODE_FILE, cls.previous(Path(NODE_FILE)).name, PENDING_KEY, PAIRED_FILE):
            (ClusterTls.directory() / name).unlink(missing_ok=True)

    @classmethod
    def _refuse_older(cls, trust: str) -> None:
        """A list from before a revocation would accept the revoked certificate again."""
        try:
            held_text = (ClusterTls.directory() / TRUST_FILE).read_text(encoding="ascii")
            held, held_list = cls.parse_trust(held_text)
        except (OSError, ValueError, ClusterTlsError):
            return
        sent, sent_list = cls.parse_trust(trust)
        if held.public_key() == sent.public_key() and (
            cls.list_number(sent_list) < cls.list_number(held_list)
        ):
            raise ClusterTlsError("the revocation list is older than the one in use")

    @classmethod
    def serve(cls, operation: str, source: TextIO, key_tag: str = "") -> int:
        """Answers one of the two operations over the pairing's SSH connection.

        An empty certificate and trust detach this node, so the advisor stage that was set up with
        the caller stops before the certificate goes.

        Args:
            operation: The operation's name.
            source: The signed answer.
            key_tag: The connecting key's tag.

        Returns:
            int: 0 when done, 1 when refused (the reason is on standard error).
        """
        try:
            if operation == READ_OPERATION:
                cls._close_if_paired()
                sys.stdout.write(json.dumps(cls.read()) + "\n")
                return 0
            sent = json.loads(source.read(MAX_BYTES))
            certificate, trust = cls._authorised(sent)
            if certificate or trust:
                cls.install(certificate, trust)
            else:
                from dreamference.node.node_serve import NodeServe

                with NodeServe.stage_stopped(key_tag):
                    cls.install(certificate, trust)
        except (ClusterTlsError, OSError, ValueError) as error:
            sys.stderr.write(f"The certificate was not installed: {error}\n")
            return 1
        sys.stdout.write("installed\n")
        return 0

    @staticmethod
    def _close_if_paired() -> None:
        """Closes the ports of a paired machine, also of one that an earlier build left open.

        The primary asks once it has saved a pairing, and sends no certificate when the one here
        fits. What this starts may print, and the primary reads its answer on stdout.

        Raises:
            OSError: When a port did not close. The certificate stays, and the next request tries
                again. A machine that closed before stays closed, and only says the fault.
        """
        if not NodePrimaryOnly.on():
            return
        with contextlib.redirect_stdout(sys.stderr):
            fault = NodePrimaryOnly.apply()
        if fault is not None and NodeSettings.read_value(CLOSED) is not True:
            raise OSError(f"this machine still answers other machines: {fault}")

    @classmethod
    def _authorised(cls, sent: object) -> tuple[str, str]:
        fields = sent if isinstance(sent, dict) else {}
        token, certificate, trust = (fields.get(name) for name in ("token", "certificate", "trust"))
        if not (isinstance(token, str) and isinstance(certificate, str) and isinstance(trust, str)):
            raise ClusterTlsError("malformed request")
        cls.check_signed(token, PURPOSE, cls.digest(certificate, trust))
        return certificate, trust

    @staticmethod
    def check_signed(token: object, purpose: str, digest: str) -> None:
        """Checks that the primary this node follows signed a request, for this node and just now.

        Args:
            token: What came with the request.
            purpose: What the request is for.
            digest: The digest of what else came with it.

        Raises:
            ClusterTlsError: Naming why it is refused.
        """
        from dreamference.node.node_admin_hop import ENVELOPE_ISSUER, NodeAdminHop
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        if not isinstance(token, str):
            raise ClusterTlsError("malformed request")
        try:
            primary, pem = NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path())
        except (OSError, ValueError) as error:
            raise ClusterTlsError(
                "this node follows no primary: add the node again on the primary "
                f"with `ragon-admin node add {NodeIdentity.read() or '<name>'}`"
            ) from error
        claims = NodeAdminHop.hop_claims(token, pem) or {}
        expires = claims.get("exp")
        if (
            claims.get("iss") != ENVELOPE_ISSUER
            or claims.get("purpose") != purpose
            or claims.get("node") != NodeIdentity.read()
            or (primary and claims.get("primary") != primary)
            or claims.get("digest") != digest
        ):
            raise ClusterTlsError("the request is not signed by this node's primary")
        if not isinstance(expires, int) or expires <= time.time():
            raise ClusterTlsError("the request has expired; check both clocks")
