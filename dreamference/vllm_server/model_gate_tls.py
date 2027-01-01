"""The node's own certificate authority and the gate's TLS (specs/DREAMFERENCE_AUTH.md §6).

Disk protocol for the Python gate and Rust web writer (spec §5, steps 6 and 7):

* Hold an exclusive OS file lock on `generation.lock` across the due check and publication.
  Open it read/append, create mode 0600. On Unix use flock, as Rust File::lock does. Never
  replace or remove the lock inode. The host TLS directory and the gate's staged TLS
  directory have separate locks; staging reads an immutable snapshot of the host.
* A generation lives at `generations/<uuid hex>`, mode 0700. It contains `ca.pem`,
  `ca.key` (host only), `server.pem` and `server.key`, mode 0600. `validity` holds
  the inclusive intersection of the certificate dates as two Unix seconds on one line.
  Optional `previous` holds the previous committed generation's basename and a newline.
* Write each file via `.<name>.new`, flush it and rename it into the generation. Check
  the keys and chain, then flush the generation directory and its parent. Rename a
  relative symlink from `.current.new` to `current`, then flush the TLS directory.
  On a flush error restore the previous link prepared at `.current.rollback` (or
  remove the first publication). A reader resolves `current` once
  and opens all files inside that snapshot. Ignore directories unreachable through
  `current` and `previous`; a process may have stopped before publishing them. Try
  the previous checked snapshot if the current one cannot load or is future-dated.
* Without `current`, validate the last release's flat files in place. Adopt a working
  flat set without issuing anything. Keep flat filenames for existing callers using
  relative links through `current`, repairing the links under the lock after a stop.
* `last-look` is an atomically replaced line of two integers: UTC seconds and 0/1
  (whether one backward look has already been held against that timestamp).

The gate's container imports this module without third-party packages.
"""

import asyncio
import contextlib
import datetime
import hashlib
import ipaddress
import logging
import os
import select
import socket
import ssl
import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from cryptography import x509

_LOG = logging.getLogger(__name__)

CA_CERT: Final[str] = "ca.pem"
CA_KEY: Final[str] = "ca.key"
SERVER_CERT: Final[str] = "server.pem"
SERVER_KEY: Final[str] = "server.key"
# The files the gate's container gets: never the CA's key.
STAGED_FILES: Final[tuple[str, ...]] = (SERVER_KEY, CA_CERT, SERVER_CERT)
# The directory beside the gate's state that holds them.
STAGED_DIR: Final[str] = "tls"
PRIVATE_MODE: Final[int] = 0o600
PRIVATE_DIR_MODE: Final[int] = 0o700
HOST_FILES: Final[tuple[str, ...]] = (CA_KEY, *STAGED_FILES)
GENERATIONS: Final[str] = "generations"
CURRENT: Final[str] = "current"
GENERATION_NAME_LENGTH: Final[int] = 32
GENERATION_NAME_CHARS: Final[str] = "0123456789abcdef"
# Earliest build of this generation protocol.
BUILD_NOT_BEFORE: Final[int] = 1798761600  # 2027-01-01 UTC
CA_YEARS: Final[int] = 30
SERVER_DAYS: Final[int] = 825
# A server certificate this close to its end is issued again (by the same CA).
RENEW_DAYS: Final[int] = 30
LOOPBACK_NAME: Final[str] = "localhost"
LOOPBACK_ADDRESSES: Final[tuple[str, ...]] = ("127.0.0.1", "::1")
CA_NAME: Final[str] = "Ragon node CA"
# The first byte of a TLS record carrying a handshake (a ClientHello); plain HTTP starts with a
# method's letter.
TLS_HANDSHAKE: Final[int] = 0x16
SNIFF_TIMEOUT_S: Final[float] = 30.0
HANDSHAKE_TIMEOUT_S: Final[float] = 30.0
ALPN: Final[tuple[str, ...]] = ("http/1.1",)


