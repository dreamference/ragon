"""The sender's audit line for a remote command that used SSH although it holds a node key.

The target records what reaches its Admin API. A command that went over SSH instead did not, so
the sender writes why in its own Admin audit.
"""

import contextlib
from typing import ClassVar

from dreamference.audit.admin_audit import AdminAudit


class NodeApiFallback:
    """Records one SSH fallback."""

    # word -> (catalogue action, the catalogue's risk for it)
    ACTIONS: ClassVar[dict[str, tuple[str, str]]] = {
        "status": ("status", "read"),
        "start": ("server.start", "risky"),
        "stop": ("server.stop", "risky"),
        "set-model": ("main-model.set", "change"),
    }
    CALLER = "cli"

    @classmethod
    def record(cls, node_id: str, request: str, reason: str, code: int) -> None:
        """Writes the line. A failure to write never changes the command's outcome.

        Args:
            node_id: The target's id.
            request: The operation sent over SSH; a word outside `ACTIONS` is not recorded.
            reason: Why the Admin API was not used.
            code: The exit code SSH returned.
        """
        word, _, argument = request.partition(" ")
        if word not in cls.ACTIONS:
            return
        action, risk = cls.ACTIONS[word]
        inputs = {"modelName": argument} if argument else {}
        event = AdminAudit.Event(
            user=cls.CALLER,
            user_id=cls.CALLER,
            client=cls.CALLER,
            origin="node",
            node=node_id,
            action=action,
            risk=risk,
            result="ok" if code == 0 else "failed",
            inputs={**inputs, "transport": "ssh", "fallback": reason},
        )
        # ImportError: the audit locks with `fcntl`, which Windows does not have.
        with contextlib.suppress(OSError, ImportError):
            AdminAudit().record(event)
