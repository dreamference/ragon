"""Read-only certificate inventory for the local node's model gate and remote access."""

from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any, Final, TypeGuard

from cryptography import x509
from cryptography.exceptions import InvalidSignature, UnsupportedAlgorithm
from cryptography.hazmat.primitives import hashes

from dreamference.node.node_identity import NodeIdentity
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_relay_certificate import DNS_LABEL, MAX_NAME, RemoteRelayCertificate
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, ModelGateTls

CertificateRow = dict[str, str]

MODEL_CA: Final = "model_gate_ca"
MODEL_LEAF: Final = "model_gate"
OVERLAY_CA: Final = "overlay_ca"
CONTROL_PLANE: Final = "remote_control_plane"
RELAY: Final = "remote_relay"
REMOTE_SERVICES: Final = (OVERLAY_CA, CONTROL_PLANE, RELAY)
CERTIFICATE_ERRORS: Final = (
    OSError,
    ValueError,
    TypeError,
    InvalidSignature,
    UnsupportedAlgorithm,
    x509.ExtensionNotFound,
    x509.DuplicateExtension,
    x509.InvalidVersion,
    x509.UnsupportedGeneralNameType,
)


class RemoteCertificateInventory:
    """Projects configured TLS certificates without probing listeners or reading private keys."""

    @classmethod
    def read(cls) -> list[CertificateRow]:
        """Read certificate metadata for the node identified by the local node-id file.

        Returns:
            A row per service. An available row describes the provider's certificate material
            and identifies its source. It makes no claim about current listener state.
        """
        try:
            node_id = NodeIdentity.read()
        except UnicodeError:
            node_id = None
        services = (MODEL_CA, MODEL_LEAF, *REMOTE_SERVICES)
        rows = {
            service: {
                "service": service,
                "state": "unavailable",
                "renewal": "unavailable",
                "revocation": "unavailable",
            }
            for service in services
        }
        if node_id is None:
            return [{**row, "reason": "node_identity_unavailable"} for row in rows.values()]
        for row in rows.values():
            row.update(node_id=node_id)

        folder = ModelGateTls.directory()
        model_ca = cls._read_certificate(folder / CA_CERT)
        rows[MODEL_CA].update(cls._metadata(model_ca, model_ca, (), "local_trust_anchor"))
        rows[MODEL_LEAF].update(
            cls._metadata(
                cls._read_certificate(folder / SERVER_CERT),
                model_ca,
                ModelGateTls.names(),
                "configured_listener_file",
            )
        )
        cls._remote_rows(node_id, rows)
        return list(rows.values())

    @staticmethod
    def _remote_record(rows: dict[str, CertificateRow]) -> dict[str, Any] | None:
        """`remote.json`; without one that can be used the rows say why and this is None."""
        state, reason = "not_configured", "remote_access_not_configured"
        try:
            record = RemoteSettings.read()
        except RemoteRecordError:
            record, state, reason = None, "unavailable", "remote_settings_unavailable"
        if record is None:
            for service in REMOTE_SERVICES:
                rows[service].update(state=state, reason=reason)
        return record

    @classmethod
    def _remote_rows(cls, node_id: str, rows: dict[str, CertificateRow]) -> None:
        record = cls._remote_record(rows)
        if record is None:
            return
        if record.get("overlay_name") != RemoteSettings.overlay_name(node_id):
            for service in REMOTE_SERVICES:
                rows[service].update(reason="remote_node_binding_unverified")
            return

        dns_name = record["dns_name"]
        if not cls._valid_dns_name(dns_name):
            for service in REMOTE_SERVICES:
                rows[service].update(reason="remote_settings_unavailable")
            return

        ca = cls._overlay_issuer(dns_name)
        rows[OVERLAY_CA].update(cls._metadata(ca, ca, (), "local_trust_anchor"))
        rows[CONTROL_PLANE].update(cls._control_plane(record, dns_name, ca))

        relay = record.get("relay_name")
        if relay is None:
            rows[RELAY].update(
                cls._metadata(
                    cls._read_certificate(RemoteSettings.path("certs", "relay.crt")),
                    ca,
                    [dns_name],
                    "locally_issued",
                )
            )
        elif cls._valid_dns_name(relay) and RemoteRelayCertificate.valid_name(relay, dns_name):
            path = RemotePublicCertificate.files(relay)[0]
            rows[RELAY].update(
                cls._public_metadata(path, relay, record.get("relay_pushed"), "last_verified_push")
            )
        else:
            rows[RELAY].update(reason="remote_settings_unavailable")

    @classmethod
    def _control_plane(
        cls, record: Mapping[str, object], dns_name: str, ca: x509.Certificate | None
    ) -> CertificateRow:
        if record.get("box_only") is True:
            return {"state": "not_configured", "reason": "control_plane_not_configured"}
        path = RemotePublicCertificate.served_files()[0]
        public = record.get("public_certificate")
        if public is True:
            cached = RemotePublicCertificate.files(dns_name)[0]
            return cls._public_metadata(path, dns_name, cached, "configured_listener_file")
        if public is False or public is None:
            return cls._metadata(
                cls._read_certificate(path), ca, [dns_name], "configured_listener_file"
            )
        return {"reason": "remote_settings_unavailable"}

    @classmethod
    def _valid_dns_name(cls, name: object) -> TypeGuard[str]:
        return (
            isinstance(name, str)
            and len(name) <= MAX_NAME
            and all(DNS_LABEL.fullmatch(label) for label in name.split("."))
        )

    @classmethod
    def _overlay_issuer(cls, dns_name: str) -> x509.Certificate | None:
        try:
            if not RemoteCertificateAuthority.permits(dns_name):
                return None
            issuer = cls._read_certificate(RemoteCertificateAuthority.ca_certificate())
            if issuer is None:
                return None
            constraints = issuer.extensions.get_extension_for_class(x509.NameConstraints)
            # Check the same issuer object used for all three inventory rows.
            if (
                constraints.critical
                and cls._matches_subtree(dns_name, constraints.value.permitted_subtrees)
                and not cls._matches_subtree(dns_name, constraints.value.excluded_subtrees)
            ):
                return issuer
        except CERTIFICATE_ERRORS:
            return None
        return None

    @classmethod
    def _matches_subtree(cls, name: str, subtrees: Sequence[x509.GeneralName] | None) -> bool:
        return any(
            isinstance(entry, x509.DNSName)
            and RemoteSettings.in_scope(name, entry.value)
            and not (entry.value.startswith(".") and name.lower() == entry.value[1:].lower())
            for entry in subtrees or ()
        )

    @classmethod
    def _read_certificate(cls, path: Path) -> x509.Certificate | None:
        try:
            return x509.load_pem_x509_certificate(path.read_bytes())
        except CERTIFICATE_ERRORS:
            return None

    @classmethod
    def _metadata(
        cls,
        certificate: x509.Certificate | None,
        issuer: x509.Certificate | None,
        names: Sequence[str],
        evidence: str,
    ) -> CertificateRow:
        if certificate is None or issuer is None:
            return {"reason": "certificate_unverified"}
        try:
            return cls._verified_row(certificate, issuer, names, evidence)
        except CERTIFICATE_ERRORS:
            return {"reason": "certificate_unverified"}

    @classmethod
    def _public_metadata(
        cls, path: Path, name: str, expected: object, evidence: str
    ) -> CertificateRow:
        try:
            if isinstance(expected, Path):
                expected = RemotePublicCertificate.fingerprint(expected)
            chain = x509.load_pem_x509_certificates(path.read_bytes())
            certificate, *issuers = chain
            if not issuers or cls._fingerprint(certificate) != expected:
                return {"reason": "public_certificate_binding_unverified"}
            return cls._verified_row(certificate, issuers[0], [name], evidence)
        except CERTIFICATE_ERRORS:
            return {"reason": "certificate_unverified"}

    @classmethod
    def _verified_row(
        cls,
        certificate: x509.Certificate,
        issuer: x509.Certificate,
        names: Sequence[str],
        evidence: str,
    ) -> CertificateRow:
        certificate.verify_directly_issued_by(issuer)
        if not issuer.extensions.get_extension_for_class(x509.BasicConstraints).value.ca:
            return {"reason": "certificate_unverified"}
        if names:
            san = certificate.extensions.get_extension_for_class(x509.SubjectAlternativeName)
            dns_names = {name.lower() for name in san.value.get_values_for_type(x509.DNSName)}
            if any(name.lower() not in dns_names for name in names):
                return {"reason": "certificate_name_unverified"}
        return {
            "state": "available",
            "evidence": evidence,
            "expires_at": certificate.not_valid_after_utc.isoformat(),
            "fingerprint": cls._fingerprint(certificate),
            "issuer_fingerprint": cls._fingerprint(issuer),
        }

    @classmethod
    def _fingerprint(cls, certificate: x509.Certificate) -> str:
        return certificate.fingerprint(hashes.SHA256()).hex()
