"""One remote server command sent over the target's Admin API instead of SSH.

Only `status`, `start`, `stop` and `set-model`, and only once `NodeApiRoute` has settled on the
API. A command that changes the target is sent once: what happens to it is never retried over SSH.
"""

import http.client
import json
import sys
import uuid
from typing import Any, ClassVar
from urllib.parse import quote

from dreamference.node.node_api_route import NodeApiRoute


class NodeApiCommand:
    """Sends a settled command and says what the target answered."""

    # word -> (catalogue action, method, path under the node)
    POST = "POST"
    COMMANDS: ClassVar[dict[str, tuple[str, str, str]]] = {
        "status": ("status", "GET", "server"),
        "start": ("server.start", "POST", "server:start"),
        "stop": ("server.stop", "POST", "server:stop"),
        "set-model": ("main-model.set", "POST", "main-model:set"),
    }

    @classmethod
    def action(cls, word: str) -> str:
        """Args: word: The `serve-job` operation's first word.

        Returns:
            str: The catalogue action it is, or the word itself, which no node offers.
        """
        return cls.COMMANDS.get(word, (word,))[0]

    @classmethod
    def run(cls, node_id: str, name: str, word: str, argument: str) -> int:
        """Sends the command and prints the answer.

        Args:
            node_id: The target's id.
            name: The name the user typed.
            word: The operation's first word, one of `COMMANDS`.
            argument: The model key for `set-model`, else empty.

        Returns:
            int: 0 when the target answered with success or accepted the job, else 1.
        """
        held = NodeApiRoute.credential(node_id)
        if held is None:
            sys.stdout.write(f"❌ {name}: its node key is no longer readable.\n")
            return 1
        _action, method, tail = cls.COMMANDS[word]
        path = f"/api/admin/v1/nodes/{quote(node_id, safe='')}/{tail}"
        body, headers = None, {}
        request_id = str(uuid.uuid4())
        if method == cls.POST:
            body = json.dumps({"model": argument} if argument else {}).encode()
            headers = {"Content-Type": "application/json", "Idempotency-Key": request_id}
        try:
            status, answer = NodeApiRoute.send(held, method, path, body, headers)
        except (OSError, http.client.HTTPException):
            unknown = f" The outcome is unknown; request id {request_id}." if body else ""
            sys.stdout.write(f"❌ {name}: the connection to it broke.{unknown}\n")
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
        except ValueError:
            body = None
        fields = body if isinstance(body, dict) else {}
        if status == http.client.ACCEPTED and fields.get("id"):
            sys.stdout.write(f"{name}: started, operation {fields['id']}.\n")
            return 0
        if status == http.client.OK and fields:
            summary = fields.get("summary")
            rows = (
                [str(summary)] if summary else [f"{key}: {value}" for key, value in fields.items()]
            )
            sys.stdout.write("\n".join(rows) + "\n")
            return 0
        error = fields.get("error")
        message = error.get("message") if isinstance(error, dict) else None
        sys.stdout.write(f"❌ {name}: {message or f'it answered {status}'}.\n")
        return 1
