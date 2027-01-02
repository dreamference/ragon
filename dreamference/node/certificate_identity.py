"""Identity of a pinned X.509 authority across certificate reissuance."""

import base64
import hashlib
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

from cryptography import x509
from cryptography.exceptions import InvalidSignature, UnsupportedAlgorithm
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.serialization import Encoding

from dreamference.config.file_lock import FileLock
from dreamference.vllm_server.model_gate_tls import ModelGateTls

_BEGIN: Final = b"-----BEGIN CERTIFICATE-----"
_END: Final = b"-----END CERTIFICATE-----"
_PEM_MARKERS: Final = 4
_DER_HEADER: Final = 2
_DER_LONG_LENGTH: Final = 128


def single_certificate(pem: bytes) -> x509.Certificate:
    """Read exactly one PEM certificate, rejecting bundles and extra text."""
    text = pem.strip()
    if (
        not text.startswith(_BEGIN)
        or not text.endswith(_END)
        or text.count(b"-----") != _PEM_MARKERS
    ):
        raise ValueError("Expected one certificate.")
    payload = text[len(_BEGIN) : -len(_END)]
    return x509.load_der_x509_certificate(
        base64.b64decode(b"".join(payload.split()), validate=True)
    )


def _take(data: bytes, tag: int) -> tuple[bytes, bytes]:
    """Take one DER field from a certificate already parsed by cryptography."""
    if len(data) < _DER_HEADER or data[0] != tag:
        raise ValueError("Unexpected certificate field.")
    length = data[1]
    header = _DER_HEADER
    if length >= _DER_LONG_LENGTH:
        header += length - _DER_LONG_LENGTH
        if header == _DER_HEADER or header > len(data):
            raise ValueError("Invalid certificate field length.")
        length = int.from_bytes(data[_DER_HEADER:header])
    end = header + length
    if end > len(data):
        raise ValueError("Truncated certificate field.")
    return data[header:end], data[end:]


def _identity(cert: x509.Certificate) -> tuple[bytes, bytes]:
    envelope, _ = _take(cert.public_bytes(Encoding.DER), 0x30)
    body, envelope = _take(envelope, 0x30)
    outer_algorithm, _ = _take(envelope, 0x30)
    _, body = _take(body, 0xA0)  # v3
    _, body = _take(body, 0x02)  # serial
    algorithm, after_algorithm = _take(body, 0x30)
    if algorithm != outer_algorithm:
        raise ValueError("The signature algorithms disagree.")
    issuer, after_issuer = _take(after_algorithm, 0x30)
    _, after_validity = _take(after_issuer, 0x30)
    subject, _ = _take(after_validity, 0x30)
    if issuer != subject:
        raise ValueError("The authority is not self-issued.")
    # Keep the encoded algorithm and issuer, then subject, key and every extension.
    return body[: len(body) - len(after_issuer)], after_validity


def current_authority(cert: x509.Certificate, now: datetime | None = None) -> bool:
    """Check that the certificate is an explicit CA currently in its validity interval."""
    now = datetime.now(UTC) if now is None else now
    try:
        return (
            cert.not_valid_before_utc <= now < cert.not_valid_after_utc
            and cert.extensions.get_extension_for_class(x509.BasicConstraints).value.ca
        )
    except (ValueError, x509.ExtensionNotFound, x509.DuplicateExtension):
        return False


def same_authority(held: bytes, shown: bytes, *, now: datetime | None = None) -> bool:
    """Accept an in-date copy or a reissuance signed by the held authority's key."""
    try:
        old, new = single_certificate(held), single_certificate(shown)
        if not current_authority(new, now):
            return False
        if old.public_bytes(Encoding.DER) == new.public_bytes(Encoding.DER):
            return True
        if _identity(old) != _identity(new):
            return False
        algorithm = new.signature_hash_algorithm
        if algorithm is not None and not isinstance(
            algorithm, (hashes.SHA256, hashes.SHA384, hashes.SHA512)
        ):
            return False
        new.verify_directly_issued_by(old)
    except (ValueError, TypeError, InvalidSignature, UnsupportedAlgorithm, x509.DuplicateExtension):
        return False
    return True


def replace_pin(path: Path, held: bytes, shown: bytes) -> None:
    """Archive the old sign-in binding, then atomically replace a verified pin."""
    with FileLock.holding(path.with_name(".pins.lock"), shared=True):
        current = path.read_bytes()
        if current == shown:
            return
        if current != held:
            raise OSError("the saved authority changed during the connection; try again")
        # This is the launcher's content-addressed store for a saved sign-in's old digest.
        old = single_certificate(held).public_bytes(Encoding.DER)
        digest = hashlib.sha256(old).hexdigest()
        archive = path.parents[2] / "authorities" / f"{digest}.pem"
        archive.parent.mkdir(mode=0o700, exist_ok=True)
        ModelGateTls.write_private(archive, held)
        ModelGateTls.write_private(path, shown)
