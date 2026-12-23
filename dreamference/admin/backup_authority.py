"""The certificate authority in the primary's backup (FRONTDOOR R37, R38).

Only root can read the authority's key, and the backup is made by the primary's own service. So
the service never gets the key: the root helper hands out the authority sealed to a second key,
which scrypt derives from the backup passphrase. This machine keeps only that key's public half
(a certificate in the authority's folder, its common name the salt), so scheduled backups need no
passphrase and nothing stored here opens a sealed authority. A restore derives the private half
again and hands it to the helper on standard input.
"""

import base64
import hashlib
import os
from datetime import UTC, datetime, timedelta
from typing import Final

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

from dreamference.admin.backup_error import BackupError
from dreamference.node.cluster_authority import BEGIN, ClusterAuthority
from dreamference.node.cluster_authority_error import ClusterAuthorityError

SALT_BYTES: Final[int] = 16
SCRYPT_N: Final[int] = 2**15
SCRYPT_R: Final[int] = 8
SCRYPT_MAXMEM: Final[int] = 64 * 1024 * 1024
SECRET_BYTES: Final[int] = 48  # 128 bits more than the curve's order, so its reduction is even
P256_ORDER: Final[int] = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
VALID_DAYS: Final[int] = 36500
CERTIFICATES: Final[int] = 2  # in a sealed authority: the authority's own, then the backup key's

OTHER_PASSPHRASE: Final[str] = (
    "the certificate authority is still sealed with the earlier backup passphrase, so it is left "
    "out of new backups. Set the earlier passphrase again, or run `sudo rm "
    "/var/lib/ragon-node-root/cluster-ca/backup.pem` on the primary and set the new one again"
)
NOT_SET: Final[str] = (
    "the certificate authority is left out: set the backup destination and its passphrase once more"
)


class BackupAuthority:
    """Seals the authority into a backup and puts it back from one."""

    @classmethod
    def seal_with(cls, passphrase: str) -> tuple[str, str]:
        """Makes this passphrase the one that opens the authority in this primary's backups.

        Returns:
            tuple[str, str]: The name of the backup key, for `sealed`, and an empty text; or an
            empty name and why the authority is left out of the backups.
        """
        try:
            held = ClusterAuthority.backup_key()
            if len(held) < CERTIFICATES:
                certificate = cls._certificate(passphrase, os.urandom(SALT_BYTES))
                held = ClusterAuthority.backup_key(certificate)
            cls._private_key(passphrase, held[1])
        except BackupError:
            return "", OTHER_PASSPHRASE
        except ClusterAuthorityError as error:
            return "", cls._left_out(error)
        return cls._name(held[1]), ""

    @classmethod
    def sealed(cls, name: str) -> tuple[bytes, str]:
        """Returns the sealed authority, and why it is missing when it is empty.

        Args:
            name: The backup key's name from `seal_with`. An authority that is sealed with another
                one is left out: the passphrase of this backup would not open it.
        """
        try:
            held = ClusterAuthority.backup_key()
            if len(held) < CERTIFICATES or cls._name(held[1]) != name:
                return b"", NOT_SET
            return ClusterAuthority.export().encode("ascii"), ""
        except ClusterAuthorityError as error:
            return b"", cls._left_out(error)

    @staticmethod
    def _name(certificate: str) -> str:
        key = x509.load_pem_x509_certificate(certificate.encode("ascii")).public_key()
        shown = key.public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        return base64.b32encode(hashlib.sha256(shown).digest()[:15]).decode("ascii")

    @staticmethod
    def _left_out(error: Exception) -> str:
        return f"the certificate authority is left out: {error}"

    @staticmethod
    def is_here(sealed: bytes) -> bool:
        """Tells whether this machine already has the authority that a backup holds."""
        try:
            here = ClusterAuthority.backup_key()[0]
            own, held = (x509.load_pem_x509_certificate(pem) for pem in (here.encode(), sealed))
        except (ClusterAuthorityError, ValueError, IndexError):
            return False
        return own.public_key() == held.public_key()

    @classmethod
    def name_of(cls, sealed: bytes) -> str:
        """Returns which authority a backup holds."""
        try:
            return cls._name(sealed.decode("ascii"))
        except ValueError as error:
            raise BackupError(
                f"The certificate authority cannot be restored here: {error}"
            ) from error

    @classmethod
    def check(cls, sealed: bytes, passphrase: str) -> str:
        """Checks that the authority opens and may be put on this machine; changes nothing.

        Returns:
            str: The private key that opens it (PEM), for `restore`. Never store or print it.

        Raises:
            BackupError: The passphrase does not open it, it is damaged, or this machine's own
                authority has given certificates to nodes.
        """
        try:
            text = sealed.decode("ascii")
            opener = cls._private_key(passphrase, BEGIN + text.split(BEGIN)[CERTIFICATES])
            ClusterAuthority.check_import(opener, text)
        except (ClusterAuthorityError, ValueError, IndexError) as error:
            raise BackupError(
                f"The certificate authority cannot be restored here: {error}"
            ) from error
        return opener

    @classmethod
    def restore(cls, sealed: bytes, opener: str) -> list[str]:
        """Puts the authority on this machine and gives the primary a new certificate from it.

        The certificate of the machine the backup came from is revoked: two primaries must not
        both be able to command the nodes. The nodes get new certificates too, which this
        authority knows and can revoke.

        Returns:
            list[str]: The nodes that have not got the new revocation list yet, as `renew_all`.
        """
        from dreamference.node.node_certificate import NodeCertificate

        try:
            ClusterAuthority.restore(opener, sealed.decode("ascii"))
            return NodeCertificate.replace_primary(nodes_too=True)
        except (ClusterAuthorityError, OSError, ValueError) as error:
            raise BackupError(
                f"The certificate authority could not be restored: {error}"
            ) from error

    @classmethod
    def _private_key(cls, passphrase: str, certificate: str) -> str:
        """Derives the private key (PEM); refuses a passphrase that is not this certificate's."""
        held = x509.load_pem_x509_certificate(certificate.encode("ascii"))
        salt = bytes.fromhex(str(held.subject.get_attributes_for_oid(NameOID.COMMON_NAME)[0].value))
        key = cls._derive(passphrase, salt)
        if key.public_key() != held.public_key():
            raise BackupError("The passphrase does not open the certificate authority.")
        return key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        ).decode("ascii")

    @staticmethod
    def _derive(passphrase: str, salt: bytes) -> ec.EllipticCurvePrivateKey:
        secret = hashlib.scrypt(
            passphrase.encode("utf-8"),
            salt=salt,
            n=SCRYPT_N,
            r=SCRYPT_R,
            p=1,
            maxmem=SCRYPT_MAXMEM,
            dklen=SECRET_BYTES,
        )
        number = int.from_bytes(secret, "big") % (P256_ORDER - 1) + 1
        return ec.derive_private_key(number, ec.SECP256R1())

    @classmethod
    def _certificate(cls, passphrase: str, salt: bytes) -> str:
        key = cls._derive(passphrase, salt)
        name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, salt.hex())])
        start = datetime.now(UTC) - timedelta(days=1)
        made = (
            x509.CertificateBuilder()
            .subject_name(name)
            .issuer_name(name)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(start)
            .not_valid_after(start + timedelta(days=VALID_DAYS))
            .sign(key, hashes.SHA256())
        )
        return made.public_bytes(serialization.Encoding.PEM).decode("ascii")


__all__ = ["BackupAuthority"]
