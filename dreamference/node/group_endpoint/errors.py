"""The errors a client of the group endpoint sees (specification, single endpoint, section 2.5).

Each builder returns a ``GroupEndpointError``: the status, the body in the shape of the API
imitated (``{"error": {"message", "type", "param", "code"}}``) and the headers to send.
"""

from dataclasses import dataclass, field
from typing import Any, Final, Self

TYPE_SERVER: Final[str] = "server_error"
TYPE_INVALID: Final[str] = "invalid_request_error"
TYPE_NOT_FOUND: Final[str] = "not_found_error"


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
        """The queue wait is over and no node had capacity: 503 with ``Retry-After``.

        Args:
            waited_s: How long the request waited, in seconds.

        Returns:
            The 503 ``server_overloaded`` error; ``Retry-After`` is the wait, at least 1.
        """
        waited = max(0, round(waited_s))
        return cls._error(
            503,
            TYPE_SERVER,
            "server_overloaded",
            f"No node had capacity after waiting {waited} s; retry later.",
            headers={"Retry-After": str(max(1, waited))},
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
        """The prompt fits no node: 400 naming the largest context in the group.

        Args:
            largest_context: The largest ``max_context`` among the eligible nodes.

        Returns:
            The 400 error.
        """
        return cls._error(
            400,
            TYPE_INVALID,
            "context_length_exceeded",
            f"The prompt and requested output exceed the largest context in the group "
            f"({largest_context} tokens).",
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
