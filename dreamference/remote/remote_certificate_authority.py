"""The node's own certificate authority (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2, §4.1).

Made once by `ragon-admin remote setup`, with `openssl` (no Python dependency is added for it). The
control plane's certificate and the relay's are issued from it, and every enrolled client installs
its certificate in the system trust store, which is the only way NetBird's client trusts a private
CA. A root in a system store could vouch for any site, so this one is **name-constrained**: it may
only sign the box's DNS name (and names under it) and the overlay's domain. A certificate it signed
for anything else is refused by the client's TLS stack, so a stolen CA key cannot be used to
impersonate a bank to an enrolled laptop. The price: a box with a different DNS name needs a new CA
and a new enrolment of every client; a replacement box under the same name needs neither.

Keys are EC P-256, the CA's mode 0600 in a 0700 folder. Every `openssl` call goes through `_run`,
the seam the tests replace.
"""

import contextlib
import datetime
import logging
import os
import secrets
import subprocess
import threading
from collections.abc import Iterator, Sequence
from pathlib import Path
from typing import Final

from cryptography import x509
from cryptography.hazmat.primitives import hashes

from dreamference.config.file_lock import FileLock
from dreamference.node.service_key import set_windows_acl
from dreamference.remote.remote_settings import RemoteSettings

# Failures go to standard error through this logger; the console-facing `RemoteAccess` prints
# the rest (specs/DREAMFERENCE_PYTHON_QUALITY.md §3.9).
LOG: Final[logging.Logger] = logging.getLogger(__name__)

CA_DAYS: Final[int] = 3650
# The ceiling Apple's and the browsers' stores accept for a server certificate.
LEAF_DAYS: Final[int] = 825
# A P-256 key that names its curve: macOS's own openssl (LibreSSL) can write the curve's numbers
# instead, and OpenSSL refuses such a chain. `ecparam` makes it because LibreSSL 2.8.3 (macOS 12.3)
# has no working `-pkeyopt ec_paramgen_curve`; `pkcs8` puts it in the form `req -newkey` writes,
# the one `ragon node` reads.
NEW_EC_KEY: Final[tuple[str, ...]] = (
    "openssl",
    "ecparam",
    "-name",
    "prime256v1",
    "-param_enc",
    "named_curve",
    "-genkey",
    "-noout",
)
# The object identifier `prime-field`, encoded: only a key that spells its curve out holds it.
PRIME_FIELD: Final[bytes] = bytes.fromhex("06072a8648ce3d0101")


