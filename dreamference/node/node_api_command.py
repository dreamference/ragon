"""The remote server commands that go over the target's Admin API instead of SSH.

Today that is `status` alone. `start` and `stop` are jobs, and the node serves no way yet to follow
an operation to its end, so their exit status would be lost. `set-model` over SSH also starts the
model, which the catalogue's `main-model.set` does not.
"""

import http.client
import json
import sys
from typing import Any, ClassVar
from urllib.parse import quote

from dreamference.node.node_api_route import NodeApiRoute


class NodeApiCommand:
    """Sends a settled read and says what the target answered."""

    COMMAND_TIMEOUT_S = 60.0
    NOT_SENT = "this command is not sent over the API yet"
    # word -> (catalogue action, path under the node); all are GETs without inputs
    COMMANDS: ClassVar[dict[str, tuple[str, str]]] = {"status": ("status", "server")}

    @classmethod
    def run(cls, node_id: str, name: str, word: str) -> int:
        """Sends the command and prints the answer.

        Args:
            node_id: The target's id.
            name: The name the user typed.
            word: One of `COMMANDS`.

        Returns:
            int: 0 when the target answered with success, else 1.
        """
        held = NodeApiRoute.credential(node_id)
        if held is None:
            sys.stdout.write(f"❌ {name}: its node key is no longer readable.\n")
            return 1
        path = f"/api/admin/v1/nodes/{quote(node_id, safe='')}/{cls.COMMANDS[word][1]}"
        try:
            status, answer = NodeApiRoute.send(
                held, "GET", path, None, {}, timeout=cls.COMMAND_TIMEOUT_S
            )
        except (OSError, http.client.HTTPException):
            sys.stdout.write(f"❌ {name}: the connection to it broke.\n")
            return 1
        return cls._report(name, status, answer)

    @classmethod
    def _report(cls, name: str, status: int, answer: bytes) -> int:
        """Args: name: The target. status: The HTTP status. answer: The body.

        Returns:
            int: The command's exit code, after printing what the body says.
        """
        try:
            body: Any = json.loads(answer)
        except (ValueError, RecursionError):
            body = None
        fields = body if isinstance(body, dict) else {}
        if status == http.client.OK and fields:
            for key, value in fields.items():
                shown = value if isinstance(value, str) else json.dumps(value)
                sys.stdout.write(f"{key}: {shown}\n")
            return 0
        error = fields.get("error")
        message = error.get("message") if isinstance(error, dict) else None
        sys.stdout.write(f"❌ {name}: {message or f'it answered {status}'}.\n")
        return 1
