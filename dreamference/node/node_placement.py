"""Provisioning of the gate's placement files: `placement.json`, the pair keys and the node CAs.

REMOTE_SESSIONS §7.2. The gate's container mounts its state folder read-only, so the host writes
everything it needs there: `placement.json` and, under `placement/`, one CA certificate per node
it dials. The file's `ca_file` paths are the paths inside the container.

Nothing here talks to another node. Pairing (a later row) hands a pair key and a CA certificate
from one node to the other; this module turns what it receives into files, refuses anything the
gate would not accept (a file the gate cannot use makes it refuse every attach, so it is never
written), and removes the lot to return the node to single-node behaviour.
"""

import contextlib
import heapq
import ipaddress
import json
import os
import re
import secrets
import shutil
import ssl
import stat
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.node_placement_error import PlacementRefusedError
from dreamference.node.node_placement_plan import Provision
from dreamference.node.node_placement_record import NodeRecord
from dreamference.vllm_server import model_gate_io
from dreamference.vllm_server.model_gate import CONTAINER_STATE_DIR, GATE_DIR
from dreamference.vllm_server.model_gate_placement import (
    MAX_PEERS,
    PLACEMENT_FILE,
    PRIMARY,
    SECONDARY,
    GatePlacement,
)

CA_DIR: Final[str] = "placement"
KEY_BYTES: Final[int] = 32
NODE_ID: Final[re.Pattern[str]] = re.compile(r"^[a-z0-9][a-z0-9-]{0,62}$")
CGNAT: Final[ipaddress.IPv4Network] = ipaddress.IPv4Network("100.64.0.0/10")
LOCAL_SUFFIXES: Final[tuple[str, ...]] = (".local", ".lan", ".home.arpa")
MIN_PORT: Final[int] = 1
MAX_PORT: Final[int] = 65535
DOT: Final[str] = "."
PRIVATE_MARK: Final[str] = "PRIVATE KEY"
LOCK_FILE: Final[str] = ".placement.lock"
GENERATION_PREFIX: Final[str] = "g-"
CA_SUFFIX: Final[str] = ".pem"
GRACE_S: Final[int] = 24 * 3600  # on-disk grace for previous versions
MAX_KEPT: Final[int] = 8  # most unreferenced-but-recent CA folders or files kept at all


