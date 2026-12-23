"""The errors a client of the group endpoint sees (specification, single endpoint, section 2.5).

Each builder returns a ``GroupEndpointError``: the status, the body in the shape of the API
imitated (``{"error": {"message", "type", "param", "code"}}``) and the headers to send.
"""

from dataclasses import dataclass, field
from typing import Any, Final, Self

TYPE_SERVER: Final[str] = "server_error"
TYPE_INVALID: Final[str] = "invalid_request_error"
TYPE_NOT_FOUND: Final[str] = "not_found_error"


def _seconds(waited_s: float) -> str:
    return f"{max(0, round(waited_s))} s"


@dataclass(frozen=True)
class GroupEndpointError:
    """One shaped error response.

    Attributes:
        status: The HTTP status.
        body: The JSON body, ``{"error": {...}}``.
        headers: Extra response headers (``Retry-After``), empty when none.
    """

    status: int
    body: dict[str, Any]
    headers: dict[str, str] = field(default_factory=dict)

    @classmethod
    def _error(
        cls,
        status: int,
        err_type: str,
        code: str,
        message: str,
        param: str | None = None,
        headers: dict[str, str] | None = None,
    ) -> Self:
        body = {"error": {"message": message, "type": err_type, "param": param, "code": code}}
        return cls(status, body, dict(headers or {}))

    @classmethod
    def overloaded(cls, waited_s: float) -> Self:
        """The queue wait is over and no node had capacity: 503 with ``Retry-After: 0``.

        Ragon's terminal repeats a 503 about 30 times, each time after ``Retry-After``, and only
        then shows the message. The door answers those repetitions at once (``waited_out.py``), so
        0 brings the message to the user within seconds.

        Args:
            waited_s: How long the request waited, in seconds.

        Returns:
            The 503 ``server_overloaded`` error.
        """
        return cls._error(
            503,
            TYPE_SERVER,
            "server_overloaded",
            f"All nodes are busy. This request waited {_seconds(waited_s)} for a free place. "
            "Try again later.",
            headers={"Retry-After": "0"},
        )

    @classmethod
    def user_sessions(cls, most: int, waited_s: float) -> Self:
        """The queue wait is over and the user's other sessions still fill their cap: 503.

        Args:
            most: The cap on the parallel sessions of one user.
            waited_s: How long the request waited, in seconds.

        Returns:
            The 503 ``user_sessions_busy`` error; ``Retry-After`` as for ``overloaded``.
        """
        sessions = "1 session" if most == 1 else f"{most} sessions"
        return cls._error(
            503,
            TYPE_SERVER,
            "user_sessions_busy",
            f"You already have {sessions} running, the most one user may have at a time. "
            f"This request waited {_seconds(waited_s)} for one of them to finish. "
            "Try again when one has finished.",
            headers={"Retry-After": "0"},
        )

    @classmethod
    def model_not_found(cls, model: str) -> Self:
        """No node serves the model: 404 ``model_not_found``, no header.

        Args:
            model: The requested model id.

        Returns:
            The 404 error.
        """
        return cls._error(
            404,
            TYPE_NOT_FOUND,
            "model_not_found",
            f"The model '{model}' does not exist or no node serves it.",
            param="model",
        )

    @classmethod
    def context_length_exceeded(cls, largest_context: int) -> Self:
        """The request fits no node: 400 naming the largest length that fits somewhere now.

        Args:
            largest_context: The longest request in tokens that any Ready node accepts.

        Returns:
            The 400 error.
        """
        return cls._error(
            400,
            TYPE_INVALID,
            "context_length_exceeded",
            f"This request is too long. It and its answer must fit in {largest_context} tokens now. "
            "Shorten it or start a new session.",
            param="messages",
        )

    @classmethod
    def all_held(cls, hold_message: str) -> Self:
        """Every node is held: 503 with the hold's own message and ``Retry-After: 0``.

        Args:
            hold_message: The hold's message as the node's gate writes it.

        Returns:
            The 503 error.
        """
        return cls._error(
            503,
            TYPE_SERVER,
            "server_held",
            hold_message,
            headers={"Retry-After": "0"},
        )

    @classmethod
    def unreachable(cls) -> Self:
        """The chosen node could not be reached before the first byte and the retry failed: 502.

        Returns:
            The 502 error.
        """
        return cls._error(
            502,
            TYPE_SERVER,
            "node_unreachable",
            "The node chosen for this request could not be reached.",
        )