class ModelGateTls:
    """Creates the node's CA and server certificate, and serves TLS beside plain HTTP."""

    @classmethod
    def directory(cls) -> Path:
        """Where the node's CA and server certificate live.

        Returns:
            Path: `~/.local/share/dreamference/tls`, resolved at call time.
        """
        return Path("~/.local/share/dreamference/tls").expanduser()

    @classmethod
    def names(cls) -> list[str]:
        """The names the server certificate covers: `<node>.local`, the host name, `localhost`.

        Returns:
            list[str]: DNS names, without repeats.
        """
        host = socket.gethostname().strip().lower().rstrip(".")
        short = host.split(".", 1)[0]
        wanted = [f"{short}.local", host, LOOPBACK_NAME] if short else [LOOPBACK_NAME]
        from dreamference.remote.remote_settings import RemoteSettings

        RemoteSettings.read_or_log("The gate's certificate keeps the overlay name it has.")
        overlay = cls.vpn_name()
        if overlay:
            wanted.append(overlay)
        return list(dict.fromkeys(wanted))

    @classmethod
    def vpn_name(cls) -> str | None:
        """This machine's own name on the VPN, or None while it is not enrolled there.

        While `remote.json` cannot be used it is the name the gate's certificate has. That is not
        logged here: a client on the network causes the call. `names` logs it.
        """
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.remote.remote_record_error import RemoteRecordError
        from dreamference.remote.remote_settings import RemoteSettings

        node_id = NodeIdentity.read()
        try:
            return RemoteSettings.held_overlay_name(node_id, RemoteSettings.read())
        except RemoteRecordError:
            return cls._certified_vpn_name(node_id)

    @classmethod
    def _certified_vpn_name(cls, node_id: str | None) -> str | None:
        """The VPN name on the server certificate this node has, or None."""
        from cryptography import x509

        from dreamference.remote.remote_settings import NODE_PEER_PREFIXES

        if not node_id:
            return None
        try:
            folder = next(cls.snapshots(cls.directory()), cls.directory())
            leaf = x509.load_pem_x509_certificate((folder / SERVER_CERT).read_bytes())
            covered = leaf.extensions.get_extension_for_class(
                x509.SubjectAlternativeName
            ).value.get_values_for_type(x509.DNSName)
        except (OSError, ValueError, x509.ExtensionNotFound):
            return None
        starts = tuple(f"{prefix}{node_id.lower()}." for prefix in NODE_PEER_PREFIXES)
        ours = [name for name in covered if name.startswith(starts) and not name.endswith(".local")]
        return ours[0] if ours else None

    @staticmethod
    @contextlib.contextmanager
    def generation_lock(folder: Path) -> Iterator[None]:
        """Use the same interprocess lock as the web writer."""
        import fcntl

        if not folder.is_dir():
            folder.mkdir(mode=PRIVATE_DIR_MODE, parents=True, exist_ok=True)
        fd = os.open(folder / "generation.lock", os.O_RDWR | os.O_APPEND | os.O_CREAT, PRIVATE_MODE)
        with os.fdopen(fd, "ab") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            if folder.stat().st_mode & 0o077:
                folder.chmod(PRIVATE_DIR_MODE)
            yield

    @staticmethod
    def snapshots(folder: Path) -> Iterator[Path]:
        """Walk committed snapshots newest first, or yield the flat legacy directory."""
        try:
            target = (folder / CURRENT).readlink()
        except FileNotFoundError:
            yield folder
            return
        if target.parent != Path(GENERATIONS):
            return
        seen = set()
        name = target.name
        while len(name) == GENERATION_NAME_LENGTH and all(
            char in GENERATION_NAME_CHARS for char in name
        ):
            if name in seen:
                return
            seen.add(name)
            snapshot = folder / GENERATIONS / name
            yield snapshot
            try:
                name = (snapshot / "previous").read_text(encoding="ascii").strip()
            except (OSError, ValueError):
                return

    @classmethod
    def staged_leaf_path(cls, gate_dir: Path) -> Path | None:
        """Find the public leaf in the committed staged generation or legacy directory."""
        folder = gate_dir / STAGED_DIR
        snapshot = next(cls.snapshots(folder), None)
        if snapshot is None:
            return None
        # Only the writer's compatibility link denotes a published leaf. Open
        # the leaf in the pinned snapshot so the caller can refuse symlinks.
        if snapshot != folder and (folder / SERVER_CERT).readlink() != Path(CURRENT) / SERVER_CERT:
            return None
        return snapshot / SERVER_CERT

    @staticmethod
    def _flush_directory(folder: Path) -> None:
        fd = os.open(folder, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)

    @staticmethod
    def _write_durable(path: Path, data: bytes) -> None:
        temporary = path.with_name(f".{path.name}.new")
        with contextlib.suppress(FileNotFoundError):
            temporary.unlink()
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, PRIVATE_MODE)
        with os.fdopen(fd, "wb", buffering=0) as handle:
            remaining = memoryview(data)
            while remaining:
                written = os.write(handle.fileno(), remaining)
                if written == 0:
                    raise OSError("short write while preparing node TLS")
                remaining = remaining[written:]
            os.fsync(handle.fileno())
        temporary.replace(path)

    @classmethod
    def _new_generation(cls, folder: Path) -> Path:
        generations = folder / GENERATIONS
        if not generations.is_dir():
            generations.mkdir(mode=PRIVATE_DIR_MODE)
        snapshot = generations / uuid.uuid4().hex
        snapshot.mkdir(mode=PRIVATE_DIR_MODE)
        return snapshot

    @classmethod
    def _link(cls, path: Path, target: Path) -> None:
        if path.is_symlink() and path.readlink() == target:
            return
        temporary = path.with_name(f".{path.name}.new")
        with contextlib.suppress(FileNotFoundError):
            temporary.unlink()
        temporary.symlink_to(target)
        temporary.replace(path)

    @classmethod
    def _aliases(cls, folder: Path, files: tuple[str, ...]) -> None:
        for name in files:
            cls._link(folder / name, Path(CURRENT) / name)

    @classmethod
    def _publish(cls, folder: Path, snapshot: Path, files: tuple[str, ...]) -> None:
        ca, leaf = cls._checked_pair(snapshot)
        start = max(ca.not_valid_before_utc, leaf.not_valid_before_utc)
        end = min(ca.not_valid_after_utc, leaf.not_valid_after_utc)
        validity = f"{int(start.timestamp())} {int(end.timestamp())}\n"
        cls._write_durable(snapshot / "validity", validity.encode("ascii"))
        current = folder / CURRENT
        previous = next(cls.snapshots(folder), folder)
        rollback = folder / ".current.rollback"
        if previous != folder:
            cls._write_durable(snapshot / "previous", f"{previous.name}\n".encode("ascii"))
            cls._aliases(folder, files)
            cls._link(rollback, previous.relative_to(folder))
        cls._flush_directory(snapshot)
        cls._flush_directory(snapshot.parent)
        cls._link(current, snapshot.relative_to(folder))
        try:
            cls._flush_directory(folder)
        except OSError:
            if previous != folder:
                rollback.replace(current)
            else:
                current.unlink()
            raise
        if previous == folder:
            cls._aliases(folder, files)

    @staticmethod
    def _checked_pair(folder: Path) -> "tuple[x509.Certificate, x509.Certificate]":
        from cryptography import x509
        from cryptography.exceptions import InvalidSignature, UnsupportedAlgorithm
        from cryptography.hazmat.primitives import serialization

        try:
            ca = x509.load_pem_x509_certificate((folder / CA_CERT).read_bytes())
            leaf = x509.load_pem_x509_certificate((folder / SERVER_CERT).read_bytes())
            ca.verify_directly_issued_by(ca)
            leaf.verify_directly_issued_by(ca)
            keys = [(SERVER_KEY, leaf)]
            if (folder / CA_KEY).exists():
                keys.append((CA_KEY, ca))
            for filename, cert in keys:
                key: Any = serialization.load_pem_private_key(
                    (folder / filename).read_bytes(), None
                )
                if key.public_key() != cert.public_key():
                    raise ValueError(f"{filename} does not match its certificate")
            if not ca.extensions.get_extension_for_class(x509.BasicConstraints).value.ca:
                raise ValueError("the node authority is not a CA")
            return ca, leaf
        except (InvalidSignature, UnsupportedAlgorithm, x509.ExtensionNotFound) as exc:
            raise ValueError("invalid node TLS chain") from exc

    @staticmethod
    def _valid_at(snapshot: Path, epoch: int) -> bool:
        try:
            start, end = map(int, (snapshot / "validity").read_text(encoding="ascii").split())
        except (OSError, ValueError):
            return False
        return start <= epoch <= end

    @classmethod
    def _clock_holds(cls, folder: Path, epoch: int) -> bool:
        if epoch < BUILD_NOT_BEFORE:
            _LOG.warning("Node TLS renewal held: the clock is before the build date")
            return True
        record = folder / "last-look"
        try:
            last, held = map(int, record.read_text(encoding="ascii").split())
        except FileNotFoundError:
            last, held = epoch, 0
        if epoch < last and not held:
            cls._write_durable(record, f"{last} 1\n".encode())
            cls._flush_directory(folder)
            _LOG.warning("Node TLS renewal held: the clock is earlier than the last look")
            return True
        if epoch != last or held or not record.exists():
            cls._write_durable(record, f"{epoch} 0\n".encode())
            cls._flush_directory(folder)
        return False

    @classmethod
    def _copy_generation(cls, source: Path, target: Path, files: tuple[str, ...]) -> None:
        for name in files:
            cls._write_durable(target / name, (source / name).read_bytes())

    @classmethod
    def ensure(
        cls,
        directory: Path | None = None,
        names: list[str] | None = None,
        *,
        now: datetime.datetime | None = None,
    ) -> Path:
        """Check or renew the node identity. Return a snapshot when holding a clock jump."""
        folder = directory or cls.directory()
        wanted = names or cls.names()
        with cls.generation_lock(folder):
            now = now or datetime.datetime.now(datetime.UTC)
            epoch = int(now.timestamp())
            source = next(cls.snapshots(folder), folder)
            if cls._clock_holds(folder, epoch):
                return next(
                    (snap for snap in cls.snapshots(folder) if cls._valid_at(snap, epoch)), source
                )

            renew_ca = cls._authority_due(source, now)
            if source == folder:
                # Take a durable copy of any working legacy pair before changing it.
                with contextlib.suppress(FileNotFoundError, ValueError):
                    cls._checked_pair(folder)
                    legacy = cls._new_generation(folder)
                    cls._copy_generation(folder, legacy, HOST_FILES)
                    cls._publish(folder, legacy, HOST_FILES)
                    source = legacy
            else:
                cls._aliases(folder, HOST_FILES)
            if not renew_ca and not cls.needs_server_certificate(source, wanted, now=now):
                return folder

            snapshot = cls._new_generation(folder)
            if renew_ca:
                cls.create_ca(snapshot, previous=source, now=now)
            else:
                cls._copy_generation(source, snapshot, (CA_CERT, CA_KEY))
            cls.create_server_certificate(snapshot, wanted, now=now)
            cls._publish(folder, snapshot, HOST_FILES)
            return folder

    @classmethod
    def write_private(cls, path: Path, data: bytes) -> None:
        """Writes a key file created with mode 0600, never readable by others for a moment.

        Args:
            path: The file; an existing one is replaced.
            data: Its content.
        """
        staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        with contextlib.suppress(FileNotFoundError):
            staging.unlink()
        fd = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_EXCL, PRIVATE_MODE)
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
        staging.replace(path)

    @classmethod
    def _authority_due(cls, folder: Path, now: datetime.datetime) -> bool:
        from cryptography import x509
        from cryptography.hazmat.primitives import serialization

        if not (folder / CA_CERT).exists():
            return True
        ca = x509.load_pem_x509_certificate((folder / CA_CERT).read_bytes())
        key: Any = serialization.load_pem_private_key((folder / CA_KEY).read_bytes(), None)
        if key.public_key() != ca.public_key():
            raise ValueError("the node authority key does not match its certificate")
        return ca.not_valid_before_utc > now or ca.not_valid_after_utc - now <= datetime.timedelta(
            days=SERVER_DAYS + RENEW_DAYS
        )

    @classmethod
    def create_ca(
        cls,
        folder: Path,
        *,
        previous: Path | None = None,
        now: datetime.datetime | None = None,
    ) -> None:
        """Issue the node authority, retaining its key, subject and constraints on renewal."""
        from cryptography import x509
        from cryptography.hazmat.primitives import hashes, serialization
        from cryptography.hazmat.primitives.asymmetric import ec
        from cryptography.x509.oid import NameOID

        old = previous or folder
        old_cert = old / CA_CERT
        old_key = old / CA_KEY
        key: Any
        if old_key.exists():
            key_data = old_key.read_bytes()
            key = serialization.load_pem_private_key(key_data, None)
        else:
            if old_cert.exists():
                raise ValueError("the node authority key is missing")
            key = ec.generate_private_key(ec.SECP256R1())
            key_data = key.private_bytes(
                serialization.Encoding.PEM,
                serialization.PrivateFormat.PKCS8,
                serialization.NoEncryption(),
            )
        public = key.public_key()
        if old_cert.exists():
            prior = x509.load_pem_x509_certificate(old_cert.read_bytes())
            if prior.public_key() != public:
                raise ValueError("the node authority key does not match its certificate")
            name = prior.subject
            extensions = list(prior.extensions)
        else:
            host = socket.gethostname().split(".", 1)[0]
            name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, f"{CA_NAME} {host}"[:64])])
            extensions = [
                x509.Extension(
                    x509.ExtensionOID.BASIC_CONSTRAINTS, True, x509.BasicConstraints(True, 0)
                ),
                x509.Extension(
                    x509.ExtensionOID.KEY_USAGE,
                    True,
                    x509.KeyUsage(False, False, False, False, False, True, True, False, False),
                ),
                x509.Extension(
                    x509.ExtensionOID.SUBJECT_KEY_IDENTIFIER,
                    False,
                    x509.SubjectKeyIdentifier.from_public_key(public),
                ),
            ]
        now = now or datetime.datetime.now(datetime.UTC)
        year = now.year + CA_YEARS
        day = 28 if (now.month, now.day) == (2, 29) else now.day
        builder = (
            x509.CertificateBuilder()
            .subject_name(name)
            .issuer_name(name)
            .public_key(public)
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(days=1))
            .not_valid_after(now.replace(year=year, day=day))
        )
        for extension in extensions:
            builder = builder.add_extension(extension.value, extension.critical)
        certificate = builder.sign(key, hashes.SHA256())
        cls._write_durable(folder / CA_KEY, key_data)
        cls._write_durable(folder / CA_CERT, certificate.public_bytes(serialization.Encoding.PEM))

    @classmethod
    def needs_server_certificate(
        cls,
        folder: Path,
        names: list[str],
        *,
        now: datetime.datetime | None = None,
    ) -> bool:
        """Check the complete pair, the names and both ends of the validity range."""
        from cryptography import x509

        try:
            ca, certificate = cls._checked_pair(folder)
            covered = certificate.extensions.get_extension_for_class(
                x509.SubjectAlternativeName
            ).value.get_values_for_type(x509.DNSName)
        except (FileNotFoundError, ValueError, x509.ExtensionNotFound):
            return True
        now = now or datetime.datetime.now(datetime.UTC)
        return (
            set(names) != set(covered)
            or certificate.not_valid_after_utc > ca.not_valid_after_utc
            or certificate.not_valid_before_utc > now
            or certificate.not_valid_after_utc - now <= datetime.timedelta(days=RENEW_DAYS)
        )

    @classmethod
    def create_server_certificate(
        cls,
        folder: Path,
        names: list[str],
        *,
        now: datetime.datetime | None = None,
    ) -> None:
        """Issues the server certificate for `names`, `127.0.0.1` and `::1` (825 days).

        Args:
            folder: The TLS directory, holding the CA.
            names: Its DNS names.
            now: Time of issuance, in UTC.
        """
        from cryptography import x509
        from cryptography.hazmat.primitives import hashes, serialization
        from cryptography.hazmat.primitives.asymmetric import ec
        from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

        ca_key: Any = serialization.load_pem_private_key((folder / CA_KEY).read_bytes(), None)
        ca = x509.load_pem_x509_certificate((folder / CA_CERT).read_bytes())
        key = ec.generate_private_key(ec.SECP256R1())
        now = now or datetime.datetime.now(datetime.UTC)
        alternatives: list[x509.GeneralName] = [x509.DNSName(name) for name in names]
        alternatives += [
            x509.IPAddress(ipaddress.ip_address(address)) for address in LOOPBACK_ADDRESSES
        ]
        certificate = (
            x509.CertificateBuilder()
            .subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, names[0][:64])]))
            .issuer_name(ca.subject)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - datetime.timedelta(days=1))
            .not_valid_after(
                min(now + datetime.timedelta(days=SERVER_DAYS), ca.not_valid_after_utc)
            )
            .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
            .add_extension(x509.SubjectAlternativeName(alternatives), critical=False)
            .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
            .add_extension(
                x509.AuthorityKeyIdentifier.from_issuer_public_key(ca_key.public_key()),
                critical=False,
            )
            .sign(ca_key, hashes.SHA256())
        )
        cls._write_durable(
            folder / SERVER_KEY,
            key.private_bytes(
                serialization.Encoding.PEM,
                serialization.PrivateFormat.PKCS8,
                serialization.NoEncryption(),
            ),
        )
        cls._write_durable(
            folder / SERVER_CERT, certificate.public_bytes(serialization.Encoding.PEM)
        )

    @classmethod
    def stage(cls, folder: Path, gate_dir: Path) -> bool:
        """Publish the server snapshot without copying the CA key into the container."""
        target = gate_dir / STAGED_DIR
        source = next(cls.snapshots(folder), folder)
        try:
            cls._checked_pair(source)
        except (FileNotFoundError, ValueError) as exc:
            _LOG.warning("Could not stage node TLS from disk: %s", exc)
            return cls.server_context(target) is not None
        with cls.generation_lock(target):
            prior = next(cls.snapshots(target), target)
            if all(
                (prior / name).is_file()
                and (prior / name).read_bytes() == (source / name).read_bytes()
                for name in STAGED_FILES
            ):
                if prior != target:
                    cls._aliases(target, STAGED_FILES)
                return True
            if prior == target and cls.server_context(target) is not None:
                try:
                    cls._checked_pair(target)
                except (FileNotFoundError, ValueError):
                    pass
                else:
                    saved = cls._new_generation(target)
                    cls._copy_generation(target, saved, STAGED_FILES)
                    cls._publish(target, saved, STAGED_FILES)
            snapshot = cls._new_generation(target)
            cls._copy_generation(source, snapshot, STAGED_FILES)
            cls._publish(target, snapshot, STAGED_FILES)
        return True

    @classmethod
    def fingerprint(cls, pem: bytes) -> str:
        """The SHA-256 fingerprint of a PEM certificate, as `openssl x509 -fingerprint` prints it.

        Args:
            pem: The certificate.

        Returns:
            str: Upper-case hex pairs joined by colons.
        """
        der = ssl.PEM_cert_to_DER_cert(pem.decode("ascii"))
        digest = hashlib.sha256(der).hexdigest().upper()
        return ":".join(digest[i : i + 2] for i in range(0, len(digest), 2))

    @classmethod
    def _tls_candidates(cls, folder: Path) -> Iterator[Path]:
        epoch = int(datetime.datetime.now(datetime.UTC).timestamp())
        outside_window = []
        for snapshot in cls.snapshots(folder):
            if cls._valid_at(snapshot, epoch):
                yield snapshot
            else:
                outside_window.append(snapshot)
        yield from outside_window

    @classmethod
    def server_context(cls, folder: str | Path) -> ssl.SSLContext | None:
        """The gate's TLS context, from `server.pem` and `server.key` in `folder`.

        Args:
            folder: A directory holding them (the staged copy inside the container).

        Returns:
            ssl.SSLContext | None: The context, or None when the files are missing or unusable.
        """
        root = Path(folder)

        def load(snapshot: Path) -> ssl.SSLContext:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.minimum_version = ssl.TLSVersion.TLSv1_2
            context.set_alpn_protocols(list(ALPN))
            context.load_verify_locations(cafile=str(snapshot / CA_CERT))
            context.load_cert_chain(str(snapshot / SERVER_CERT), str(snapshot / SERVER_KEY))
            return context

        current = None
        generation = None
        for snapshot in cls._tls_candidates(root):
            with contextlib.suppress(OSError):
                cert = (snapshot / SERVER_CERT).stat()
                current = load(snapshot)
                generation = cert
                break
        if current is None or generation is None:
            return None

        def select_certificate(
            connection: ssl.SSLObject | ssl.SSLSocket, _name: str | None, _context: ssl.SSLContext
        ) -> None:
            nonlocal current, generation
            for snapshot in cls._tls_candidates(root):
                with contextlib.suppress(OSError):
                    cert = (snapshot / SERVER_CERT).stat()
                    if generation is None or (
                        not os.path.samestat(generation, cert)
                        or generation.st_mtime_ns != cert.st_mtime_ns
                    ):
                        current = load(snapshot)
                        generation = cert
                    break
            if current is not None:
                connection.context = current

        current.sni_callback = select_certificate
        return current

    @classmethod
    def wake(cls, ready: "asyncio.Future[None]") -> None:
        """Resolves `ready` once, when the socket became readable."""
        if not ready.done():
            ready.set_result(None)

    @classmethod
    def is_tls(cls, first: bytes) -> bool:
        """True when a connection's first byte starts a TLS handshake rather than plain HTTP."""
        return bool(first) and first[0] == TLS_HANDSHAKE

    @classmethod
    async def peek(cls, connection: socket.socket) -> bytes:
        """The connection's first byte, left in place for whoever reads it next.

        Args:
            connection: An accepted, non-blocking socket.

        Returns:
            bytes: One byte, or nothing when the client closed first.
        """
        loop = asyncio.get_running_loop()
        while True:
            try:
                return connection.recv(1, socket.MSG_PEEK)
            except (BlockingIOError, InterruptedError):
                pass
            ready: asyncio.Future[None] = loop.create_future()
            try:
                loop.add_reader(connection.fileno(), cls.wake, ready)
            except NotImplementedError:
                await asyncio.to_thread(select.select, [connection], [], [], SNIFF_TIMEOUT_S)
                continue
            try:
                await ready
            finally:
                loop.remove_reader(connection.fileno())
