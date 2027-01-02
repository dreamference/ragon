"""The generations of a machine's cluster certificate: key, certificate and trust as one (CR-12).

`generations/<id>` holds a whole one: the pair (`node.pem` or `primary.pem`), `trust.pem`,
`validity` (when both certificates are good, in seconds) and `previous` (the id of the one before
it). The link `current` names the one in use and is changed in one rename; the files' usual names
are links through it. A machine whose files are from before this has them taken over first.

A renewal by a wrong clock must not cost the pair that is good at the right time (CR-14), so an
earlier generation stays until a better use of its room is certain: it is another authority's, its
certificate is revoked, or a later one holds the same. Each has the newest revocation list, so going
back to one lets nobody in again (CR-30). `ClusterTls.folder` picks the one that is good now.
"""

import contextlib
import os
import shutil
import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import Final

from cryptography import x509
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.serialization import load_pem_private_key

from dreamference.config.file_lock import FileLock
from dreamference.node.cluster_tls import (
    CURRENT,
    GENERATIONS,
    NODE_FILE,
    PREVIOUS,
    PRIMARY_FILE,
    TRUST_FILE,
    VALIDITY,
    ClusterTls,
    ClusterTlsError,
)

CRL_BEGIN: Final[str] = "-----BEGIN X509 CRL-----"
LOCK: Final[str] = "generation.lock"
PAIRS: Final[tuple[str, ...]] = (NODE_FILE, PRIMARY_FILE)
# Windows gives links to administrators only: there each file is replaced by itself.
WINDOWS_OS: Final[str] = "nt"
LINKS: Final[bool] = os.name != WINDOWS_OS
Files = dict[str, bytes]