class NodePlacement:
    """Writes and removes a node's placement files."""

    @classmethod
    def new_pair_key(cls) -> str:
        """A fresh random pair key (hex), shared by the two nodes of one pair."""
        return secrets.token_hex(KEY_BYTES)

    @classmethod
    def local_host(cls, host: str) -> bool:
        """True when a host name or address is on this network or the overlay, never the internet.

        Loopback, private, link-local and overlay (100.64/10) addresses, and the names mDNS and
        home networks use (`.local`, `.lan`, `.home.arpa`); a bare label is a LAN name too.
        """
        try:
            address = ipaddress.ip_address(host)
        except ValueError:
            name = host.lower().rstrip(".")
            return DOT not in name or name.endswith(LOCAL_SUFFIXES)
        if isinstance(address, ipaddress.IPv4Address) and address in CGNAT:
            return True
        return address.is_loopback or address.is_private or address.is_link_local

    @classmethod
    def check_ca(cls, pem: bytes) -> None:
        """Refuses anything that is not exactly one PEM certificate."""
        try:
            if len(pem) > model_gate_io.CA_LIMIT:
                raise ValueError("CA exceeds the size limit")
            text = pem.decode("ascii")
            if text.count("-----BEGIN CERTIFICATE-----") != 1 or PRIVATE_MARK in text:
                raise ValueError("not one certificate")
            ssl.PEM_cert_to_DER_cert(text.strip())
            # The gate's own loader: one parsed certificate that is a CA, or it is refused.
            context = ssl.create_default_context(cadata=text)
            if context.cert_store_stats().get("x509_ca") != 1:
                raise ValueError("not a CA certificate")
        except (UnicodeDecodeError, ValueError, ssl.SSLError) as exc:
            raise PlacementRefusedError("the CA is not one PEM certificate") from exc

    @classmethod
    def record_of(cls, other: NodeRecord, generation: str) -> dict[str, Any]:
        """One validated node entry for the placement document.

        The CA goes into the folder of this generation, which no earlier file shares.
        """
        if not NODE_ID.fullmatch(other.node_id):
            raise PlacementRefusedError(f"node id {other.node_id!r} is not a plain lower-case name")
        if not other.host or not cls.local_host(other.host):
            raise PlacementRefusedError(
                f"{other.node_id}: {other.host!r} is not on the local network or the overlay"
            )
        if isinstance(other.port, bool) or not MIN_PORT <= other.port <= MAX_PORT:
            raise PlacementRefusedError(f"{other.node_id}: bad port")
        if GatePlacement.key_of(other.key) is None:
            raise PlacementRefusedError(
                f"{other.node_id}: the pair key is not 16 or more bytes of hex"
            )
        cls.check_ca(other.ca_pem)
        record: dict[str, Any] = {
            "node_id": other.node_id,
            "host": other.host,
            "port": other.port,
            "ca_file": f"{CONTAINER_STATE_DIR}/{CA_DIR}/{generation}/{other.node_id}.pem",
            "key": other.key,
        }
        if other.server_name:
            record["server_name"] = other.server_name
        if other.models is not None:
            record["models"] = list(other.models)
        return record

    @classmethod
    def document(cls, plan: Provision, generation: str) -> dict[str, Any]:
        """The `placement.json` object for a plan, or `PlacementRefusedError`."""
        if not NODE_ID.fullmatch(plan.node_id):
            raise PlacementRefusedError("this node's id is not a plain lower-case name")
        if plan.role not in (PRIMARY, SECONDARY):
            raise PlacementRefusedError("the role is neither primary nor secondary")
        if plan.role == SECONDARY and len(plan.others) != 1:
            raise PlacementRefusedError("a secondary is paired with exactly one primary")
        if len(plan.others) > MAX_PEERS:
            raise PlacementRefusedError("too many paired nodes")
        ids = [other.node_id for other in plan.others]
        if plan.node_id in ids or len(set(ids)) != len(ids):
            raise PlacementRefusedError("node ids must be distinct")
        # Compared as the gate decodes them: `AB..` and `ab..` are one key.
        keys = [GatePlacement.key_of(other.key) or other.key for other in plan.others]
        if len(set(keys)) != len(keys):
            raise PlacementRefusedError("every pair needs its own key")
        records = [cls.record_of(other, generation) for other in plan.others]
        data: dict[str, Any] = {
            "node_id": plan.node_id,
            "role": plan.role,
            "capacity": plan.capacity,
        }
        if plan.models is not None:
            data["models"] = list(plan.models)
        if plan.role == SECONDARY:
            data["key"] = records[0].pop("key")
            data["primary"] = records[0]
        else:
            data["peers"] = records
        if GatePlacement.parse(json.loads(json.dumps(data))) is None:
            raise PlacementRefusedError("the gate would not accept this placement")
        return data

    @classmethod
    @contextlib.contextmanager
    def locked(cls, gate_dir: Path) -> Iterator[None]:
        """Holds the writers' lock of the gate folder: one provision or removal at a time."""
        gate_dir.mkdir(parents=True, exist_ok=True)
        lock = gate_dir / LOCK_FILE
        flags = os.O_RDWR | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        try:
            fd = os.open(lock, flags | os.O_CREAT | os.O_EXCL, 0o600)
        except FileExistsError:
            fd = os.open(lock, flags)
        with os.fdopen(fd, "r+b") as handle:
            info = lock.lstat()
            if not stat.S_ISREG(info.st_mode) or not os.path.samestat(info, os.fstat(fd)):
                raise PlacementRefusedError("unusable placement lock")
            FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @classmethod
    def provision(cls, plan: Provision, gate_dir: Path = GATE_DIR) -> Path:
        """Writes this generation's CA files, then `placement.json` (private, atomically).

        Every generation's CA files sit in a folder of their own that is never rewritten, and
        `placement.json` names that folder, so the one atomic switch of `placement.json` moves
        routing and trust together: a reader sees the old pair or the new pair, never a mix, and
        an interrupted writer leaves the old pair working. Everything is checked first; on any
        refusal the new folder is removed and the existing files stay as they were. Writers are
        serialized. The previous generation is kept for readers still holding the old file.

        Returns:
            Path: `placement.json`.
        """
        with cls.locked(gate_dir):
            root = gate_dir / CA_DIR
            root.mkdir(mode=0o700, exist_ok=True)
            generation = GENERATION_PREFIX + secrets.token_hex(16)
            data = cls.document(plan, generation)
            encoded = (json.dumps(data, indent=2) + "\n").encode()
            if len(encoded) > model_gate_io.STATE_LIMIT:
                raise PlacementRefusedError("placement exceeds the size limit")
            target = gate_dir / PLACEMENT_FILE
            held = cls.referenced(target)
            cls.publish_generation(plan, root, generation, target, encoded)
            cls.prune(root, {generation} | held)
            return target

    @classmethod
    def publish_generation(
        cls, plan: Provision, root: Path, generation: str, target: Path, encoded: bytes
    ) -> None:
        """Publish the document only after its complete generation is in place."""
        with model_gate_io.directory_fd(root) as root_fd:
            folder = Path(generation) if root_fd is not None else root / generation
            os.mkdir(folder, mode=0o700, dir_fd=root_fd)
            try:
                cls.stage_cas(plan, folder, root_fd)
                if root_fd is not None and not os.path.samestat(root.lstat(), os.fstat(root_fd)):
                    raise PlacementRefusedError("placement CA folder changed during staging")
                model_gate_io.write_private(target, encoded)
            except BaseException:
                shutil.rmtree(folder, dir_fd=root_fd, ignore_errors=True)
                raise

    @classmethod
    def stage_cas(cls, plan: Provision, folder: Path, parent: int | None) -> None:
        """Create private files exclusively inside the unpublished generation."""
        with model_gate_io.directory_fd(folder, parent) as directory:
            for other in plan.others:
                name = Path(f"{other.node_id}.pem")
                path = name if directory is not None else folder / name
                fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600, dir_fd=directory)
                with os.fdopen(fd, "wb") as stream:
                    stream.write(other.ca_pem)

    @classmethod
    def referenced(cls, path: Path) -> set[str]:
        """The names under the CA folder that a placement file points at (empty when unusable)."""
        try:
            data = json.loads(model_gate_io.read_regular(path, model_gate_io.STATE_LIMIT))
        except (OSError, ValueError, RecursionError):
            return set()
        if not isinstance(data, dict):
            return set()
        peers = data.get("peers")
        records = [data.get("primary"), *(peers if isinstance(peers, list) else [])]
        prefix = f"{CONTAINER_STATE_DIR}/{CA_DIR}/"
        names: set[str] = set()
        for record in records:
            ca_file = record.get("ca_file") if isinstance(record, dict) else None
            if isinstance(ca_file, str) and ca_file.startswith(prefix):
                head = ca_file[len(prefix) :].split("/", 1)[0]
                if head and head not in (".", ".."):
                    names.add(head)
        return names

    @classmethod
    def prune(cls, root: Path, keep: set[str], now: float | None = None) -> None:
        """Retire old on-disk CA material. Gate snapshots own their loaded TLS contexts.

        Kept: what the current file and the one it replaced point at (`keep`), and anything
        younger than `GRACE_S` (a reader may hold an older file across several switches, and a
        flat file of an old version across the first upgrade), newest `MAX_KEPT` of those.
        An abandoned folder of a crashed writer is not counted as the previous generation.
        """
        if root.is_symlink() or not root.is_dir():
            return
        stamp = time.time() if now is None else now
        recent: list[tuple[int, Path]] = []
        with (
            model_gate_io.directory_fd(root) as directory,
            os.scandir(root if directory is None else directory) as entries,
        ):
            for entry in entries:
                name = entry.name
                if name in keep or not (
                    name.startswith(GENERATION_PREFIX) or name.endswith(CA_SUFFIX)
                ):
                    continue
                try:
                    modified = entry.stat(follow_symlinks=False).st_mtime_ns
                except FileNotFoundError:
                    continue
                path = Path(name) if directory is not None else root / name
                if stamp - modified / 1e9 > GRACE_S:
                    cls.discard(path, directory)
                    continue
                heapq.heappush(recent, (modified, path))
                if len(recent) > MAX_KEPT:
                    cls.discard(heapq.heappop(recent)[1], directory)

    @classmethod
    def discard(cls, path: Path, directory: int | None) -> None:
        """Unlink a retired file or link, or remove a retired directory under its pinned parent."""
        try:
            os.unlink(path, dir_fd=directory)
        except (IsADirectoryError, PermissionError):
            shutil.rmtree(path, dir_fd=directory, ignore_errors=True)
        except FileNotFoundError:
            pass

    @classmethod
    def remove(cls, gate_dir: Path = GATE_DIR) -> bool:
        """Back to a single node: removes `placement.json`, the CA files and the last-node table."""
        with cls.locked(gate_dir):
            found = (gate_dir / PLACEMENT_FILE).exists()
            for name in (PLACEMENT_FILE, "placement-last.json"):
                with contextlib.suppress(FileNotFoundError):
                    (gate_dir / name).unlink()
            shutil.rmtree(gate_dir / CA_DIR, ignore_errors=True)
        return found

    @classmethod
    def destinations(cls, gate_dir: Path = GATE_DIR) -> list[tuple[str, str, int, bool]]:
        """The nodes this node dials: (node id, host, port, on the local network), from the file.

        Empty without a file or when the file is unusable (the gate then dials nobody). A
        primary's peers, or a secondary's primary.
        """
        config = GatePlacement(str(gate_dir)).config()
        if config is None:
            return []
        targets = [peer.target for peer in config.peers.values()]
        if config.primary is not None:
            targets.append(config.primary)
        return [(t.node_id, t.host, t.port, cls.local_host(t.host)) for t in targets]
