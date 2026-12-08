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
import ipaddress
import json
import re
import secrets
import shutil
import ssl
from pathlib import Path
from typing import Any, Final

from dreamference.node.node_placement_error import PlacementRefusedError
from dreamference.node.node_placement_plan import Provision
from dreamference.node.node_placement_record import NodeRecord
from dreamference.vllm_server.model_gate import CONTAINER_STATE_DIR, GATE_DIR
from dreamference.vllm_server.model_gate_placement import (
    PLACEMENT_FILE,
    PRIMARY,
    SECONDARY,
    GatePlacement,
)
from dreamference.vllm_server.model_gate_tls import ModelGateTls

CA_DIR: Final[str] = "placement"
KEY_BYTES: Final[int] = 32
NODE_ID: Final[re.Pattern[str]] = re.compile(r"^[a-z0-9][a-z0-9-]{0,62}\Z")
CGNAT: Final[ipaddress.IPv4Network] = ipaddress.IPv4Network("100.64.0.0/10")
LOCAL_SUFFIXES: Final[tuple[str, ...]] = (".local", ".lan", ".home.arpa")
MIN_PORT: Final[int] = 1
MAX_PORT: Final[int] = 65535
DOT: Final[str] = "."
PRIVATE_MARK: Final[str] = "PRIVATE KEY"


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
            text = pem.decode("ascii")
            if text.count("-----BEGIN CERTIFICATE-----") != 1 or PRIVATE_MARK in text:
                raise ValueError("not one certificate")
            ssl.PEM_cert_to_DER_cert(text.strip())
        except (UnicodeDecodeError, ValueError) as exc:
            raise PlacementRefusedError("the CA is not one PEM certificate") from exc

    @classmethod
    def record_of(cls, other: NodeRecord, gate_dir: Path) -> dict[str, Any]:
        """One node's entry for `placement.json`, after the checks; its CA is written to disk."""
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
        folder = gate_dir / CA_DIR
        folder.mkdir(parents=True, exist_ok=True)
        ModelGateTls.write_private(folder / f"{other.node_id}.pem", other.ca_pem)
        record: dict[str, Any] = {
            "node_id": other.node_id,
            "host": other.host,
            "port": other.port,
            "ca_file": f"{CONTAINER_STATE_DIR}/{CA_DIR}/{other.node_id}.pem",
            "key": other.key,
        }
        if other.server_name:
            record["server_name"] = other.server_name
        if other.models is not None:
            record["models"] = list(other.models)
        return record

    @classmethod
    def document(cls, plan: Provision, gate_dir: Path) -> dict[str, Any]:
        """The `placement.json` object for a plan, or `PlacementRefusedError`."""
        if not NODE_ID.fullmatch(plan.node_id):
            raise PlacementRefusedError("this node's id is not a plain lower-case name")
        if plan.role not in (PRIMARY, SECONDARY):
            raise PlacementRefusedError("the role is neither primary nor secondary")
        if plan.role == SECONDARY and len(plan.others) != 1:
            raise PlacementRefusedError("a secondary is paired with exactly one primary")
        ids = [other.node_id for other in plan.others]
        if plan.node_id in ids or len(set(ids)) != len(ids):
            raise PlacementRefusedError("node ids must be distinct")
        keys = [other.key for other in plan.others]
        if len(set(keys)) != len(keys):
            raise PlacementRefusedError("every pair needs its own key")
        records = [cls.record_of(other, gate_dir) for other in plan.others]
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
    def provision(cls, plan: Provision, gate_dir: Path = GATE_DIR) -> Path:
        """Writes the CA files, then `placement.json` (private, atomically); returns its path.

        Everything is checked first. On any refusal nothing is left half-written: the CA files
        this call made are removed and an existing `placement.json` stays as it was.
        """
        folder = gate_dir / CA_DIR
        before = {p.name: p.read_bytes() for p in folder.glob("*.pem")} if folder.is_dir() else {}
        try:
            data = cls.document(plan, gate_dir)
            gate_dir.mkdir(parents=True, exist_ok=True)
            target = gate_dir / PLACEMENT_FILE
            ModelGateTls.write_private(target, (json.dumps(data, indent=2) + "\n").encode())
        except Exception:
            cls.restore(folder, before)
            raise
        wanted = {f"{other.node_id}.pem" for other in plan.others}
        for stale in set(before) - wanted:
            with contextlib.suppress(OSError):
                (folder / stale).unlink()
        return target

    @classmethod
    def restore(cls, folder: Path, before: dict[str, bytes]) -> None:
        """Puts the CA folder back as it was."""
        if folder.is_dir():
            for path in folder.glob("*.pem"):
                if path.name not in before:
                    path.unlink(missing_ok=True)
        for name, data in before.items():
            ModelGateTls.write_private(folder / name, data)

    @classmethod
    def remove(cls, gate_dir: Path = GATE_DIR) -> bool:
        """Back to a single node: removes `placement.json`, the CA files and the last-node table."""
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
        try:
            data = json.loads((gate_dir / PLACEMENT_FILE).read_text())
        except (OSError, ValueError):
            return []
        config = GatePlacement.parse(data) if isinstance(data, dict) else None
        if config is None:
            return []
        targets = [peer.target for peer in config.peers.values()]
        if config.primary is not None:
            targets.append(config.primary)
        return [(t.node_id, t.host, t.port, cls.local_host(t.host)) for t in targets]