class RemoteCertificateAuthority:
    """`~/.config/dreamference/remote/ca/`: the CA, and the server certificates it issues."""

    @classmethod
    def _run(cls, argv: list[str], input_text: str | None = None) -> subprocess.CompletedProcess:
        try:
            return subprocess.run(
                argv, capture_output=True, text=True, input=input_text, timeout=60, check=False
            )
        except (FileNotFoundError, subprocess.TimeoutExpired) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @classmethod
    def ca_certificate(cls) -> Path:
        """The CA's certificate.

        Returns:
            Path: The CA's certificate, the one file clients install.
        """
        return RemoteSettings.path("ca", "ca.crt")

    @classmethod
    def ca_key(cls) -> Path:
        """The CA's private key.

        Returns:
            Path: The CA's private key; it never leaves the node.
        """
        return RemoteSettings.path("ca", "ca.key")

    @classmethod
    def hosts(cls, hosts: str | Sequence[str]) -> list[str]:
        """The names a new CA is made for, lower-case, without a trailing dot, once each.

        Args:
            hosts: One host name or several.

        Returns:
            list[str]: The control plane's host and the relay's, in the order given.
        """
        names = [hosts] if isinstance(hosts, str) else list(hosts)
        out: list[str] = []
        for name in names:
            name = name.strip().lower().strip(".")
            if name and name not in out:
                out.append(name)
        return out

    @classmethod
    def constraints(cls, hosts: Sequence[str]) -> str:
        """The CA's name constraints.

        Args:
            hosts: The control plane's host and the relay's (spec §4.1, row R17 M1): exactly
                these, so a root in a client's system store can vouch for nothing else. No scope
                and no overlay domain.

        Returns:
            str: The `nameConstraints` extension's value.
        """
        return "critical," + ",".join(f"permitted;DNS:{name}" for name in hosts)

    @classmethod
    @contextlib.contextmanager
    def _locked(cls, *folders: Path) -> Iterator[None]:
        """Holds `issue.lock` in each folder, in the order given."""
        for folder in folders:
            cls.protect(folder)
        with contextlib.ExitStack() as stack:
            for folder in folders:
                handle = stack.enter_context((folder / "issue.lock").open("a"))
                FileLock.lock(handle)
                stack.callback(FileLock.unlock, handle)
            yield

    @staticmethod
    def _stage_tag() -> str:
        """A suffix unique to this call, so concurrent staging files never collide."""
        return f".{os.getpid()}.{threading.get_ident()}.{secrets.token_hex(4)}"

    @classmethod
    def ensure(cls, hosts: str | Sequence[str]) -> bool:
        """Makes the CA if there is none.

        An existing CA is kept, whatever name it was made for: `remote setup` checks that first
        (`permits`).

        Args:
            hosts: The control plane's host and the relay's, the only names a new CA is
                constrained to.

        Returns:
            bool: True when a CA exists afterwards.
        """
        wanted = cls.hosts(hosts)
        folder = cls.ca_key().parent
        with cls._locked(folder):
            cls._recover()
            if cls.ca_certificate().is_file() and cls.ca_key().is_file():
                cls.protect(folder, cls.ca_key())
                return True
            new_key, new_certificate = cls._new_files()
            if not cls._make(wanted, new_key, new_certificate):
                new_key.unlink(missing_ok=True)
                new_certificate.unlink(missing_ok=True)
                return False
            new_key.replace(cls.ca_key())
            new_certificate.replace(cls.ca_certificate())
        return True

    @classmethod
    def protect(cls, folder: Path, *keys: Path) -> None:
        """Makes `folder` and any existing `keys` owner-only (mode on POSIX, ACL on Windows).

        The folder is protected first so a key made in it afterwards is never broader than the
        folder; keys kept from an older install are tightened before they are reused.
        """
        folder.mkdir(parents=True, exist_ok=True)
        folder.chmod(0o700)
        set_windows_acl(folder, private=True)
        for key in keys:
            if key.is_file():
                key.chmod(0o600)
                set_windows_acl(key, private=True)

    @classmethod
    def _make(cls, hosts: list[str], key: Path, certificate: Path) -> bool:
        """Makes a CA key and certificate constrained to `hosts` at the given paths.

        Args:
            hosts: The names the CA may sign.
            key: Where the private key is written (mode 0600 afterwards).
            certificate: Where the certificate is written.

        Returns:
            bool: Whether openssl made them.
        """
        result = cls.make_ca("Ragon node CA", cls.constraints(hosts), key, certificate)
        if result.returncode != 0:
            LOG.error(f"❌ openssl could not make the node's CA: {result.stderr.strip()[:300]}")
            return False
        key.chmod(0o600)
        set_windows_acl(key, private=True)
        return True

    @classmethod
    def make_key(cls, key: Path) -> subprocess.CompletedProcess:
        """Makes a P-256 key that names its curve, as PKCS#8.

        Args:
            key: Where it is written; created owner-only before openssl writes it.

        Returns:
            subprocess.CompletedProcess: The last openssl run; its exit code says whether it worked.
        """
        made = cls._run(list(NEW_EC_KEY))
        if made.returncode != 0:
            return made
        staged = key.parent / f".{key.name}{cls._stage_tag()}.key"
        try:
            fd = os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            os.close(fd)
            set_windows_acl(staged, private=True)
            converted = cls._run(
                ["openssl", "pkcs8", "-topk8", "-nocrypt", "-out", str(staged)], made.stdout
            )
            if converted.returncode == 0:
                staged.chmod(0o600)
                set_windows_acl(staged, private=True)
                staged.replace(key)
            return converted
        finally:
            staged.unlink(missing_ok=True)

    @classmethod
    def make_ca(
        cls, name: str, constraints: str, key: Path, certificate: Path
    ) -> subprocess.CompletedProcess:
        """Makes a CA key and its self-signed certificate.

        The extensions are in a file: `req -addext` does not exist in LibreSSL 2.8.3 (macOS 12.3).
        Both outputs are staged beside their targets so a failed `req` never leaves an orphan key
        or overwrites an existing CA key without its matching certificate.

        Args:
            name: The CA's common name.
            constraints: The value of its `nameConstraints`.
            key: Where the private key is written.
            certificate: Where the certificate is written.

        Returns:
            subprocess.CompletedProcess: The last openssl run; its exit code says whether it worked.
        """
        tag = cls._stage_tag()
        staged_key = key.parent / f".{key.name}{tag}.tmp"
        staged_certificate = certificate.parent / f".{certificate.name}{tag}.tmp"
        config = key.parent / f".ca{tag}.cnf"
        try:
            made = cls.make_key(staged_key)
            if made.returncode != 0:
                return made
            config.write_text(
                "\n".join(
                    [
                        "[req]",
                        "distinguished_name = name",
                        "x509_extensions = ca",
                        "[name]",
                        "[ca]",
                        "basicConstraints = critical,CA:TRUE,pathlen:0",
                        "keyUsage = critical,keyCertSign,cRLSign",
                        f"nameConstraints = {constraints}",
                        "subjectKeyIdentifier = hash",
                        "authorityKeyIdentifier = keyid:always",
                        "",
                    ]
                ),
                encoding="utf-8",
            )
            signed = cls._run(
                [
                    "openssl",
                    "req",
                    "-x509",
                    "-new",
                    "-sha256",
                    "-config",
                    str(config),
                    "-key",
                    str(staged_key),
                    "-days",
                    str(CA_DAYS),
                    "-subj",
                    f"/O=Ragon/CN={name}",
                    "-out",
                    str(staged_certificate),
                ]
            )
            if signed.returncode == 0:
                staged_key.replace(key)
                staged_certificate.replace(certificate)
            return signed
        finally:
            config.unlink(missing_ok=True)
            staged_key.unlink(missing_ok=True)
            staged_certificate.unlink(missing_ok=True)

    @classmethod
    def permitted_names(cls) -> list[str] | None:
        """The DNS names the existing CA's name constraints permit.

        Returns:
            list[str] | None: Lower-case, without the leading dot; None when there is no CA or
            openssl cannot read it.
        """
        certificate = cls.read_certificate(cls.ca_certificate())
        if certificate is None:
            return None
        try:
            constraints = certificate.extensions.get_extension_for_class(x509.NameConstraints)
        except x509.ExtensionNotFound:
            return []
        subtrees = constraints.value.permitted_subtrees or []
        return [entry.value.lower() for entry in subtrees if isinstance(entry, x509.DNSName)]

    @staticmethod
    def read_certificate(path: Path) -> x509.Certificate | None:
        """Reads a PEM certificate with the cryptography package (no openssl text to parse).

        Args:
            path: The certificate file.

        Returns:
            x509.Certificate | None: The certificate, or None when missing or unreadable.
        """
        try:
            return x509.load_pem_x509_certificate(Path(path).read_bytes())
        except (OSError, ValueError):
            return None

    @classmethod
    def is_wide(cls, names: Sequence[str]) -> bool:
        """Whether the existing CA permits a name besides `names` (a CA from before 0.9.11 does).

        Args:
            names: The names it should permit.

        Returns:
            bool: False when there is no CA or it cannot be read.
        """
        permitted = cls.permitted_names()
        wanted = {name.lower() for name in names}
        return permitted is not None and any(entry not in wanted for entry in permitted)

    @classmethod
    def wide_notice(cls, dns_name: str) -> str:
        """What `remote status` and `remote setup` say about a wide CA.

        Args:
            dns_name: The control plane's name.

        Returns:
            str: The warning, with the exact command.
        """
        return (
            "remote-access CA is wide (pre-0.9.11): run "
            f"`ragon-admin remote setup {dns_name} --narrow-ca`"
        )

    @classmethod
    def spells_out_its_curve(cls, path: Path) -> bool:
        """Whether a certificate's key holds the curve's numbers instead of its name.

        Args:
            path: The certificate file.

        Returns:
            bool: False when there is no such certificate or it cannot be read.
        """
        certificate = cls.read_certificate(path)
        return certificate is not None and PRIME_FIELD in certificate.tbs_certificate_bytes

    @classmethod
    def curve_notice(cls, dns_name: str) -> str:
        """What `remote setup` says about a CA whose key does not name its curve.

        Args:
            dns_name: The control plane's name.

        Returns:
            str: The warning, with the exact command.
        """
        return (
            "the node's CA was made by macOS's own openssl and does not name its curve, so "
            "OpenSSL and Python refuse its certificates: run "
            f"`ragon-admin remote setup {dns_name} --narrow-ca`; every enrolled client must "
            "then join again"
        )

    @classmethod
    def rotate(cls, hosts: str | Sequence[str]) -> bool:
        """Remakes the CA constrained to `hosts`, replacing the old one (a new key, 0600 in 0700).

        Both files are made beside the pair in use (`ca.key.new`, `ca.crt.new`) and move in only
        when both exist, under the CA's lock; a crash between the two moves is finished by the
        next call (`_recover`), so the key never stays without its certificate. The caller
        reissues the leaves under it; every enrolled client installs the new certificate again,
        and until then does not trust the node.

        Args:
            hosts: The names the new CA may sign.

        Returns:
            bool: Whether the new CA is in place.
        """
        folder = cls.ca_key().parent
        new_key, new_certificate = cls._new_files()
        with cls._locked(folder):
            cls._recover()
            if not cls._make(cls.hosts(hosts), new_key, new_certificate):
                new_key.unlink(missing_ok=True)
                new_certificate.unlink(missing_ok=True)
                return False
            new_key.replace(cls.ca_key())
            new_certificate.replace(cls.ca_certificate())
        return True

    @classmethod
    def _new_files(cls) -> tuple[Path, Path]:
        """The files a new CA is made in before it replaces the pair in use."""
        folder = cls.ca_key().parent
        return folder / "ca.key.new", folder / "ca.crt.new"

    @classmethod
    def _recover(cls) -> None:
        """Brings the CA folder back to a consistent state after an interrupted `rotate`.

        While the new key is still beside the old one nothing was replaced: the half-made files
        go. Once the key is in place, the new certificate that belongs to it is moved in after it
        (or removed if it is not that key's).
        """
        new_key, new_certificate = cls._new_files()
        if new_key.exists():
            new_key.unlink(missing_ok=True)
            new_certificate.unlink(missing_ok=True)
        elif new_certificate.exists():
            if cls._pair_matches(new_certificate, cls.ca_key()):
                new_certificate.replace(cls.ca_certificate())
            else:
                new_certificate.unlink(missing_ok=True)

    @classmethod
    def _pair_matches(cls, certificate: Path, key: Path) -> bool:
        """Whether a certificate file holds the public half of a key file."""
        public = cls._run(["openssl", "x509", "-in", str(certificate), "-noout", "-pubkey"])
        derived = cls._run(["openssl", "pkey", "-in", str(key), "-pubout"])
        return (
            public.returncode == 0
            and derived.returncode == 0
            and public.stdout.strip() == derived.stdout.strip()
        )

    @classmethod
    def permits(cls, dns_name: str) -> bool:
        """Whether the existing CA may sign a name.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            bool: Whether the existing CA may sign that name (its constraints name it or a domain
            above it). False when there is no CA.
        """
        permitted = cls.permitted_names()
        if permitted is None:
            return False
        name = dns_name.lower().rstrip(".")
        return any(name == entry or name.endswith("." + entry.lstrip(".")) for entry in permitted)

    @classmethod
    def issue(cls, label: str, names: list[str]) -> tuple[Path, Path] | None:
        """Issues a server certificate.

        Args:
            label: The file name under `certs/` (`control-plane`, `relay`).
            names: The DNS names it is for, the first as its common name.

        Returns:
            tuple[Path, Path] | None: The certificate and its key, or None when openssl failed.
        """
        folder = RemoteSettings.path("certs")
        key, certificate = folder / f"{label}.key", folder / f"{label}.crt"
        tag = cls._stage_tag()
        new_key = folder / f".{label}.key{tag}.new"
        new_certificate = folder / f".{label}.crt{tag}.new"
        request = folder / f".{label}{tag}.csr"
        request_config = folder / f".{label}{tag}.cnf"
        extension_file = folder / f".{label}{tag}.ext"
        with cls._locked(cls.ca_key().parent, folder):
            cls._recover()
            try:
                return cls._issue_locked(
                    label,
                    names,
                    (key, certificate),
                    (new_key, new_certificate, request, request_config, extension_file),
                )
            finally:
                for staged in (new_key, new_certificate, request, request_config, extension_file):
                    staged.unlink(missing_ok=True)

    @classmethod
    def _issue_locked(
        cls,
        label: str,
        names: list[str],
        targets: tuple[Path, Path],
        staging: tuple[Path, Path, Path, Path, Path],
    ) -> tuple[Path, Path] | None:
        """Creates and signs a leaf certificate while the CA and certificate locks are held."""
        key, certificate = targets
        new_key, new_certificate, request, request_config, extension_file = staging
        # Both are made beside the pair in use and replace it only once signed: a failed signing
        # leaves the old key with its own certificate.
        made = cls.make_key(new_key)
        if made.returncode == 0:
            request_config.write_text(
                "[req]\ndistinguished_name = name\n[name]\n", encoding="utf-8"
            )
            made = cls._run(
                [
                    "openssl",
                    "req",
                    "-new",
                    "-config",
                    str(request_config),
                    "-key",
                    str(new_key),
                    "-subj",
                    f"/O=Ragon/CN={names[0]}",
                    "-out",
                    str(request),
                ]
            )
        if made.returncode != 0:
            LOG.error(f"❌ openssl could not make the {label} key: {made.stderr.strip()[:300]}")
            return None
        new_key.chmod(0o600)
        set_windows_acl(new_key, private=True)
        extensions = "\n".join(
            [
                "subjectAltName=" + ",".join(f"DNS:{name}" for name in names),
                "extendedKeyUsage=serverAuth",
                "keyUsage=critical,digitalSignature",
                "basicConstraints=critical,CA:FALSE",
            ]
        )
        extension_file.write_text(extensions + "\n", encoding="utf-8")
        signed = cls._run(
            [
                "openssl",
                "x509",
                "-req",
                # LibreSSL signs with SHA-1 unasked, and OpenSSL refuses such a certificate.
                "-sha256",
                "-in",
                str(request),
                "-CA",
                str(cls.ca_certificate()),
                "-CAkey",
                str(cls.ca_key()),
                "-CAcreateserial",
                "-days",
                str(LEAF_DAYS),
                "-out",
                str(new_certificate),
                "-extfile",
                str(extension_file),
            ]
        )
        if signed.returncode != 0:
            LOG.error(
                f"❌ openssl could not sign the {label} certificate: {signed.stderr.strip()[:300]}"
            )
            return None
        new_key.replace(key)
        new_certificate.replace(certificate)
        return certificate, key

    @classmethod
    def ensure_certificate(
        cls, label: str, names: list[str], renew_before_days: int = 60
    ) -> tuple[Path, Path] | None:
        """Keeps a server certificate for `names`; one that is due, or signed with SHA-1, is issued again.

        Args:
            label: The file name under `certs/` (`matrix`).
            names: The DNS names it must cover.
            renew_before_days: A certificate expiring sooner than this is replaced.

        Returns:
            Optional[Tuple[Path, Path]]: The certificate and its key, or None when openssl failed.
        """
        folder = RemoteSettings.path("certs")
        certificate, key = folder / f"{label}.crt", folder / f"{label}.key"
        if certificate.is_file() and key.is_file():
            due = datetime.datetime.now(datetime.UTC) + datetime.timedelta(days=renew_before_days)
            expires = cls.expiry(certificate)
            parsed = cls.read_certificate(certificate)
            covered = False
            if parsed is not None and not isinstance(parsed.signature_hash_algorithm, hashes.SHA1):
                try:
                    san = parsed.extensions.get_extension_for_class(x509.SubjectAlternativeName)
                    present = {n.lower() for n in san.value.get_values_for_type(x509.DNSName)}
                    covered = all(name.lower() in present for name in names)
                except x509.ExtensionNotFound:
                    covered = False
            if expires is not None and expires > due and covered:
                cls.protect(folder, key)
                return certificate, key
        return cls.issue(label, names)

    @classmethod
    def expiry(cls, certificate: Path) -> datetime.datetime | None:
        """When a certificate expires.

        Args:
            certificate: A certificate file.

        Returns:
            Optional[datetime.datetime]: When it expires (UTC), or None when it cannot be read.
        """
        result = cls._run(["openssl", "x509", "-in", str(certificate), "-noout", "-enddate"])
        _, found, text = result.stdout.strip().partition("=")
        if result.returncode != 0 or not found:
            return None
        try:
            return datetime.datetime.strptime(text, "%b %d %H:%M:%S %Y %Z").replace(
                tzinfo=datetime.UTC
            )
        except ValueError:
            return None
