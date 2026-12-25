"""The node's side of its first model from the primary (FRONTDOOR R40): `first-model [<key>]`.

Only the node knows whether it is free: a models endpoint that does not answer may be loading, or
slow. So the primary asks here before it copies, and the node looks again right before it starts
the model. It never stops a server and never changes a model that is assigned: `set-model` does
that, for a person who asked for it.
"""

import json
import socket
import subprocess
import sys
from typing import Final

from dreamference.node.node_serve import MODEL_KEY, NodeServe

# The node was in use, so nothing was changed there. No exit code of `ragon-admin` or ssh.
LEFT_ALONE: Final[int] = 75
IN_USE: Final[str] = "in_use"
LOOPBACK: Final[str] = "127.0.0.1"
CONTAINERS: Final[str] = "name=^dreamference-vllm-"
LOOK_S: Final[float] = 5.0
ADVISOR_HALF: Final[str] = "it runs a half of the advisor"


class NodeFirstModel:
    """Says whether this node is free for a first model, and starts it only then."""

    @classmethod
    def serve(cls, arguments: list[str]) -> int | None:
        """Carry out `first-model`: say what uses this node, or start the named model.

        Args:
            arguments: None, or the model's key.

        Returns:
            int | None: The exit code; None when this is not a request it knows.
        """
        if not arguments:
            sys.stdout.write(json.dumps({IN_USE: cls.in_use()}) + "\n")
            return 0
        if len(arguments) > 1:
            return None
        return cls.start(arguments[0])

    @classmethod
    def in_use(cls) -> str:
        """Return why this node must be left as it is; empty only when it surely is free."""
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.config import DreamferenceConfig
        from dreamference.night_shift.night_shift_queue import NightShiftQueue

        if AdvisorServeOnly.on():
            return ADVISOR_HALF
        if holder := NightShiftQueue.runner_holder():
            return f"{holder} holds it"
        if DreamferenceConfig().model_assigned:
            return "it has a model of its own assigned"
        return cls._server()

    @staticmethod
    def _server() -> str:
        """Look for a model server, one that still loads too. What cannot be seen counts as one."""
        from dreamference.node.node_advertiser import NodeAdvertiser

        try:
            with socket.create_connection((LOOPBACK, NodeAdvertiser.model_port()), LOOK_S):
                return "a server runs on its model port"
        except ConnectionRefusedError:
            pass
        except OSError as error:
            return f"its model port could not be looked at: {error}"
        try:
            found = subprocess.run(
                ["docker", "ps", "--quiet", "--filter", CONTAINERS],
                capture_output=True,
                text=True,
                timeout=LOOK_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as error:
            return f"its containers could not be looked at: {error}"
        if found.returncode != 0:
            return f"its containers could not be looked at: {found.stderr.strip()[-200:]}"
        return "a model server's container runs there" if found.stdout.strip() else ""

    @classmethod
    def start(cls, model_key: str) -> int:
        """Start a model on a node that is free, and assign it once it serves.

        Assigned last: a start that failed leaves the node as free as it was, to be tried again.

        Args:
            model_key: A key of this node's own model matrix.

        Returns:
            int: 0 when it serves, `LEFT_ALONE` when the node is in use, else the failure's code.
        """
        from dreamference.config import DreamferenceConfig
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

        known = MODEL_KEY.fullmatch(model_key) and model_key in ModelMatrixRegistry.MATRIX
        if not known or ModelMatrixRegistry.is_diffusion(model_key):
            sys.stderr.write(f"❌ {model_key!r} is not a main model this node knows.\n")
            return 2
        if reason := cls.in_use():
            sys.stdout.write(f"Left as it is: {reason}.\n")
            return LEFT_ALONE
        code = NodeServe.run_admin(["server", "start", "--model", model_key])
        if code == 0 and not DreamferenceConfig().model_assigned:
            code = NodeServe.run_admin(["main-model", "set", model_key])
        return code
