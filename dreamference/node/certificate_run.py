"""Look at this node's private certificates, including when it is air-gapped."""

import os
import sys
from collections.abc import Callable
from typing import Final

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.vllm_server import model_gate, model_gate_service
from dreamference.vllm_server.model_gate_tls import SERVER_CERT, ModelGateTls


def _node_https() -> str:
    folder = ModelGateTls.directory()
    try:
        old_leaf = (folder / SERVER_CERT).read_bytes()
    except FileNotFoundError:
        old_leaf = None

    source = ModelGateTls.ensure()
    leaf = (source / SERVER_CERT).read_bytes()
    if model_gate.GATE_DIR.is_dir() and not ModelGateTls.stage(source, model_gate.GATE_DIR):
        raise OSError("the gate could not load the saved certificate")
    if source != folder:
        return "kept the available certificate because the clock needs checking"
    if old_leaf is None:
        return "created"
    return "renewed" if old_leaf != leaf else "current"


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
        if hasattr(os, "geteuid") and os.geteuid() == 0:
            print("Run certificate renewal as the Ragon node user.", file=sys.stderr)  # noqa: T201 - command output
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
