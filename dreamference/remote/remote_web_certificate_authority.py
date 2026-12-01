"""The node's per-node web CA (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §16.4.4, row R17).

`ragon web` is reached in a browser at `https://ragon-<id>.<domain>:3100` over the overlay. The
remote-access CA of §2 may not sign that name, and the gate CA has no name constraints, so the
browser path has a CA of its own: **name-constrained to this node's two overlay names and nothing
else**, `pathlen:0`, its key beside the gate CA's under the same permissions. It signs one
certificate, the one `ragon web` presents by SNI for those names. A joined client installs this CA
(never the key) in its system store for the browser, so a leaked key can sign only for this node's
own names, the scope of a leaked gate key.

Made by `ragon-admin remote setup`, with `openssl` through `RemoteCertificateAuthority._run`, the
seam the tests replace.
"""

import logging
from pathlib import Path
from typing import Final

from dreamference.remote.remote_certificate_authority import (
    CA_DAYS,
    LEAF_DAYS,
    RemoteCertificateAuthority,
)
from dreamference.remote.remote_settings import NODE_PEER_PREFIX, OVERLAY_DOMAIN
from dreamference.vllm_server.model_gate_tls import ModelGateTls

LOG: Final[logging.Logger] = logging.getLogger(__name__)

LEGACY_PEER_PREFIX: Final[str] = "mightling-"
CA_CERT: Final[str] = "web-ca.pem"
CA_KEY: Final[str] = "web-ca.key"
SERVER_CERT: Final[str] = "web-server.pem"
SERVER_KEY: Final[str] = "web-server.key"
PRIVATE_MODE: Final[int] = 0o600
PRIVATE_DIR_MODE: Final[int] = 0o700


class RemoteWebCertificateAuthority:
    """The per-node web CA and the certificate `ragon web` serves under it."""

    @classmethod
    def names(cls, node_id: str, domain: str = OVERLAY_DOMAIN) -> list[str]:
        """The node's two overlay names, the only names the web CA permits.

        Args:
            node_id: The node's id.
            domain: The overlay's domain.

        Returns:
            list[str]: `ragon-<id>.<domain>` and `mightling-<id>.<domain>`, lowercase.
        """
        stem = f"{node_id.strip().lower()}.{domain.strip().lower().strip('.')}"
        return [f"{NODE_PEER_PREFIX}{stem}", f"{LEGACY_PEER_PREFIX}{stem}"]

    @classmethod
    def directory(cls) -> Path:
        """Where the files live: beside the gate CA.

        Returns:
            Path: The gate's TLS folder.
        """
        return ModelGateTls.directory()

    @classmethod
    def certificate(cls) -> Path:
        """The web CA's certificate, the one file clients install.

        Returns:
            Path: Its path.
        """
        return cls.directory() / CA_CERT

    @classmethod
    def permitted(cls, certificate: Path) -> list[str] | None:
        """The DNS names a CA's name constraints permit.

        Args:
            certificate: A CA certificate.

        Returns:
            Optional[List[str]]: The permitted names, lowercase, or None when openssl cannot read
            the file.
        """
        result = RemoteCertificateAuthority._run(
            ["openssl", "x509", "-in", str(certificate), "-noout", "-ext", "nameConstraints"]
        )
        if result.returncode != 0:
            return None
        return [
            line.strip()[4:].lower()
            for line in result.stdout.splitlines()
            if line.strip().startswith("DNS:")
        ]

    @classmethod
    def ensure(cls, node_id: str, domain: str = OVERLAY_DOMAIN) -> bool:
        """Makes the web CA and the served certificate when they are missing or name other hosts.

        A CA whose permitted names are not exactly this node's two names (a changed domain) is
        replaced: clients get the new one at their next join.

        Args:
            node_id: The node's id.
            domain: The overlay's domain.

        Returns:
            bool: True when the CA and the certificate exist afterwards.
        """
        names = cls.names(node_id, domain)
        folder = cls.directory()
        folder.mkdir(parents=True, exist_ok=True)
        folder.chmod(PRIVATE_DIR_MODE)
        ca, key = folder / CA_CERT, folder / CA_KEY
        permitted = cls.permitted(ca) if ca.is_file() and key.is_file() else None
        # An unreadable CA is kept, never regenerated: a changed web CA is refused by every client
        # that holds the old one as a second node claiming the id.
        fresh = (
            ca.is_file()
            and key.is_file()
            and (permitted is None or sorted(permitted) == sorted(names))
        )
        if not fresh and not cls._make_ca(names, ca, key):
            return False
        return cls._issue(names, ca, key)

    @classmethod
    def _make_ca(cls, names: list[str], ca: Path, key: Path) -> bool:
        constraints = ",".join(f"permitted;DNS:{name}" for name in names)
        result = RemoteCertificateAuthority._run(
            [
                "openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                "-nodes", "-days", str(CA_DAYS), "-subj", "/O=Ragon/CN=Ragon node web CA",
                "-keyout", str(key), "-out", str(ca),
                "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign",
                "-addext", f"nameConstraints=critical,{constraints}",
            ]
        )  # fmt: skip
        if result.returncode != 0:
            LOG.error(f"❌ openssl could not make the node's web CA: {result.stderr.strip()[:300]}")
            return False
        key.chmod(PRIVATE_MODE)
        return True

    @classmethod
    def _issue(cls, names: list[str], ca: Path, ca_key: Path) -> bool:
        folder = ca.parent
        key, request, certificate = (
            folder / SERVER_KEY,
            folder / "web-server.csr",
            folder / SERVER_CERT,
        )
        new_key, new_certificate = folder / f"{SERVER_KEY}.new", folder / f"{SERVER_CERT}.new"
        made = RemoteCertificateAuthority._run(
            [
                "openssl", "req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                "-subj", f"/O=Ragon/CN={names[0]}", "-keyout", str(new_key), "-out", str(request),
            ]
        )  # fmt: skip
        if made.returncode != 0:
            LOG.error(f"❌ openssl could not make the web key: {made.stderr.strip()[:300]}")
            return False
        new_key.chmod(PRIVATE_MODE)
        extensions = folder / "web-server.ext"
        extensions.write_text(
            "\n".join(
                [
                    "subjectAltName=" + ",".join(f"DNS:{name}" for name in names),
                    "extendedKeyUsage=serverAuth",
                    "keyUsage=critical,digitalSignature",
                    "basicConstraints=critical,CA:FALSE",
                ]
            )
            + "\n"
        )
        signed = RemoteCertificateAuthority._run(
            [
                "openssl", "x509", "-req", "-in", str(request), "-CA", str(ca), "-CAkey", str(ca_key),
                "-CAcreateserial", "-days", str(LEAF_DAYS), "-out", str(new_certificate),
                "-extfile", str(extensions),
            ]
        )  # fmt: skip
        if signed.returncode != 0:
            LOG.error(
                f"❌ openssl could not sign the web certificate: {signed.stderr.strip()[:300]}"
            )
            return False
        new_key.replace(key)
        new_certificate.replace(certificate)
        return True
