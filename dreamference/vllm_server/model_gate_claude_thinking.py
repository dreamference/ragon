"""Thinking and effort of the Messages API (RAGON_CLAUDE_API §6.2, §6.3, row CA5).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
by `model_gate_claude_route.py`. The engine's reasoning goes out as `thinking` blocks, each signed
with a key of this node (`model_gate_claude_keys.py`), and a block that comes back is checked against
those keys before the model sees it.
"""

import importlib
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
ClaudeError = claude.ClaudeError

THINKING: Final[str] = "thinking"
REDACTED: Final[str] = "redacted_thinking"
CONFIG: Final[str] = "output_config"
EFFORT: Final[str] = "effort"
BUDGET: Final[str] = "budget_tokens"
DISPLAY: Final[str] = "display"
ADAPTIVE: Final[str] = "adaptive"
BETWEEN_TOOLS: Final[str] = "between_tools"
ENABLED: Final[str] = "enabled"
DISABLED: Final[str] = "disabled"
KINDS: Final[tuple[str, ...]] = (ADAPTIVE, BETWEEN_TOOLS, DISABLED, ENABLED)
OMITTED: Final[str] = "omitted"
DISPLAYS: Final[tuple[str, ...]] = ("summarized", OMITTED, "titles", "updates")
# Every other display gives the whole reasoning.
WITH_EFFECT: Final[tuple[tuple[str, Any], ...]] = ((DISPLAY, OMITTED), (DISPLAY, None))
EFFORTS: Final[tuple[str, ...]] = ("low", "medium", "high", "xhigh", "max")
LEAST_BUDGET: Final[int] = 1024
FREE_CHOICES: Final[tuple[str, ...]] = ("auto", "none")
# Where the engines put the model's reasoning.
REASONING_FIELDS: Final[tuple[str, ...]] = ("reasoning_content", "reasoning")


