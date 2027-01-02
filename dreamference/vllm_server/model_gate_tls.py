r"""The node's own certificate authority and the gate's TLS (specs/DREAMFERENCE_AUTH.md §6).

Disk protocol for the gate and the web writer (spec §5, steps 6 and 7):

* Hold an exclusive file lock on `generation.lock` from the reads (including
  names and the due check) through publication. Create it with mode 0600.
  On Unix use flock, as Rust File::lock does. Keep the lock inode across
  publications. The host TLS directory and the gate's staged TLS directory
  each have their own lock. Staging selects the host snapshot after taking
  the stage lock.
* The host's `generations/<id>` holds `ca.pem`, `ca.key`, `server.pem` and
  `server.key`. Generation IDs are UUIDs written as 32 lowercase hex digits.
  Directories are mode 0700 and files 0600 on Unix. A staged generation holds
  the same files except `ca.key` and has its own pointer and history.
* A first authority uses P-256 and lasts 30 calendar years. Reissue it with
  the same key, subject and constraints when its start is later than now or
  when at most 855 days remain. A leaf is due when its names differ, it cannot
  be checked, its start is later than now, at most 30 days remain, or it ends
  after the authority. Both start one day before issue. The leaf ends on the
  earlier of issue plus 825 days and the authority's end.
* `last-look` is a replaced ASCII line `<epoch> <held>\n`, where the fields
  are UTC seconds and 0 or 1. A missing or malformed record counts as none.
  A backward look against a record with flag 0 writes the same timestamp
  with flag 1 and holds. The next look writes the new timestamp with flag 0
  and proceeds. Before BUILD_NOT_BEFORE (1798761600) hold renewal regardless
  of the record. A fresh identity can still be issued before that time.
  On hold return the first checked snapshot valid at now, then the best
  checked pair (or the existing source if it has no usable leaf). Warn
  that the clock caused the hold.
* Write generation files via `.<name>.new`, fsync each file, then rename it.
  Check the CA, its self-signature, the leaf's signature and the matching
  public keys. Write `validity` as the inclusive intersection of the CA and
  leaf dates, two decimal UTC seconds separated by a space and terminated
  by a newline. If retaining a checked earlier generation, write its ID
  and a newline to `previous`. Flush the generation and its parent. Prepare
  the previous pointer at `.current.rollback`, if any. Switch by renaming
  `.current.new` (a relative link to `generations/<id>`) onto `current`.
  Flush the root. On a flush error restore the rollback pointer or remove
  the first pointer. Create or repair compatibility links `current/<name>`
  via `.<name>.new` only after a checked generation is current.
* A writer checks real flat files beside `current` too: 0.9.12 may have
  replaced a key and rewritten the leaf through its alias. Check the whole
  flat set (regular files or the expected compatibility links) and publish
  a durable copy before replacing any of those files with aliases. An
  intact flat authority can sign a replacement for a broken leaf. A
  materialized `current` directory is directly readable after a restore.
  At publication move materialized current, rollback and temporary pointer
  directories into the generation directory before replacing them. During
  the switch gap readers can recover a whole generation.
* Pin a snapshot path once and read its files together. Follow the
  `previous` chain only through plain generation directories with valid IDs.
  Stop at a missing target, malformed ID or cycle. Skip unusable pairs.
  The gate prefers snapshots valid now and tries the other candidates,
  including ones without valid date metadata, afterwards. Its container
  uses OpenSSL to load the trust file and check that the leaf and its key
  fit. A writer also verifies the chain and the authority's key. If the
  pointer is missing or dangling, try checked flat files and recover from
  complete generations. Within each group (validity metadata present, then
  missing or damaged) try chain tips before referenced generations and
  order by validity start, end and then ID.
  An interrupted first issue can retry with a new key until its authority
  is committed. Afterwards a missing authority is an error, never a new key.
* `authority-commit` in the host directory records that commitment: a
  regular file, mode 0600 on Unix, whose content is `1\n`. Its presence
  counts, whatever it holds. The staged directory has none. A writer that
  finds no such entry when it is about to switch `current` flushes the
  checked generation directory, then `generations/`. It writes the record
  via `.authority-commit.new`, flushes the file, renames it and flushes the
  host directory. Only then does it prepare the rollback pointer and switch
  `current`. So a cut before the record leaves no committed authority, and
  a cut after it leaves a whole generation that recovery finds without
  pointers or `validity`. The record is never rewritten or removed.
* Keep the history, including the previous pair for clock correction, and
  leave unreachable directories in place. There is no automatic pruning in
  this step. With a usable current pointer, unreachable directories are
  ignored by the normal reader. Keep `generation.lock` out of any future
  cleanup.
* Windows form: `current` is a regular file containing the ID and a
  newline, replaced atomically. The lock is an exclusive LockFileEx lock on
  `generation.lock` from offset zero: Python locks one byte through the CRT,
  Rust's File::lock locks the whole range, and the two exclude each other.
  The readers recognize the regular pointer as well as the Unix link. Both
  writers use compatibility copies on Windows, skip the directory flush and
  leave the files the access rules of the folder they are in. This form has
  not been proven on a Windows computer yet.
* Use the same DNS name set in both writers, including the full hostname,
  to avoid repeated renewal where both writers run.

The gate's container imports this module without third-party packages.
"""

