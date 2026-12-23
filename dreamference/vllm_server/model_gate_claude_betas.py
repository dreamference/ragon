"""The beta names of the Messages API and what the node does with each (RAGON_CLAUDE_API §7.2).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
by `model_gate_claude_route.py`.
"""

from typing import Any, Final

HEADER: Final[bytes] = b"anthropic-beta"
INTERLEAVED: Final[str] = "interleaved-thinking-2025-05-14"
# Betas whose behaviour the node has without being asked for it.
SERVED: Final[frozenset[str]] = frozenset(
    {
        "context-1m-2025-08-07",  # up to the model's own window
        "effort-2025-11-24",
        "fine-grained-tool-streaming-2025-05-14",
        INTERLEAVED,
        "mid-conversation-system-clear-at-2026-08-21",
        "output-300k-2026-03-24",  # up to the model's own window
        "prompt-caching-2024-07-31",
        "structured-outputs-2025-11-13",
        "token-efficient-tools-2025-02-19",
    }
)
# Betas of features the node lacks, or that change only the vendor's prices and limits.
IGNORED: Final[frozenset[str]] = frozenset(
    {
        "admin-ip-allowlist-2026-10-22",
        "admin-user-sign-out-2026-10-08",
        "advanced-tool-use-2025-11-20",
        "advisor-tool-2026-03-01",
        "agent-memory-2026-07-22",
        "analytics-usage-cost-2026-08-24",
        "ce-claude-code-managed-settings-2026-10-06",
        "ce-connectors-2026-09-16",
        "ce-plugins-2026-09-01",
        "ce-project-tags-2026-10-09",
        "code-execution-2025-05-22",
        "compact-2026-01-12",
        "compact-2026-09-04",
        "computer-use-2024-10-22",
        "computer-use-2025-01-24",
        "computer-use-2025-11-24",
        "context-management-2025-06-27",
        "dev-full-thinking-2025-05-14",
        "dreaming-2026-04-21",
        "efs-2026-10-01",
        "experimental-cc-routine-2026-04-01",
        "experimental-claude-tag-2026-10-21",
        "fallback-credit-2026-06-01",
        "fallback-credit-2026-07-01",
        "fast-mode-2026-02-01",
        "google-managed-data-controls-2026-09-01",
        "inline-tools-2026-09-15",
        "managed-agents-2026-04-01",
        "mcp-client-2025-04-04",
        "mcp-client-2025-11-20",
        "mcp-client-2026-09-15",
        "mcp-client-2026-11-21",
        "mcp-tunnels-2026-05-19",
        "mcp-tunnels-2026-06-22",
        "message-threads-2026-08-12",
        "mid-conversation-output-config-2026-07-01",
        "mid-conversation-tool-changes-2026-07-01",
        "model-context-window-exceeded-2025-08-26",
        "output-128k-2025-02-19",
        "platform-efs-attestation-2026-11-05",
        "server-side-fallback-2026-06-01",
        "server-side-fallback-2026-07-01",
        "spend-limit-reads-2026-09-26",
        "task-budgets-2026-03-13",
        "telemetry-destinations-2026-08-11",
        "thinking-binding-controls-2026-08-01",
        "thinking-display-titles-2026-12-01",
        "thinking-display-updates-2026-08-18",
        "thinking-token-count-2026-05-13",
        "user-profiles-2026-03-24",
        "user-profiles-2026-08-18",
        "user-profiles-2026-09-04",
        "user-profiles-billing-2026-10-01",
        "webhooks-2026-10-07",
    }
)


class ModelGateClaudeBetas:
    """Reads the beta header; classmethods only."""

    @classmethod
    def names(cls, headers: list[tuple[bytes, bytes]]) -> list[str]:
        """The names a request sends, in every header of that name, each once."""
        texts = [value.decode("latin-1") for name, value in headers if name == HEADER]
        names = [name.strip() for text in texts for name in text.split(",")]
        return list(dict.fromkeys(name for name in names if name))

    @classmethod
    def note(cls, names: list[str], notes: Any) -> list[str]:  # noqa: ANN401 - ClaudeNotes
        """Names each beta without effect.

        Args:
            names: The request's beta names.
            notes: Takes what is ignored.

        Returns:
            list[str]: Those the node has never heard of, for its log.
        """
        for name in names:
            if name not in SERVED:
                notes.ignore(name)
        return [name for name in names if name not in SERVED | IGNORED]