class ClusterGenerations:
    """Writes the generations of one folder; every change is one step for its readers."""

    @classmethod
    def publish(cls, home: Path, trust: str, name: str = "", pair: bytes = b"") -> None:
        """Makes a trust text current, with a new pair or with the one that is in use.

        The newest revocation list goes into the generations that are kept first, the one in use
        last, so a stop never leaves an older list behind a newer one.

        Args:
            home: The certificates' folder.
            trust: The authority's certificate and its list (PEM).
            name: The pair's file name.
            pair: Its key and certificate (PEM); none when only the trust changed.

        Raises:
            ClusterTlsError: For a pair that is not this authority's or not of one key.
            OSError: When it could not be written; what was in use still is.
        """
        if pair and not cls._fits(pair, trust):
            raise ClusterTlsError("the key, the certificate and the authority do not fit")
        with cls._locked(home):
            if LINKS:
                cls._adopt(home)
            listed = cls._relist(home, trust)
            held = cls._files(cls._used(home))
            if not LINKS or not (pair or held):
                cls._plain(home, {**({name: pair} if pair else {}), TRUST_FILE: listed})
                return
            wanted = {**held, TRUST_FILE: listed, **({name: pair} if pair else {})}
            if wanted != held:
                cls._make(home, wanted)
            cls._link(home)
            cls._tidy(home)

    @classmethod
    def recover(cls, home: Path) -> None:
        """Makes the generation that is good now the current one again, after a wrong clock.

        The one it replaces stays behind it: this clock may be the wrong one.
        """
        if (good := ClusterTls.folder(home)) not in (home, ClusterTls.chain(home)[0]):
            with cls._locked(home):
                cls._make(home, cls._files(good))
                cls._tidy(home)

    @classmethod
    def prune(cls, home: Path) -> None:
        """Deletes every generation once a pair was taken from the folder, and so each of its keys.

        What the folder still has, such as the trust text, stays as a file of its own.
        """
        if not (home / GENERATIONS).is_dir():
            return
        with cls._locked(home):
            held = cls._files(cls._current(home))
            if held and all((home / name).is_symlink() for name in held if name in PAIRS):
                return
            linked = [home / name for name in held if (home / name).is_symlink()]
            cls._plain(home, {path.name: path.read_bytes() for path in linked})
            (home / CURRENT).unlink(missing_ok=True)
            shutil.rmtree(home / GENERATIONS)

    @classmethod
    def serves(cls, home: Path, name: str, trust: str) -> bool:
        """Whether the pair in use may go on under a trust text: also when there is none yet."""
        path = home / name
        if not path.is_file():
            return True
        pair = path.read_bytes()
        return cls._fits(pair, trust) and not cls._revoked({name: pair}, trust)

    @staticmethod
    @contextlib.contextmanager
    def _locked(home: Path) -> Iterator[None]:
        home.mkdir(parents=True, exist_ok=True)
        with os.fdopen(os.open(home / LOCK, os.O_RDWR | os.O_CREAT, 0o600), "r+b") as lock:
            FileLock.lock(lock)
            yield

    @staticmethod
    def _current(home: Path) -> Path | None:
        found = Path(os.path.realpath(home / CURRENT))
        return found if found.parent.name == GENERATIONS and found.is_dir() else None

    @staticmethod
    def _plain(home: Path, files: Files) -> None:
        """Writes the folder's files as files of their own, those that are not so already."""
        for path, data in ((home / name, data) for name, data in files.items()):
            if path.is_symlink() or not path.is_file() or path.read_bytes() != data:
                ClusterTls.write(path, data)

    @staticmethod
    def _used(home: Path) -> Path | None:
        """Returns the current generation when the folder's files are its links, all of them."""
        return first if (first := ClusterTls.chain(home)[0]) != home else None

    @staticmethod
    def _files(folder: Path | None) -> Files:
        return {path.name: path.read_bytes() for path in folder.glob("*.pem")} if folder else {}

    @classmethod
    def _adopt(cls, home: Path) -> None:
        """Takes over files that an older version wrote, when they fit; their text stays the same."""
        names = [name for name in PAIRS if (home / name).is_file()]
        flat = {name: (home / name).read_bytes() for name in names}
        if not flat or not (home / TRUST_FILE).is_file() or cls._used(home):
            return
        trust = (home / TRUST_FILE).read_bytes()
        if all(cls._fits(pair, trust.decode("ascii", "replace")) for pair in flat.values()):
            cls._make(home, {**flat, TRUST_FILE: trust})
            cls._link(home)

    @classmethod
    def _make(cls, home: Path, files: Files) -> None:
        """Writes a generation, flushes it and makes it the current one in one rename."""
        before, folder = cls._used(home), home / GENERATIONS / uuid.uuid4().hex
        (home / GENERATIONS).mkdir(mode=0o700, exist_ok=True)
        for name, data in files.items():
            ClusterTls.write(folder / name, data)
        dated = [x509.load_pem_x509_certificate(data) for data in files.values()]
        start = max(each.not_valid_before_utc for each in dated).timestamp()
        end = min(each.not_valid_after_utc for each in dated).timestamp()
        ClusterTls.write(folder / VALIDITY, f"{int(start)} {int(end)}\n".encode("ascii"))
        if before:
            ClusterTls.write(folder / PREVIOUS, f"{before.name}\n".encode("ascii"))
        cls._flush(folder)
        cls._flush(folder.parent)
        cls._point(home / CURRENT, f"{GENERATIONS}/{folder.name}")

    @classmethod
    def _link(cls, home: Path) -> None:
        """Gives the files their usual names; the trust first, so a pair never waits for its own."""
        for name in sorted(cls._files(cls._current(home)), key=lambda name: name != TRUST_FILE):
            cls._point(home / name, f"{CURRENT}/{name}")

    @classmethod
    def _point(cls, path: Path, target: str) -> None:
        if path.is_symlink() and path.readlink() == Path(target):
            return
        staging = path.with_name(f".{path.name}.new")
        staging.unlink(missing_ok=True)
        staging.symlink_to(target)
        staging.replace(path)
        cls._flush(path.parent)

    @staticmethod
    def _flush(folder: Path) -> None:
        fd = os.open(folder, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)

    @classmethod
    def _relist(cls, home: Path, trust: str) -> bytes:
        """Gives every kept generation of this authority the newest list; returns the new text.

        One whose own certificate that list revokes is left: it goes when it is no longer used.
        """
        key, kept = cls._authority(trust), {}
        for folder in ClusterTls.chain(home):
            with contextlib.suppress(OSError, ValueError):  # Damaged, or none yet.
                text = (folder / TRUST_FILE).read_text("ascii")
                if cls._authority(text) == key and cls._number(text) >= 0:
                    kept[folder] = text
        newest = max((trust, *kept.values()), key=cls._number)
        listed = CRL_BEGIN + newest.partition(CRL_BEGIN)[2]
        for folder, text in reversed(kept.items()):
            own = text.partition(CRL_BEGIN)[0] + listed
            if folder != home and own != text and not cls._revoked(cls._files(folder), own):
                ClusterTls.write(folder / TRUST_FILE, own.encode("ascii"))
        return (trust.partition(CRL_BEGIN)[0] + listed).encode("ascii")

    @classmethod
    def _tidy(cls, home: Path) -> None:
        """Takes what can serve no more out of the chain, then deletes all that is not in it."""
        chain = ClusterTls.chain(home)
        now = (chain[0] / TRUST_FILE).read_text("ascii")
        kept, seen = [], []
        for folder in chain:
            files = cls._files(folder)
            text = files[TRUST_FILE].decode("ascii")
            same = {**files, TRUST_FILE: text.partition(CRL_BEGIN)[0].encode("ascii")}
            good = cls._authority(text) == cls._authority(now) and not cls._revoked(files, now)
            if folder == chain[0] or (good and same not in seen):
                kept.append(folder)
                seen.append(same)
        for folder, before in zip(kept, [*kept[1:], None], strict=True):
            record, name = folder / PREVIOUS, f"{before.name}\n" if before else ""
            if not name:
                record.unlink(missing_ok=True)
            elif not record.is_file() or record.read_text("ascii") != name:
                ClusterTls.write(record, name.encode("ascii"))
        for folder in (home / GENERATIONS).iterdir():
            if folder not in kept:
                shutil.rmtree(folder, ignore_errors=True)  # The next change tries again.

    @staticmethod
    def _authority(trust: str) -> object:
        return x509.load_pem_x509_certificate(trust.encode("ascii")).public_key()

    @staticmethod
    def _list(trust: str) -> x509.CertificateRevocationList:
        return x509.load_pem_x509_crl((CRL_BEGIN + trust.partition(CRL_BEGIN)[2]).encode("ascii"))

    @classmethod
    def _number(cls, trust: str) -> int:
        return cls._list(trust).extensions.get_extension_for_class(x509.CRLNumber).value.crl_number

    @classmethod
    def _revoked(cls, files: Files, trust: str) -> bool:
        listed = cls._list(trust)
        return any(
            listed.get_revoked_certificate_by_serial_number(
                x509.load_pem_x509_certificate(pair).serial_number
            )
            for name, pair in files.items()
            if name in PAIRS
        )

    @staticmethod
    def _fits(pair: bytes, trust: str) -> bool:
        """Whether a key and its certificate belong together and to the authority of a trust."""
        try:
            leaf = x509.load_pem_x509_certificate(pair)
            leaf.verify_directly_issued_by(x509.load_pem_x509_certificate(trust.encode("ascii")))
            return load_pem_private_key(pair, None).public_key() == leaf.public_key()
        except (InvalidSignature, TypeError, ValueError):
            return False


__all__ = ["CRL_BEGIN", "ClusterGenerations"]