import asyncio
import contextlib
import datetime
import hashlib
import importlib
import ipaddress
import logging
import os
import re
import select
import socket
import ssl
import stat
import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from cryptography import x509

_LOG = logging.getLogger(__name__)
WINDOWS_OS: Final[str] = "nt"
_WINDOWS: Final[bool] = os.name == WINDOWS_OS

TLS_VALID: Final = "valid"
TLS_EXPIRED: Final = "expired"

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
AUTHORITY_COMMIT: Final[str] = "authority-commit"
GENERATION_NAME_LENGTH: Final[int] = 32
GENERATION_NAME_CHARS: Final[str] = "0123456789abcdef"
# Earliest build of this generation protocol.
BUILD_NOT_BEFORE: Final[int] = 1798761600  # 2027-01-01 UTC
CA_YEARS: Final[int] = 30
SERVER_DAYS: Final[int] = 825
# A server certificate this close to its end is issued again (by the same CA).
RENEW_DAYS: Final[int] = 30
LOOPBACK_NAME: Final[str] = "localhost"
# The characters of an overlay name, as the web writer takes them.
OVERLAY_NAME: Final = re.compile(r"[a-z0-9.-]+")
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
        overlay = cls._recorded_overlay_name()
        if overlay:
            wanted.append(overlay)
        return list(dict.fromkeys(wanted))

    @classmethod
    def _recorded_overlay_name(cls) -> str | None:
        """The overlay name for the certificate, by the web writer's rule.

        That is `recorded_overlay_name` and `kept_overlay_name` in cli.rs. A phone knows the
        recorded name, so a `ragon-` name stays also when this node's id is lost or another one.
        `vpn_name`, what this node answers to, is stricter.
        """
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.remote.remote_record_error import RemoteRecordError
        from dreamference.remote.remote_settings import NODE_PEER_PREFIX, RemoteSettings

        try:
            record = RemoteSettings.read()
        except RemoteRecordError as error:
            _LOG.error(f"❌ {error}. The gate's certificate keeps the overlay name it has.")
            return cls._certified_overlay_name()
        if not record or record.get("node_peer") is not True:
            return None
        name = str(record.get("overlay_name") or "").strip().lower()
        node_id = NodeIdentity.read()
        own = name.startswith(NODE_PEER_PREFIX) or (
            node_id is not None and name.split(".", 1)[0].endswith(f"-{node_id}")
        )
        return name if own and name.count(".") and OVERLAY_NAME.fullmatch(name) else None

    @classmethod
    def _certified_overlay_name(cls) -> str | None:
        """The overlay name on the server certificate this node has: both writers put it after loopback."""
        covered = cls._certified_names()
        after = covered[covered.index(LOOPBACK_NAME) :] if LOOPBACK_NAME in covered else []
        return next(
            (name for name in after if name.count(".") and not name.endswith(".local")), None
        )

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
        from dreamference.remote.remote_settings import NODE_PEER_PREFIXES

        if not node_id:
            return None
        starts = tuple(f"{prefix}{node_id.lower()}." for prefix in NODE_PEER_PREFIXES)
        ours = [
            name
            for name in cls._certified_names()
            if name.startswith(starts) and not name.endswith(".local")
        ]
        return ours[0] if ours else None

    @classmethod
    def _certified_names(cls) -> list[str]:
        """The DNS names on the server certificate this node has; none when it cannot be read."""
        from cryptography import x509

        try:
            folder = next(cls.snapshots(cls.directory()), cls.directory())
            leaf = x509.load_pem_x509_certificate((folder / SERVER_CERT).read_bytes())
            return leaf.extensions.get_extension_for_class(
                x509.SubjectAlternativeName
            ).value.get_values_for_type(x509.DNSName)
        except (OSError, ValueError, x509.ExtensionNotFound):
            return []

    @staticmethod
    @contextlib.contextmanager
    def generation_lock(folder: Path) -> Iterator[None]:
        """Use the same interprocess lock as the web writer."""
        if not folder.is_dir():
            folder.mkdir(mode=PRIVATE_DIR_MODE, parents=True, exist_ok=True)
        fd = os.open(folder / "generation.lock", os.O_RDWR | os.O_CREAT, PRIVATE_MODE)
        with os.fdopen(fd, "r+b") as lock:
            if _WINDOWS:
                msvcrt = importlib.import_module("msvcrt")
                # A byte-range lock can extend beyond EOF. Closing releases it.
                msvcrt.locking(lock.fileno(), msvcrt.LK_LOCK, 1)
            else:
                import fcntl

                fcntl.flock(lock, fcntl.LOCK_EX)
                if folder.stat().st_mode & 0o077:
                    folder.chmod(PRIVATE_DIR_MODE)
            yield

    @staticmethod
    def _generation_name(name: str) -> bool:
        return len(name) == GENERATION_NAME_LENGTH and all(
            char in GENERATION_NAME_CHARS for char in name
        )

    @staticmethod
    def _real_directory(path: Path) -> bool:
        try:
            meta = path.lstat()
        except FileNotFoundError:
            return False
        return stat.S_ISDIR(meta.st_mode) and not (
            getattr(meta, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
        )

    @classmethod
    def _current_snapshot(cls, folder: Path) -> Path | None:
        current = folder / CURRENT
        if cls._real_directory(current):
            return current  # Backup tools can materialize the link as a directory.
        try:
            if current.is_symlink():
                target = current.readlink()
                name = target.name if target.parent == Path(GENERATIONS) else ""
            elif stat.S_ISREG(current.lstat().st_mode):
                with current.open("rb") as record:
                    name = (
                        record.read(GENERATION_NAME_LENGTH + 2).decode("ascii").removesuffix("\n")
                    )
            else:
                return None
        except (OSError, ValueError):
            return None
        return cls._generation_path(folder, name)

    @classmethod
    def _generation_path(cls, folder: Path, name: str) -> Path | None:
        parent = folder / GENERATIONS
        path = parent / name
        if cls._generation_name(name) and cls._real_directory(parent) and cls._real_directory(path):
            return path
        return None

    @staticmethod
    def _previous_name(snapshot: Path) -> str:
        record = snapshot / "previous"
        try:
            if record.is_symlink():
                return ""
            with record.open("rb") as handle:
                return handle.read(GENERATION_NAME_LENGTH + 2).decode("ascii").removesuffix("\n")
        except (OSError, ValueError):
            return ""

    @classmethod
    def _history(cls, folder: Path, snapshot: Path | None) -> Iterator[Path]:
        seen = set()
        while snapshot is not None and snapshot not in seen:
            seen.add(snapshot)
            yield snapshot
            snapshot = cls._generation_path(folder, cls._previous_name(snapshot))

    @classmethod
    def _generation_dirs(cls, folder: Path) -> Iterator[Path]:
        parent = folder / GENERATIONS
        if cls._real_directory(parent):
            yield from (path for path in parent.iterdir() if cls._real_directory(path))

    @classmethod
    def _recovery_candidates(cls, folder: Path) -> Iterator[Path]:
        candidates = {
            path: cls._validity(path)
            for path in cls._generation_dirs(folder)
            if cls._generation_name(path.name)
        }
        parents = {cls._previous_name(path) for path in candidates}

        def order(path: Path) -> tuple[bool, bool, tuple[int, int], str]:
            validity = candidates[path]
            return validity is not None, path.name not in parents, validity or (0, 0), path.name

        yield from sorted(candidates, key=order, reverse=True)

    @classmethod
    def _has_flat_files(cls, folder: Path) -> bool:
        return any(
            (folder / name).is_file() and not (folder / name).is_symlink() for name in HOST_FILES
        )

    @classmethod
    def snapshots(cls, folder: Path) -> Iterator[Path]:
        """Try flat legacy writes, the current chain, or recovery when the pointer is lost."""
        current = cls._current_snapshot(folder)
        # Windows compatibility copies are refreshed after the pointer switch.
        if (not _WINDOWS or current is None) and cls._has_flat_files(folder):
            yield folder
        if current is None:
            yield from cls._recovery_candidates(folder)
        else:
            yield from cls._history(folder, current)

    @classmethod
    def staged_leaf_path(cls, gate_dir: Path) -> Path | None:
        """Find the public leaf in the committed staged generation or legacy directory."""
        folder = gate_dir / STAGED_DIR
        leaf = folder / SERVER_CERT
        if leaf.is_symlink():
            if leaf.readlink() != Path(CURRENT) / SERVER_CERT:
                return None
            snapshot = cls._current_snapshot(folder)
            return snapshot / SERVER_CERT if snapshot is not None else None
        snapshot = cls._current_snapshot(folder)
        if _WINDOWS and snapshot is not None:
            return snapshot / SERVER_CERT
        return leaf

    @staticmethod
    def _flush_directory(folder: Path) -> None:
        directory_flag = getattr(os, "O_DIRECTORY", None)
        if directory_flag is None:
            return
        fd = os.open(folder, os.O_RDONLY | directory_flag)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)

    @staticmethod
    def _write_durable(path: Path, data: bytes) -> None:
        temporary = path.with_name(f".{path.name}.new")
        with contextlib.suppress(FileNotFoundError):
            temporary.unlink()
        fd = os.open(
            temporary,
            os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0),
            PRIVATE_MODE,
        )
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
    def _aliases(cls, folder: Path, snapshot: Path, files: tuple[str, ...]) -> None:
        for name in files:
            if _WINDOWS:
                alias = folder / name
                data = (snapshot / name).read_bytes()
                if alias.is_symlink() or not alias.is_file() or alias.read_bytes() != data:
                    cls._write_durable(alias, data)
            else:
                cls._link(folder / name, Path(CURRENT) / name)

    @classmethod
    def _save_materialized_pointer(cls, pointer: Path) -> Path | None:
        if not cls._real_directory(pointer):
            return None
        restored = pointer.parent / GENERATIONS / uuid.uuid4().hex
        pointer.replace(restored)
        return restored

    @classmethod
    def _point_to(cls, pointer: Path, snapshot: Path) -> None:
        cls._save_materialized_pointer(pointer.with_name(f".{pointer.name}.new"))
        if _WINDOWS:
            cls._write_durable(pointer, f"{snapshot.name}\n".encode("ascii"))
        else:
            cls._link(pointer, snapshot.relative_to(pointer.parent))

    @classmethod
    def _switch(
        cls, folder: Path, snapshot: Path, files: tuple[str, ...], previous: Path | None
    ) -> None:
        current = folder / CURRENT
        rollback = folder / ".current.rollback"
        marker = folder / AUTHORITY_COMMIT
        if files == HOST_FILES and not os.path.lexists(marker):
            # Record the checked authority before exposing it through current.
            # A recovered generation may have been interrupted before its directory flush.
            cls._flush_directory(snapshot)
            cls._flush_directory(snapshot.parent)
            cls._write_durable(marker, b"1\n")
            cls._flush_directory(folder)
        # A materialized pointer must be moved aside before a file can replace it.
        restored = cls._save_materialized_pointer(current)
        previous = previous or restored
        if previous is not None:
            cls._save_materialized_pointer(rollback)
            cls._point_to(rollback, previous)
        cls._point_to(current, snapshot)
        try:
            cls._flush_directory(folder)
        except OSError:
            if previous is not None:
                rollback.replace(current)
            else:
                current.unlink()
            raise

    @classmethod
    def _publish(
        cls, folder: Path, snapshot: Path, files: tuple[str, ...], previous: Path | None
    ) -> None:
        ca, leaf = cls._checked_pair(snapshot)
        start = max(ca.not_valid_before_utc, leaf.not_valid_before_utc)
        end = min(ca.not_valid_after_utc, leaf.not_valid_after_utc)
        validity = f"{int(start.timestamp())} {int(end.timestamp())}\n"
        cls._write_durable(snapshot / "validity", validity.encode("ascii"))
        if previous is not None:
            cls._write_durable(snapshot / "previous", f"{previous.name}\n".encode("ascii"))
        cls._flush_directory(snapshot)
        cls._flush_directory(snapshot.parent)
        cls._switch(folder, snapshot, files, previous)
        # A previous release can leave a regular key alongside the links. Leave
        # those files alone until the checked copy has been published.
        cls._aliases(folder, snapshot, files)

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
        except (InvalidSignature, TypeError, UnsupportedAlgorithm, x509.ExtensionNotFound) as exc:
            raise ValueError("invalid node TLS chain") from exc

    @staticmethod
    def _validity(snapshot: Path) -> tuple[int, int] | None:
        try:
            start, end = map(int, (snapshot / "validity").read_text(encoding="ascii").split())
        except (OSError, ValueError):
            return None
        return (start, end) if start <= end else None

    @classmethod
    def _valid_at(cls, snapshot: Path, epoch: int) -> bool:
        validity = cls._validity(snapshot)
        return validity is not None and validity[0] <= epoch <= validity[1]

    @classmethod
    def _clock_holds(cls, folder: Path, epoch: int) -> bool:
        if epoch < BUILD_NOT_BEFORE:
            _LOG.warning("Node TLS renewal held: the clock is before the build date")
            return True
        record = folder / "last-look"
        try:
            last, held = map(int, record.read_text(encoding="ascii").split())
            if last < 0 or held not in (0, 1):
                raise ValueError("invalid TLS clock record")
        except (FileNotFoundError, ValueError):
            last, held, valid_record = epoch, 0, False
        else:
            valid_record = True
        if epoch < last and not held:
            cls._write_durable(record, f"{last} 1\n".encode())
            cls._flush_directory(folder)
            _LOG.warning("Node TLS renewal held: the clock is earlier than the last look")
            return True
        if epoch != last or held or not valid_record:
            cls._write_durable(record, f"{epoch} 0\n".encode())
            cls._flush_directory(folder)
        return False

    @classmethod
    def _copy_generation(cls, source: Path, target: Path, files: tuple[str, ...]) -> None:
        for name in files:
            cls._write_durable(target / name, (source / name).read_bytes())

    @classmethod
    def _identity_files(cls, folder: Path, source: Path, files: tuple[str, ...]) -> bool:
        for name in files:
            path = source / name
            if path.is_symlink():
                if source != folder or path.readlink() != Path(CURRENT) / name:
                    return False
                target = cls._current_snapshot(folder)
                if target is None:
                    return False
                path = target / name
                if path.is_symlink():
                    return False
            if not path.is_file():
                return False
        return True

    @classmethod
    def _usable_pair(cls, folder: Path, source: Path, files: tuple[str, ...]) -> bool:
        try:
            if not cls._identity_files(folder, source, files):
                return False
            cls._checked_pair(source)
        except (OSError, ValueError):
            return False
        return True

    @classmethod
    def _committed_pair(cls, folder: Path, files: tuple[str, ...]) -> Path | None:
        return next(
            (
                path
                for path in cls._history(folder, cls._current_snapshot(folder))
                if path.parent == folder / GENERATIONS and cls._usable_pair(folder, path, files)
            ),
            None,
        )

    @classmethod
    def _adopt(
        cls, folder: Path, source: Path, files: tuple[str, ...], previous: Path | None
    ) -> Path:
        # Only a checked copy may displace files left by the old writer.
        if previous is not None and all(
            (source / name).read_bytes() == (previous / name).read_bytes() for name in files
        ):
            cls._restore_pointer(folder, previous, files)
            return previous
        snapshot = cls._new_generation(folder)
        cls._copy_generation(source, snapshot, files)
        cls._publish(folder, snapshot, files, previous)
        return snapshot

    @classmethod
    def _restore_pointer(cls, folder: Path, source: Path, files: tuple[str, ...]) -> None:
        if cls._current_snapshot(folder) != source:
            cls._switch(folder, source, files, source)
        cls._aliases(folder, source, files)

    @classmethod
    def _authority_source(cls, folder: Path, now: datetime.datetime) -> Path:
        # A rooted or flat authority can sign a replacement for a broken leaf.
        # Orphaned generations must be complete before they can supply a key.
        current = cls._current_snapshot(folder)
        for source in (folder, *cls._history(folder, current)):
            if cls._identity_files(folder, source, (CA_CERT, CA_KEY)):
                try:
                    cls._authority_due(source, now)
                except (OSError, TypeError, ValueError):
                    continue
                return source
        # Older publications may only have pointers, flat files or generation records.
        if any(
            os.path.lexists(folder / name)
            for name in (AUTHORITY_COMMIT, CURRENT, ".current.rollback", CA_CERT, CA_KEY)
        ) or any(
            os.path.lexists(snapshot / record)
            for snapshot in cls._generation_dirs(folder)
            if cls._generation_name(snapshot.name)
            for record in ("validity", "previous")
        ):
            raise ValueError(f"{folder}: no usable node TLS authority key and certificate")
        return folder

    @classmethod
    def _ensure_locked(cls, folder: Path, wanted: list[str], now: datetime.datetime) -> Path:
        usable = (
            path for path in cls.snapshots(folder) if cls._usable_pair(folder, path, HOST_FILES)
        )
        stable = next(usable, None)
        source = stable if stable is not None else cls._authority_source(folder, now)
        old_authority = (source / CA_KEY).is_file()
        epoch = int(now.timestamp())
        if (old_authority or epoch >= BUILD_NOT_BEFORE) and cls._clock_holds(folder, epoch):
            if cls._valid_at(source, epoch):
                return source
            return next((snap for snap in usable if cls._valid_at(snap, epoch)), source)

        renew_ca = cls._authority_due(source, now)
        if stable is not None:
            if source.parent == folder / GENERATIONS:
                cls._restore_pointer(folder, source, HOST_FILES)
            else:
                source = cls._adopt(
                    folder, source, HOST_FILES, cls._committed_pair(folder, HOST_FILES)
                )
        if not renew_ca and not cls.needs_server_certificate(source, wanted, now=now):
            return folder

        snapshot = cls._new_generation(folder)
        if renew_ca:
            cls.create_ca(snapshot, previous=source, now=now)
        else:
            cls._copy_generation(source, snapshot, (CA_CERT, CA_KEY))
        previous = source if stable is not None else None
        cls.create_server_certificate(snapshot, wanted, now=now)
        cls._publish(folder, snapshot, HOST_FILES, previous)
        return folder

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
        with cls.generation_lock(folder):
            return cls._ensure_locked(
                folder, names or cls.names(), now or datetime.datetime.now(datetime.UTC)
            )

    @classmethod
    def ensure_with_leaf_change(cls, folder: Path) -> tuple[Path, str]:
        """Check the node identity and report the change made under the writer lock."""
        with cls.generation_lock(folder):
            previous = None
            with contextlib.suppress(FileNotFoundError):
                previous = (folder / SERVER_CERT).read_bytes()
            source = cls._ensure_locked(folder, cls.names(), datetime.datetime.now(datetime.UTC))
            if source != folder:
                return source, "kept the available certificate because the clock needs checking"
            if previous is None:
                return source, "created"
            status = "renewed" if previous != (source / SERVER_CERT).read_bytes() else "current"
            return source, status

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
        fd = os.open(
            staging, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0), PRIVATE_MODE
        )
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
        staging.replace(path)

    @classmethod
    def _authority_due(cls, folder: Path, now: datetime.datetime) -> bool:
        from cryptography import x509
        from cryptography.exceptions import InvalidSignature, UnsupportedAlgorithm
        from cryptography.hazmat.primitives import serialization

        if not (folder / CA_CERT).exists():
            return True
        ca = x509.load_pem_x509_certificate((folder / CA_CERT).read_bytes())
        key: Any = serialization.load_pem_private_key((folder / CA_KEY).read_bytes(), None)
        if key.public_key() != ca.public_key():
            raise ValueError("the node authority key does not match its certificate")
        try:
            ca.verify_directly_issued_by(ca)
            if not ca.extensions.get_extension_for_class(x509.BasicConstraints).value.ca:
                raise ValueError("the node authority is not a CA")
        except (InvalidSignature, UnsupportedAlgorithm, x509.ExtensionNotFound) as exc:
            raise ValueError("invalid node TLS authority") from exc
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
        with cls.generation_lock(target):
            source = next(
                (
                    path
                    for path in cls.snapshots(folder)
                    if cls._usable_pair(folder, path, STAGED_FILES)
                ),
                None,
            )
            if source is None:
                _LOG.warning("Could not stage node TLS from disk: no usable pair in %s", folder)
                return cls.server_context(target) is not None
            prior = next(
                (
                    path
                    for path in cls.snapshots(target)
                    if cls._usable_pair(target, path, STAGED_FILES)
                ),
                None,
            )
            if prior is not None:
                if prior.parent != target / GENERATIONS:
                    prior = cls._adopt(
                        target, prior, STAGED_FILES, cls._committed_pair(target, STAGED_FILES)
                    )
                else:
                    cls._restore_pointer(target, prior, STAGED_FILES)
                if all(
                    (prior / name).read_bytes() == (source / name).read_bytes()
                    for name in STAGED_FILES
                ):
                    return True
            snapshot = cls._new_generation(target)
            cls._copy_generation(source, snapshot, STAGED_FILES)
            cls._publish(target, snapshot, STAGED_FILES, prior)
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
        with contextlib.suppress(OSError, ValueError):
            for snapshot in cls.snapshots(folder):
                if not cls._identity_files(folder, snapshot, STAGED_FILES):
                    continue
                if cls._valid_at(snapshot, epoch):
                    yield snapshot
                else:
                    outside_window.append(snapshot)
        yield from outside_window

    @classmethod
    def staged_validity(cls, folder: str | Path | None) -> str:
        """Report the time window of the staged TLS pair the gate would select."""
        if not folder:
            return "unknown"
        now = datetime.datetime.now(datetime.UTC).timestamp()
        for snapshot in cls._tls_candidates(Path(folder)):
            bounds = cls._validity(snapshot)
            if bounds is None:
                # The flat layout from older releases did not record its validity window.
                try:
                    decoder = importlib.import_module("_ssl")._test_decode_cert
                    chain = [decoder(str(snapshot / name)) for name in (CA_CERT, SERVER_CERT)]
                    bounds = (
                        max(ssl.cert_time_to_seconds(cert["notBefore"]) for cert in chain),
                        min(ssl.cert_time_to_seconds(cert["notAfter"]) for cert in chain),
                    )
                except (OSError, KeyError, ValueError):
                    continue
            start, end = bounds
            if now >= end:
                return TLS_EXPIRED
            return TLS_VALID if now >= start else "not yet valid"
        return "unknown"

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
