"""The node's own Matrix certificate authority (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §8, §4.1).

The homeserver's TLS unit on the overlay (`MatrixHomeserver.serve_on_overlay`) used to take its
certificate from the remote-access CA. That CA sits in every enrolled client's system store and,
from row R17 (re-check 3 M1), permits only the control plane's and the relay's names, so it can no
longer vouch for the overlay name. The homeserver gets a CA of its own: made on the node, EC P-256,
`pathlen:0`, with a critical name constraint that permits **exactly** the Matrix overlay name and
nothing else, its key mode 0600 in a 0700 folder (`matrix-ca/`) beside the remote-access CA's. A
leaked key can sign only for the name the homeserver already answers to. It is the node's own
certificate, so an existing node gets it made by the next `ensure_certificate`, with no
administrator step; a leaf an older CA signed is replaced then.

The phone installs `ca.crt` of this folder (the same per-OS question as §4.2), not the
remote-access CA. Every `openssl` call goes through the parent's `_run`, the seam the tests replace.
"""

import logging
from pathlib import Path
from typing import Final

from cryptography import x509

from dreamference.node.service_key import set_windows_acl
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_settings import RemoteSettings

LOG: Final[logging.Logger] = logging.getLogger(__name__)


class MatrixCertificateAuthority(RemoteCertificateAuthority):
    """`~/.config/dreamference/remote/matrix-ca/`: the homeserver's CA, and the leaf it signs."""

    @classmethod
    def ca_certificate(cls) -> Path:
        """The Matrix CA's certificate.

        Returns:
            Path: The file a phone installs to trust the homeserver on the overlay.
        """
        return RemoteSettings.path("matrix-ca", "ca.crt")

    @classmethod
    def ca_key(cls) -> Path:
        """The Matrix CA's private key.

        Returns:
            Path: The key; it never leaves the node.
        """
        return RemoteSettings.path("matrix-ca", "ca.key")

    @classmethod
    def matrix_constraints(cls, names: list[str]) -> str:
        """The Matrix CA's name constraints.

        Args:
            names: The homeserver's overlay name(s).

        Returns:
            str: The critical `nameConstraints` value: exactly these names.
        """
        return "critical," + ",".join(f"permitted;DNS:{name}" for name in names)

    @classmethod
    def constrained_to(cls, names: list[str]) -> bool:
        """Whether the existing Matrix CA permits exactly `names` and is a path-length-0 CA.

        Args:
            names: The homeserver's overlay name(s).

        Returns:
            bool: False when there is no CA, it is unreadable, or it permits anything else.
        """
        certificate = cls.read_certificate(cls.ca_certificate())
        if certificate is None:
            return False
        try:
            constraints = certificate.extensions.get_extension_for_class(x509.NameConstraints)
            basic = certificate.extensions.get_extension_for_class(x509.BasicConstraints)
        except x509.ExtensionNotFound:
            return False
        value = constraints.value
        permitted = sorted(
            entry.value.lower()
            for entry in value.permitted_subtrees or []
            if isinstance(entry, x509.DNSName)
        )
        return (
            permitted == sorted(name.lower() for name in names)
            and not value.excluded_subtrees
            and basic.value.ca
            and basic.value.path_length == 0
        )

    @classmethod
    def ensure_ca(cls, names: list[str]) -> bool:
        """Makes the Matrix CA when there is none, or when it is not constrained to `names`.

        Args:
            names: The homeserver's overlay name(s).

        Returns:
            bool: True when a CA constrained to exactly these names exists afterwards.
        """
        folder = cls.ca_key().parent
        with cls._locked(folder):
            cls._recover()
            if (
                cls.ca_certificate().is_file()
                and cls.ca_key().is_file()
                and cls.constrained_to(names)
            ):
                cls.protect(folder, cls.ca_key())
                return True
            # An existing key (a name change regenerates it at the same path) is made owner-only
            # before openssl runs, so an old explicit ACL cannot outlive the rewrite or a failure.
            cls.protect(folder, cls.ca_key())
            new_key, new_certificate = cls._new_files()
            result = cls.make_ca(
                "Ragon node Matrix CA",
                cls.matrix_constraints(names),
                new_key,
                new_certificate,
            )
            if result.returncode != 0:
                new_key.unlink(missing_ok=True)
                new_certificate.unlink(missing_ok=True)
                LOG.error(
                    f"❌ openssl could not make the node's Matrix CA: {result.stderr.strip()[:300]}"
                )
                return False
            new_key.chmod(0o600)
            set_windows_acl(new_key, private=True)
            new_key.replace(cls.ca_key())
            new_certificate.replace(cls.ca_certificate())
        return True

    @classmethod
    def verifies(cls, certificate: Path) -> bool:
        """Whether a leaf chains to the Matrix CA (openssl enforces the name constraints).

        Args:
            certificate: The leaf.

        Returns:
            bool: True when the Matrix CA vouches for it.
        """
        return (
            cls._run(
                ["openssl", "verify", "-CAfile", str(cls.ca_certificate()), str(certificate)]
            ).returncode
            == 0
        )

    @classmethod
    def ensure_certificate(
        cls, label: str, names: list[str], renew_before_days: int = 60
    ) -> tuple[Path, Path] | None:
        """Keeps the homeserver's leaf, signed by the Matrix CA; a leaf from any other CA is replaced.

        Args:
            label: The file name under `certs/` (`matrix`).
            names: The overlay name(s) it must cover.
            renew_before_days: A certificate expiring sooner than this is replaced.

        Returns:
            tuple[Path, Path] | None: The certificate and its key, or None when openssl failed.
        """
        if not cls.ensure_ca(names):
            return None
        if cls.spells_out_its_curve(cls.ca_certificate()):
            LOG.warning(
                "⚠️  The homeserver's CA was made by macOS's own openssl and does not name its curve, "
                f"so OpenSSL and Python refuse its certificates: remove {cls.ca_certificate()}, run "
                "this again, and install the new CA on each phone."
            )
        certificate = RemoteSettings.path("certs", f"{label}.crt")
        if certificate.is_file() and not cls.verifies(certificate):
            # Signed by the remote-access CA (or by a Matrix CA made for another name).
            return cls.issue(label, names)
        return super().ensure_certificate(label, names, renew_before_days)
