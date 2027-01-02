"""The mutual TLS link between a primary and its nodes (specs/DREAMFERENCE_FRONTDOOR.md R35).

The primary's authority signs both ends. Its key is root's alone and is used only through the
root helper (`ClusterAuthority`); this module only reads what it issued. Each side holds two
files, which one rename replaces together (`ClusterGenerations`), so a reader never sees half of a
change:

- `node.pem` on a node, `primary.pem` on the primary: the side's own key and certificate.
- `trust.pem` on both: the authority's certificate and its revocation list.

A node's certificate is for a server only. The primary's is for a client too. So the node port
refuses another node's certificate in the handshake, by its purpose, as it refuses no
certificate, another authority's and a revoked one.

At import it uses the standard library only and nothing of Ragon, so the gate's container can load
this one file beside `model_gate_tls.py`.
"""

import binascii
import contextlib
import os
import ssl
import time
from collections.abc import Callable
from pathlib import Path
from typing import TYPE_CHECKING, Final, TypedDict

if TYPE_CHECKING:
    from cryptography import x509

DIRECTORY: Final[str] = "~/.local/share/dreamference/cluster-tls"
# An installed Mac node keeps it in its service's folder instead (`STATE_DIR` of `macos_launchd.rs`).
MAC_SERVICE_DIRECTORY: Final[str] = (
    "/Library/Application Support/Ragon/node/.local/share/dreamference/cluster-tls"
)
NODE_FILE: Final[str] = "node.pem"
PRIMARY_FILE: Final[str] = "primary.pem"
TRUST_FILE: Final[str] = "trust.pem"
CRL_BEGIN: Final[str] = "-----BEGIN X509 CRL-----"
# The DER tags that are looked for in a certificate and a revocation list.
DER_INTEGER: Final[int] = 0x02
DER_TIMES: Final[tuple[int, int]] = (0x17, 0x18)
DER_SEQUENCE: Final[int] = 0x30
# Beside the certificate from the moment a pairing closed this machine until it leaves its cluster:
# a certificate or a setting that is lost opens no port (`NodePrimaryOnly`).
PAIRED_FILE: Final[str] = "paired"
# The generations of the files above (`ClusterGenerations`): the link to the current one, and in each
# when it is good (two numbers, or that it is revoked) and which earlier ones may be used beside it.
GENERATIONS: Final[str] = "generations"
CURRENT: Final[str] = "current"
VALIDITY: Final[str] = "validity"
REVOKED: Final[str] = "revoked"
KEPT: Final[str] = "kept"
# The model port's own certificate (`ModelGateTls`) and the name it is shown for at the door.
GATE_CERTIFICATE: Final[str] = "server.pem"
GATE_KEY: Final[str] = "server.key"
GATE_PROOF_NAME: Final[str] = "localhost"
# The name in a node's certificate is made from its id, not from its address, which may change.
NODE_SUFFIX: Final[str] = ".node.ragon.internal"
MAX_LABEL: Final[int] = 63
# A certificate this close to its end is replaced (they are issued for 825 days).
RENEW_DAYS: Final[int] = 60
DAY_S: Final[int] = 86400
PRIVATE_MODE: Final[int] = 0o600
PRIVATE_DIR_MODE: Final[int] = 0o700
OK: Final[str] = "ok"
RENEW: Final[str] = "renew"
EXPIRED: Final[str] = "expired"
MISSING: Final[str] = "missing"
Generation = tuple[tuple[int, int], ...]


class ClusterTlsError(Exception):
    """The link has no usable certificate or trust. Never a reason to go on without TLS."""


class CertificateStatus(TypedDict):
    """One certificate of this machine, for the health checks."""

    role: str
    state: str
    days_left: int | None


