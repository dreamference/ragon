"""Publish the model gate's public leaf from a normal, host-key-pinned pairing info exchange."""

import contextlib
import json
import os
import stat
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final, TypeGuard

from dreamference.node.node_pairing import NodePairing

MIN_KEY_FIELDS: Final[int] = 3
MAX_LEAF: Final[int] = 8192
MAX_PROOF: Final[int] = 16 * 1024
MAX_PORT: Final[int] = 65535


def _read_regular_bytes(path: Path, limit: int) -> bytes | None:
    """Read at most `limit` bytes from a non-symlink regular file without blocking."""
    flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
    with os.fdopen(os.open(path, flags), "rb") as source:
        if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
            return None
        raw = source.read(limit + 1)
    return raw if len(raw) <= limit else None


def _valid_proof_fields(
    proof: object, node: str, record_stamp: list[int], identity: list[int]
) -> TypeGuard[dict[str, Any]]:
    if not isinstance(proof, dict):
        return False
    port = proof.get("port")
    leaf = proof.get("leaf")
    keys = proof.get("keys")
    return (
        proof.get("node") == node
        and type(port) is int
        and 1 <= port <= MAX_PORT
        and isinstance(leaf, str)
        and 0 < len(leaf) <= MAX_LEAF
        and proof.get("record") == record_stamp
        and proof.get("identity") == identity
        and isinstance(keys, list)
        and bool(keys)
        and all(isinstance(item, str) for item in keys)
    )


def _stamp(path: Path) -> list[int]:
    """Identify this incarnation of a local pairing file, including atomic replacements."""
    stat = path.stat()
    return [stat.st_dev, stat.st_ino, stat.st_ctime_ns]


def _pinned_keys(alias: str) -> list[str]:
    """Select the node's explicit pins, including an OpenSSH-hashed alias."""
    result = subprocess.run(
        ["ssh-keygen", "-F", alias, "-f", str(NodePairing.known_hosts())],
        capture_output=True,
        text=True,
        timeout=2,
        check=False,
    )
    keys: set[str] = set()
    for line in result.stdout.splitlines():
        if line.startswith("#"):
            continue
        fields = line.split()
        if len(fields) < MIN_KEY_FIELDS or (fields[0] != alias and not fields[0].startswith("|1|")):
            return []  # Includes revocation markers, wildcard and CA entries.
        keys.add(" ".join(fields[1:3]))
    return sorted(keys) if result.returncode == 0 else []


def _direct_config(argv: list[str]) -> bool:
    """Leave configured routes, identities and algorithms to the caller's ordinary info transport."""

    # ssh -G prints the effective options without opening an SSH connection. Only acquire trust
    # when isolating the client from ambient configuration preserves the pairing's transport.
    def settings(options: list[str]) -> set[str]:
        result = subprocess.run(
            ["ssh", "-G", *options, *argv[1:-1]],
            capture_output=True,
            text=True,
            timeout=2,
            check=True,
        )
        return {
            line
            for line in result.stdout.splitlines()
            if line.partition(" ")[0] not in {"sendenv", "hashknownhosts", "gssapiauthentication"}
        }

    try:
        return settings([]) == settings(["-F", "none"])
    except (OSError, subprocess.SubprocessError):
        return False