class ModelGateClaudeThinking:
    """One request's thinking: what it asks for, the blocks it brings and the blocks it gets."""

    def __init__(self, keys: Any, record: dict[str, Any]) -> None:  # noqa: ANN401 - a ThinkingKeys
        """Read what the request asks for.

        Args:
            keys: The node's signing keys.
            record: The request.

        Raises:
            ClaudeError: For a `thinking` or an effort the API refuses.
        """
        self.keys = keys
        self.config = self.read_config(record.get(THINKING))
        self.kind: str | None = self.config.get("type")
        self.effort = self.read_effort(record.get(CONFIG))
        self.display = self.config.get(DISPLAY)

    # -- the request ---------------------------------------------------------------------------

    @classmethod
    def read_config(cls, config: object) -> dict[str, Any]:
        """The `thinking` field, checked; empty when there is none."""
        if config is None:
            return {}
        if not isinstance(config, dict):
            raise ClaudeError(claude.INVALID, "thinking: Input should be an object")
        kind = config.get("type")
        if kind not in KINDS:
            raise ClaudeError(claude.INVALID, f"thinking.type: expected one of {', '.join(KINDS)}")
        if config.get(DISPLAY) not in (None, *(DISPLAYS if kind in (ADAPTIVE, ENABLED) else ())):
            raise ClaudeError(
                claude.INVALID, f"thinking.{kind}.display: Input is not allowed for this type"
            )
        budget = config.get(BUDGET)
        if kind != ENABLED:
            if budget is not None:
                raise ClaudeError(
                    claude.INVALID, f"thinking.{kind}.budget_tokens: Extra inputs are not permitted"
                )
        elif budget is None:
            raise ClaudeError(claude.INVALID, "thinking.enabled.budget_tokens: Field required")
        elif type(budget) is not int or budget < LEAST_BUDGET:
            raise ClaudeError(
                claude.INVALID,
                "thinking.enabled.budget_tokens: Input should be greater than or equal to "
                f"{LEAST_BUDGET}",
            )
        return config

    @classmethod
    def read_effort(cls, config: object) -> str | None:
        """`output_config.effort`, checked."""
        effort = config.get(EFFORT) if isinstance(config, dict) else None
        if effort is not None and effort not in EFFORTS:
            raise ClaudeError(
                claude.INVALID, f"output_config.effort: Input should be {', '.join(EFFORTS)}"
            )
        return effort

    def check(self, record: dict[str, Any], interleaved: bool) -> None:
        """Refuses a budget that leaves no room for an answer.

        Args:
            record: The request.
            interleaved: Whether the budget may span several turns of tool use.
        """
        most = record.get("max_tokens")
        if self.kind != ENABLED or interleaved or type(most) is not int:
            return
        if self.config[BUDGET] >= most:
            raise ClaudeError(
                claude.INVALID, "`max_tokens` must be greater than `thinking.budget_tokens`."
            )

    def settle(self, record: dict[str, Any], notes: Any) -> None:  # noqa: ANN401 - ClaudeNotes
        """Drops and names every block of an earlier turn that is not this node's own (CL-27).

        What stays is safe to give to the model. A client keeps such blocks for as long as its
        session, and another service's or another node's is no reason to end it.

        Args:
            record: The request; its `messages` are replaced, not changed.
            notes: Takes what is ignored.

        Raises:
            ClaudeError: For a block where the API allows none.
        """
        messages = record.get("messages")
        if not isinstance(messages, list):
            return
        out = []
        for index, message in enumerate(messages):
            content = message.get("content") if isinstance(message, dict) else None
            if not isinstance(content, list) or not any(self.is_thought(one) for one in content):
                out.append(message)
                continue
            at = f"messages.{index}.content"
            if message.get("role") != claude.ROLE_ASSISTANT:
                raise ClaudeError(
                    claude.INVALID, f"{at}: `thinking` blocks may only be in an assistant message"
                )
            if index == len(messages) - 1 and self.is_thought(content[-1]):
                raise ClaudeError(
                    claude.INVALID,
                    f"{at}: The final block in an assistant message cannot be `thinking`.",
                )
            kept = [one for one in content if self.stays(one, notes)]
            if kept:
                out.append({**message, "content": kept})
        record["messages"] = out

    @classmethod
    def is_thought(cls, block: object) -> bool:
        """Whether a block is a thinking block of either kind."""
        return isinstance(block, dict) and block.get("type") in (THINKING, REDACTED)

    def stays(self, block: object, notes: Any) -> bool:  # noqa: ANN401 - ClaudeNotes
        """Whether a block of an assistant turn goes on to the model."""
        if not isinstance(block, dict) or not self.is_thought(block):
            return True
        if block["type"] == THINKING and self.keys.verifies(
            block.get(THINKING), block.get("signature")
        ):
            return True
        notes.ignore(block["type"])
        return False

    def options(self, chat: dict[str, Any], notes: Any, budgets: bool) -> dict[str, Any]:  # noqa: ANN401 - ClaudeNotes
        """The engine's fields for the thinking and the effort asked for.

        Args:
            chat: The engine's request so far.
            notes: Takes what is ignored or mapped.
            budgets: Whether the engine keeps to a thinking budget.

        Returns:
            dict[str, Any]: The fields to add to `chat`.

        Raises:
            ClaudeError: For a forced tool with `enabled` thinking (CL-28).
        """
        out: dict[str, Any] = {}
        template: dict[str, Any] = {}
        forced = chat.get("tool_choice", FREE_CHOICES[0]) not in FREE_CHOICES
        if self.kind is not None:
            notes.map(THINKING)
        if self.kind == ENABLED:
            if forced:
                raise ClaudeError(
                    claude.INVALID, "Thinking may not be enabled when tool_choice forces tool use."
                )
            template["enable_thinking"] = True
            out["thinking_token_budget"] = self.config[BUDGET]
            if not budgets:
                notes.ignore(f"{THINKING}.{BUDGET}")
        elif self.kind == DISABLED or forced:
            # As the API does: a forced call comes without a thinking block.
            template["enable_thinking"] = False
        for name, value in self.config.items():
            if name not in ("type", BUDGET) and (name, value) not in WITH_EFFECT:
                notes.ignore(f"{THINKING}.{name}")
        if self.effort is not None and template.get("enable_thinking", True):
            notes.map(f"{CONFIG}.{EFFORT}")
            template["reasoning_effort"] = self.effort
        elif self.effort is not None:
            notes.ignore(f"{CONFIG}.{EFFORT}")
        return out | ({"chat_template_kwargs": template} if template else {})

    # -- the answer ----------------------------------------------------------------------------

    @classmethod
    def reasoning(cls, spoken: dict[str, Any]) -> str:
        """The reasoning in an engine's message or in a piece of one."""
        for name in REASONING_FIELDS:
            text = spoken.get(name)
            if isinstance(text, str) and text:
                return text
        return ""

    @property
    def hidden(self) -> bool:
        """Whether an answer gets no thinking block even if the model reasons."""
        return self.kind == DISABLED

    def shown(self, text: str) -> str:
        """What the client sees of a piece of reasoning."""
        return "" if self.display == OMITTED else text

    def signature(self, text: str) -> str:
        """The signature of a block's text as it was sent."""
        return self.keys.sign(text)

    def blocks(self, spoken: dict[str, Any]) -> list[dict[str, Any]]:
        """The thinking block of a whole answer; none when the model did not reason."""
        text = self.reasoning(spoken)
        if not text or self.hidden:
            return []
        text = self.shown(text)
        return [{"type": THINKING, THINKING: text, "signature": self.signature(text)}]