class ClusterTls:
    """Makes the two TLS contexts of the link and tells how long the certificates last."""

    @classmethod
    def directory(cls) -> Path:
        """Returns the folder of this machine's certificates, resolved at call time."""
        return Path(DIRECTORY).expanduser()

    @classmethod
    def chain(cls, home: Path) -> list[Path]:
        """Returns the generations in a folder that may be used: the current one, then what it keeps.

        It is the folder itself when its files are no links, as an older version wrote them, or
        when one was deleted: what its owner took away does not come back from a generation.
        """
        found: list[Path] = []
        names = {path.name for path in (home / CURRENT).glob("*.pem")}
        names |= {name for name in (NODE_FILE, PRIMARY_FILE, TRUST_FILE) if (home / name).exists()}
        if not all((home / name).is_symlink() for name in names):
            return [home]
        with contextlib.suppress(OSError, ValueError):
            current = home / GENERATIONS / (home / CURRENT).readlink().name
            if (current / TRUST_FILE).is_file():
                found.append(current)
                for name in (current / KEPT).read_text("ascii").split():
                    found.append(home / GENERATIONS / Path(name).name)
        return found or [home]

    @classmethod
    def folder(cls, home: Path) -> Path:
        """Returns where the files to use now are: the latest generation that is good at this moment.

        After a wrong clock that is an earlier one than the current (CR-14), before anything was
        looked at or renewed. Without a good one it is the current one.
        """
        return cls._good(cls.chain(home))

    @classmethod
    def _good(cls, chain: list[Path]) -> Path:
        for folder in chain:
            with contextlib.suppress(OSError, ValueError):
                start, end = map(int, (folder / VALIDITY).read_text("ascii").split())
                if start <= time.time() < end:
                    return folder
        return chain[0]

    @classmethod
    def _paths(cls, folder: Path | None, name: str) -> tuple[Path, Path]:
        home = folder or cls.directory()
        used = cls.folder(home) if (home / name).exists() else home
        return used / name, used / TRUST_FILE

    @classmethod
    def used(cls, folder: Path | None, name: str) -> tuple[Path, Path, Path]:
        """Returns what the link works with now: the pair, its authority's text and the list's file.

        There is one list for all kept pairs, the current generation's, so a pair that comes back
        with the clock never brings an older one (CR-30).

        Args:
            folder: The certificates' folder; `directory()` when None.
            name: The pair's file name.

        Raises:
            ClusterTlsError: The list revokes the pair.
        """
        home = folder or cls.directory()
        chain = cls.chain(home) if (home / name).exists() else [home]
        good = cls._good(chain)
        with contextlib.suppress(OSError):
            if (good / VALIDITY).read_text("ascii").strip() == REVOKED:
                raise ClusterTlsError("the cluster certificate is revoked")
        paths = good / name, good / TRUST_FILE, chain[0] / TRUST_FILE
        if good != home:
            return paths

        # Flat files have no validity marker. Older trust files may have no list either.
        with contextlib.suppress(OSError, ValueError, IndexError):
            if cls._serial(paths[0].read_bytes()) in cls._listed(paths[2].read_bytes()):
                raise ClusterTlsError("the cluster certificate is revoked")
        return paths

    # Both are read with the standard library, all that the gate's container has. They only compare
    # numbers: whether the files are whole and signed is for OpenSSL, which loads them next.
    @classmethod
    def _serial(cls, pem: bytes) -> bytes:
        """Returns the serial number of a file's first certificate, encoded; empty without one."""
        signed = cls._elements(cls._body(pem, "CERTIFICATE"))[0][1]
        return next((value for tag, value in cls._elements(signed) if tag == DER_INTEGER), b"")

    @classmethod
    def _listed(cls, pem: bytes) -> set[bytes]:
        """Returns the serial numbers in a file's revocation list, encoded; empty without a list."""
        if CRL_BEGIN.encode("ascii") not in pem:
            return set()
        fields = cls._elements(cls._elements(cls._body(pem, "X509 CRL"))[0][1])
        # The rows are the one sequence after the list's dates, and absent when nothing is revoked.
        dated = max(at for at, (tag, _) in enumerate(fields) if tag in DER_TIMES)
        rows = [value for tag, value in fields[dated + 1 :] if tag == DER_SEQUENCE]
        return {cls._elements(row)[0][1] for _, row in cls._elements(b"".join(rows))}

    @classmethod
    def _body(cls, pem: bytes, kind: str) -> bytes:
        """Returns what the outer sequence of the first PEM block of a kind holds."""
        text = pem.partition(f"-----BEGIN {kind}-----".encode("ascii"))[2]
        text, end, _ = text.partition(f"-----END {kind}-----".encode("ascii"))
        if not end:
            raise ValueError(f"no whole {kind}")
        return cls._elements(binascii.a2b_base64(text))[0][1]

    @staticmethod
    def _elements(der: bytes) -> list[tuple[int, bytes]]:
        """Returns the tag and the content of each element in DER data."""
        found, at = [], 0
        while at < len(der):
            tag, size, at = der[at], der[at + 1], at + 2
            if size & 0x80:
                digits = size & 0x7F
                size, at = int.from_bytes(der[at : at + digits], "big"), at + digits
            if at + size > len(der):
                raise ValueError("an element is cut off")
            found.append((tag, der[at : at + size]))
            at += size
        return found

    @classmethod
    def has_node_files(cls, folder: Path | None = None) -> bool:
        """Whether this machine has a node's certificate, so opens a port for its primary."""
        home = folder or cls.directory()
        return all((home / name).is_file() for name in (NODE_FILE, TRUST_FILE))

    @classmethod
    def node_name(cls, node_id: str) -> str:
        """Returns the name in a node's certificate: the `server_hostname` to connect with.

        Raises:
            ClusterTlsError: For an id that cannot be a DNS label.
        """
        plain = node_id.replace("-", "")
        if (
            not (plain.isascii() and plain.isalnum())
            or len(node_id) > MAX_LABEL
            or node_id != node_id.strip("-")
        ):
            raise ClusterTlsError(f"not a node id: {node_id!r}")
        return f"{node_id}{NODE_SUFFIX}"

    @classmethod
    def node_server_context(cls, folder: Path | None = None) -> ssl.SSLContext:
        """Makes the context of a node's port, which accepts its primary's certificate only.

        It is live: new files are read at the next handshake, so a revocation or a renewal needs
        no restart, and files that are gone (the node was removed) end every new handshake.
        Connections already open are not closed by it.

        Args:
            folder: The certificates' folder; `directory()` unless named.

        Raises:
            ClusterTlsError: When a file is missing or unusable.
        """
        paths = cls.used(folder, NODE_FILE)
        generation = cls._generation(paths)
        current = cls._context(True, *paths)

        def select(
            connection: ssl.SSLObject | ssl.SSLSocket, _name: str | None, _context: ssl.SSLContext
        ) -> int | None:
            nonlocal current, generation
            try:
                paths = cls.used(folder, NODE_FILE)
                found = cls._generation(paths)
                if found != generation:
                    current = cls._context(True, *paths)
                    generation = found
            except ClusterTlsError:
                return ssl.ALERT_DESCRIPTION_INTERNAL_ERROR
            connection.context = current
            return None

        current.sni_callback = select
        return current

    @classmethod
    def primary_client_context(cls, folder: Path | None = None) -> ssl.SSLContext:
        """Makes the context with which the primary calls its nodes.

        Connect with `server_hostname=node_name(node_id)`, whatever the address is: another
        node's certificate is then refused. It is a snapshot: make a new one when `generation()`
        changes.

        Args:
            folder: The certificates' folder; `directory()` unless named.

        Raises:
            ClusterTlsError: When a file is missing or unusable.
        """
        return cls._context(False, *cls.used(folder, PRIMARY_FILE))

    @classmethod
    def door_server_context(
        cls,
        folder: Path | None = None,
        gate: Path | None = None,
        vpn_name: Callable[[], str | None] = lambda: None,
    ) -> ssl.SSLContext:
        """Makes the context of the primary's door: HTTPS for every client, asking for no certificate.

        It is live like the node port's: a certificate issued or renewed later is used from the
        next handshake on. Until there is one, and past its end, every handshake ends with an alert.

        A client that asks for the name `localhost`, which no certificate of the cluster has, is
        shown the model port's own certificate: from before the door it may know that authority
        alone, and with the model port closed (tracker #2047) it can prove this machine only here.
        So is one that asks for this machine's own name on the VPN: there a client holds the
        machine against that authority alone (tracker #2186).

        Args:
            folder: The certificates' folder; `directory()` unless named.
            gate: The folder of the model port's certificate; without one it is never shown.
            vpn_name: Says this machine's name on the VPN, asked when a client names a machine
                there; None while it has none.
        """
        held: dict[str, tuple[Generation, ssl.SSLContext]] = {}
        ends: dict[Generation, float] = {}

        def fresh() -> ssl.SSLContext:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            # Other tools connect here too, and not all of them know TLS 1.3.
            context.minimum_version = ssl.TLSVersion.TLSv1_2
            context.set_alpn_protocols(["http/1.1"])
            return context

        def live(certificate: Path, key: Path | None = None) -> ssl.SSLContext:
            found = cls._generation((certificate, key or certificate))
            name = certificate.name
            if name not in held or held[name][0] != found:
                loaded = fresh()
                loaded.load_cert_chain(certificate, key)
                held[name] = found, loaded
            return held[name][1]

        def select(
            connection: ssl.SSLObject | ssl.SSLSocket, name: str | None, _context: ssl.SSLContext
        ) -> int | None:
            if gate and name and name in (GATE_PROOF_NAME, vpn_name()):
                with contextlib.suppress(ClusterTlsError, OSError):
                    connection.context = live(gate / GATE_CERTIFICATE, gate / GATE_KEY)
                    return None
            try:
                pair = cls.used(folder, PRIMARY_FILE)[0]
                found = cls._generation((pair,))
                if found not in ends:
                    ends.clear()
                    ends[found] = cls.not_after(pair)
                if ends[found] <= time.time():
                    return ssl.ALERT_DESCRIPTION_INTERNAL_ERROR
                connection.context = live(pair)
            except (ClusterTlsError, OSError):
                return ssl.ALERT_DESCRIPTION_INTERNAL_ERROR
            return None

        first = fresh()
        first.sni_callback = select
        return first

    @classmethod
    def authority_pem(cls, folder: Path | None = None) -> str:
        """Returns the authority's certificate alone (PEM), which a client trusts at its first contact.

        Raises:
            ClusterTlsError: When this machine has none.
        """
        try:
            text = cls._paths(folder, TRUST_FILE)[1].read_text("ascii")
            start = text.index(ssl.PEM_HEADER)
            return text[start : text.index(ssl.PEM_FOOTER, start) + len(ssl.PEM_FOOTER)] + "\n"
        except (OSError, ValueError) as error:
            raise ClusterTlsError(f"the cluster has no authority here: {error}") from error

    @classmethod
    def generation(cls, folder: Path | None = None) -> Generation:
        """Returns a value that changes when the primary's certificate or the trust changes.

        Raises:
            ClusterTlsError: When a file is missing or the certificate is revoked.
        """
        return cls._generation(cls.used(folder, PRIMARY_FILE))

    @staticmethod
    def _generation(paths: tuple[Path, ...]) -> Generation:
        try:
            found = [path.stat() for path in paths]
        except OSError as error:
            raise ClusterTlsError(f"the cluster certificate is missing: {error}") from error
        return tuple((info.st_ino, info.st_mtime_ns) for info in found)

    @staticmethod
    def _context(server: bool, own: Path, trust: Path, listed: Path) -> ssl.SSLContext:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER if server else ssl.PROTOCOL_TLS_CLIENT)
        # Both ends are Ragon. No session is resumed: a resumed one skips the revocation list.
        context.minimum_version = ssl.TLSVersion.TLSv1_3
        if server:
            context.num_tickets = 0
        context.verify_mode = ssl.CERT_REQUIRED
        context.verify_flags |= ssl.VERIFY_CRL_CHECK_LEAF | ssl.VERIFY_X509_STRICT
        try:
            context.load_cert_chain(own)
            # A kept pair is checked against its own authority's text too. That text's list stays
            # out: with two lists OpenSSL may take either.
            authority = trust.read_text("ascii").partition(CRL_BEGIN)[0]
            context.load_verify_locations(listed, cadata=None if trust == listed else authority)
        except (OSError, ValueError) as error:  # ssl.SSLError is an OSError
            raise ClusterTlsError(f"the cluster certificate is unusable: {error}") from error
        return context

    @classmethod
    def status(
        cls, folder: Path | None = None, now: float | None = None
    ) -> list[CertificateStatus]:
        """Tells how long this machine's certificates last, so that an end is never a surprise.

        Args:
            folder: The certificates' folder; `directory()` unless named.
            now: The time to compare with; the clock unless given.

        Returns:
            list[CertificateStatus]: One row for each certificate this machine holds and one for
            the authority. `state` is `ok`, `renew` (due, still valid), `expired` or `missing`
            (also for a file that cannot be read). Without any certificate: one `missing` row.
        """
        home = folder or cls.directory()
        clock = time.time() if now is None else now
        rows = [
            cls._row(role, cls._paths(home, name)[0], clock)
            for role, name in (("node", NODE_FILE), ("primary", PRIMARY_FILE))
            if (home / name).exists()
        ]
        if not rows:
            return [{"role": "link", "state": MISSING, "days_left": None}]
        return [*rows, cls._row("authority", cls._paths(home, TRUST_FILE)[1], clock)]

    @classmethod
    def _row(cls, role: str, path: Path, clock: float) -> CertificateStatus:
        try:
            end = cls.not_after(path)
        except ClusterTlsError:
            return {"role": role, "state": MISSING, "days_left": None}
        left = end - clock
        state = EXPIRED if left <= 0 else RENEW if left < RENEW_DAYS * DAY_S else OK
        return {"role": role, "state": state, "days_left": int(left // DAY_S)}

    @staticmethod
    def not_after(path: Path) -> float:
        """Returns when the certificate in a file ends, in seconds since 1970.

        Raises:
            ClusterTlsError: When the file holds no readable certificate.
        """
        from cryptography import x509

        try:
            certificate = x509.load_pem_x509_certificate(path.read_bytes())
        except (OSError, ValueError) as error:
            raise ClusterTlsError(f"no certificate in {path.name}: {error}") from error
        return certificate.not_valid_after_utc.timestamp()

    @staticmethod
    def valid_now(*certificates: "x509.Certificate") -> bool:
        """Tells whether each certificate has started and not ended, by this machine's clock."""
        now = time.time()
        return all(
            each.not_valid_before_utc.timestamp() <= now < each.not_valid_after_utc.timestamp()
            for each in certificates
        )

    @classmethod
    def write(cls, path: Path, data: bytes) -> None:
        """Replaces a file in one rename; it is never readable by others, not for a moment."""
        path.parent.mkdir(parents=True, exist_ok=True)
        path.parent.chmod(PRIVATE_DIR_MODE)
        staging = path.with_name(f".{path.name}.{os.getpid()}.{time.monotonic_ns()}.tmp")
        try:
            fd = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_EXCL, PRIVATE_MODE)
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
                handle.flush()
                os.fsync(handle.fileno())
            staging.replace(path)
        finally:
            staging.unlink(missing_ok=True)