@dataclass
class PairedModelTrust:
    """The local pairing and host pins that authenticated one info exchange."""

    node: str
    record: list[int]
    identity: list[int]
    keys: list[str]

    @classmethod
    def current(cls, record: dict[str, Any]) -> "PairedModelTrust | None":
        """Return None when the existing pairing cannot supply a strict host pin."""
        if not sys.platform.startswith("linux"):
            return None
        try:
            node = record["node"]
            path = NodePairing.record_path(node)
            generation = _stamp(path)
            saved = json.loads(path.read_text())
            if not isinstance(saved, dict) or any(
                saved.get(key) != record.get(key) for key in ("node", "user", "ssh_port")
            ):
                return None
            identity = _stamp(NodePairing.key_path())
            keys = _pinned_keys(NodePairing.host_alias(node))
        except (KeyError, OSError, TypeError, ValueError, subprocess.SubprocessError):
            return None
        return cls(node, generation, identity, keys) if keys else None

    @classmethod
    def enrolled_port(cls, node: str, record_stamp: list[int]) -> int | None:
        """Return the enrolled model port when the cached proof matches the current pairing.

        Args:
            node: Stable paired node ID.
            record_stamp: Device, inode and ctime stamp of the validated pairing record.

        Returns:
            The enrolled model gate port, or None when no currently valid proof is cached.
        """
        cache = NodePairing.nodes_dir() / "model-probe" / f"{node}.json"
        try:
            record_path = NodePairing.record_path(node)
            identity_path = NodePairing.key_path()
            known_hosts = NodePairing.known_hosts()
            before = (
                _stamp(cache),
                _stamp(record_path),
                _stamp(identity_path),
                _stamp(known_hosts),
            )
            raw = _read_regular_bytes(cache, MAX_PROOF) if before[1] == record_stamp else None
            proof = json.loads(raw) if raw is not None else None
            if not _valid_proof_fields(proof, node, record_stamp, before[2]):
                return None
            pinned = _pinned_keys(NodePairing.host_alias(node))
            after = (
                _stamp(cache),
                _stamp(record_path),
                _stamp(identity_path),
                _stamp(known_hosts),
            )
            if not pinned or set(proof["keys"]) != set(pinned) or after != before:
                return None
            return int(proof["port"])
        except (OSError, TypeError, ValueError, subprocess.SubprocessError):
            return None

    def info(
        self, argv: list[str], timeout: float | None = None
    ) -> subprocess.CompletedProcess | None:
        """Authenticate with only the snapshotted host pins and the existing paired identity.

        Raises:
            subprocess.TimeoutExpired: The node took the connection and gave no answer in
                `timeout` seconds.
        """
        if not _direct_config(argv):
            return None
        result = self.exchange(argv, timeout)
        self._publish(result)
        return result

    def exchange(
        self, argv: list[str], timeout: float | None = None
    ) -> subprocess.CompletedProcess:
        """Ask one request of the node that holds a snapshotted host key; publishes nothing.

        Args:
            argv: An `ssh` command, its last two words the destination and the request.
            timeout: Seconds to wait for the answer; None waits.

        Raises:
            subprocess.TimeoutExpired: As `info`.
        """
        alias = NodePairing.host_alias(self.node)
        with tempfile.TemporaryDirectory() as folder:
            pins = Path(folder) / "pins"
            pins.write_text("".join(f"{alias} {key}\n" for key in self.keys))
            # First option wins in OpenSSH. Disable multiplexing and ambient trust for this
            # exchange; the ordinary pairing argv still selects the port, user and destination.
            strict = [
                "ssh",
                "-F",
                "none",
                "-o",
                f'UserKnownHostsFile="{pins}"',
                "-o",
                "GlobalKnownHostsFile=none",
                "-o",
                "IdentityAgent=none",
                "-o",
                "PreferredAuthentications=publickey",
                "-o",
                "UpdateHostKeys=no",
                *argv[1:-2],
                "--",
                *argv[-2:],
            ]
            return subprocess.run(
                strict,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=timeout,
                check=False,
            )

    def record_saved(self, result: subprocess.CompletedProcess) -> None:
        """Writes the proof again: the caller has just saved the record, which made it stale."""
        with contextlib.suppress(OSError):
            self.record = _stamp(NodePairing.record_path(self.node))
            self._publish(result)

    def _publish(self, result: subprocess.CompletedProcess) -> None:
        target = NodePairing.nodes_dir() / "model-probe" / f"{self.node}.json"
        try:
            if (
                _stamp(NodePairing.record_path(self.node)) != self.record
                or _stamp(NodePairing.key_path()) != self.identity
            ):
                return
            try:
                info = json.loads(result.stdout) if result.returncode == 0 else None
            except ValueError:
                info = None
            if not isinstance(info, dict):
                info = {}
            leaf = info.get("model_probe_leaf")
            if (
                not isinstance(leaf, str)
                or len(leaf) > MAX_LEAF
                or info.get("node") != self.node
                or type(info.get("model_port")) is not int
                or not 1 <= info["model_port"] <= MAX_PORT
            ):
                target.unlink(missing_ok=True)
                return
            proof = {
                "node": self.node,
                "port": info["model_port"],
                "leaf": leaf,
                "record": self.record,
                "identity": self.identity,
                "keys": self.keys,
            }
            target.parent.mkdir(mode=0o700, exist_ok=True)
            with tempfile.NamedTemporaryFile(mode="w", dir=target.parent, delete=False) as staging:
                try:
                    json.dump(proof, staging)
                    staging.close()
                    Path(staging.name).replace(target)
                finally:
                    Path(staging.name).unlink(missing_ok=True)
        except (OSError, ValueError):
            # A local monitor-cache error must not fail the caller's node operation.
            return
