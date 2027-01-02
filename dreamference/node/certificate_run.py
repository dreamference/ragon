"""Look at this node's private certificates, including when it is air-gapped."""

import os
import stat
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.vllm_server import model_gate, model_gate_service
from dreamference.vllm_server.model_gate_tls import STAGED_DIR, ModelGateTls


def _node_https() -> str:
    source, status = ModelGateTls.ensure_with_leaf_change(ModelGateTls.directory())
    if model_gate.GATE_DIR.is_dir() and not ModelGateTls.stage(source, model_gate.GATE_DIR):
        raise OSError("the gate could not load the saved certificate")
    return status


def _check_root_owned(path: Path) -> int | None:
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if info.st_uid != 0:
        import pwd

        try:
            owner = pwd.getpwuid(info.st_uid).pw_name
        except KeyError:
            owner = f"UID {info.st_uid}"
        raise PermissionError(f"{path} belongs to {owner}. Run this command as that account.")
    return info.st_mode


def _check_root_tree(tree: Path, path: Path) -> None:
    mode = _check_root_owned(path)
    if mode is None:
        return
    if stat.S_ISDIR(mode):
        for child in path.iterdir():
            _check_root_tree(tree, child)
    elif stat.S_ISLNK(mode) and not path.resolve().is_relative_to(tree):
        raise PermissionError(f"{path} points outside this node's certificate files.")


def check_root_node_files(*unit_files: Path) -> None:
    """Require a root-run check to use only root's own certificate files and units."""
    if not hasattr(os, "geteuid") or os.geteuid() != 0:
        return
    gate = model_gate.GATE_DIR
    trees = (ModelGateTls.directory(), gate / STAGED_DIR)
    marker = gate / model_gate_service.CERTIFICATE_BOOT_FILE
    for target in (*trees, marker, *unit_files):
        # Check parent links before traversing them. Root installations use their own paths.
        for parent in reversed(target.parents):
            mode = _check_root_owned(parent)
            if mode is not None and not stat.S_ISDIR(mode):
                raise PermissionError(f"{parent} is not a directory owned by root.")
    for tree in trees:
        _check_root_tree(tree, tree)
    for path in (marker, *unit_files):
        mode = _check_root_owned(path)
        if mode is not None and not stat.S_ISREG(mode):
            raise PermissionError(f"{path} is not a regular file owned by root.")


CERTIFICATES: Final[tuple[tuple[str, Callable[[], str]], ...]] = (
    ("Node HTTPS certificate", _node_https),
)


class CertificateRun:
    """Run each renewal independently and preserve a failed exit status."""

    @classmethod
    def renew(cls) -> int:
        """Check each certificate with its usual writer and report what happened.

        Returns:
            int: Zero after successful checks, one if any check failed.
        """
        try:
            check_root_node_files()
        except (OSError, RuntimeError) as error:
            print(f"Could not renew node certificates: {error}", file=sys.stderr)  # noqa: T201 - command output
            return 1
        if AirgappedResolver.node_is_airgapped():
            print("Air-gapped mode. Checking this node's private certificates locally.")  # noqa: T201 - command output
        failed = False
        for name, check in CERTIFICATES:
            try:
                print(f"{name}: {check()}.")  # noqa: T201 - command output
            except Exception as error:  # noqa: BLE001 - other entries must still run
                failed = True
                print(f"{name}: {error}", file=sys.stderr)  # noqa: T201 - command output
        marker = model_gate.GATE_DIR / model_gate_service.CERTIFICATE_BOOT_FILE
        try:
            if marker.exists():
                ModelGateTls.write_private(marker, model_gate_service.BOOT_ID_PATH.read_bytes())
        except OSError as error:
            failed = True
            print(f"Could not record the certificate check for this boot: {error}", file=sys.stderr)  # noqa: T201 - command output
        return int(failed)
