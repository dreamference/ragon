"""The refusals of the node's embedding and audio routes, in the shape of the API they belong to.

Copied beside `model_gate_api_services.py` into the gate's container (standard library only).
"""

import contextlib
import importlib
import json
from collections.abc import Callable
from typing import Any, Final, Self

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
except ImportError:
    claude = importlib.import_module("model_gate_claude")

# The most of a service's own sentence that is passed on.
SENTENCE_LIMIT: Final[int] = 500
CALLER: Final[str] = "invalid_request_error"
SERVER: Final[str] = "server_error"
UNAVAILABLE: Final[str] = "service_unavailable"
# What a service may say to the caller itself. Any other refusal is about the gate's own request.
PASSED: Final[dict[int, tuple[str, str]]] = {
    400: ("Bad Request", CALLER),
    404: ("Not Found", CALLER),
    413: ("Request Entity Too Large", CALLER),
    415: ("Unsupported Media Type", CALLER),
    422: ("Unprocessable Entity", CALLER),
    429: ("Too Many Requests", "rate_limit_error"),
    500: ("Internal Server Error", SERVER),
    503: ("Service Unavailable", SERVER),
}
HTTP_BAD_GATEWAY: Final[int] = 502
HTTP_UNAVAILABLE: Final[int] = 503
# The refusals of the shared rules, which name an error of the Messages API, in this one's words.
KINDS: Final[dict[str, tuple[int, str, str, str | None]]] = {
    claude.INVALID: (400, "Bad Request", CALLER, None),
    claude.AUTHENTICATION: (401, "Unauthorized", CALLER, "invalid_api_key"),
    claude.PERMISSION: (403, "Forbidden", CALLER, "permission_denied"),
    claude.TOO_LARGE: (413, "Request Entity Too Large", CALLER, "request_too_large"),
    claude.OVERLOADED: (HTTP_UNAVAILABLE, "Service Unavailable", SERVER, UNAVAILABLE),
}


class ServiceError(Exception):
    """A refusal: its status and reason, its type and code, its sentence."""

    def __init__(
        self,
        status: tuple[int, str],
        kind: tuple[str, str | None],
        sentence: str,
        *,
        again: bool | None = None,
    ) -> None:
        """Sets up the refusal; `again` says whether trying again helps, None leaves it open."""
        super().__init__(sentence)
        self.status = status
        self.kind = kind
        self.again = again

    def body(self) -> dict[str, Any]:
        """The answer's body."""
        kind, code = self.kind
        return {"error": {"message": str(self), "type": kind, "param": None, "code": code}}

    @classmethod
    def of_rule(cls, error: Any) -> Self:  # noqa: ANN401 - a `ClaudeError`
        """The refusal of a rule shared with the Messages API."""
        status, reason, kind, code = KINDS[error.kind]
        again = True if error.kind == claude.OVERLOADED else None
        return cls((status, reason), (kind, code), str(error), again=again)

    @classmethod
    def broken(cls, name: str, how: str) -> Self:
        """The refusal for a service that did not do its part."""
        sentence = f"This node's {name} service {how}."
        return cls((HTTP_BAD_GATEWAY, "Bad Gateway"), (SERVER, "bad_gateway"), sentence)

    @classmethod
    def refused(cls, name: str, status: int, body: bytes) -> Self:
        """A service's refusal in the API's shape, with its own sentence when it has one."""
        if status not in PASSED:
            return cls.broken(name, f"answered with status {status}")
        reason, kind = PASSED[status]
        with contextlib.suppress(ValueError, RecursionError):
            if sentence := cls.sentence(json.loads(body)):
                return cls((status, reason), (kind, None), sentence[:SENTENCE_LIMIT])
        sentence = f"This node's {name} service answered with status {status}."
        return cls((status, reason), (kind, None), sentence)

    @classmethod
    def sentence(cls, record: Any) -> str:  # noqa: ANN401 - any JSON
        """The sentence of a refusal: the API's own shape, or a web framework's `detail`."""
        ways: tuple[Callable[[], Any], ...] = (
            lambda: record["error"]["message"],
            lambda: record["error"],
            lambda: record["message"],
            lambda: f"{record['detail'][0]['loc'][-1]}: {record['detail'][0]['msg']}",
            lambda: record["detail"],
        )
        for way in ways:
            with contextlib.suppress(KeyError, IndexError, TypeError):
                if isinstance(found := way(), str) and found:
                    return found
        return ""
