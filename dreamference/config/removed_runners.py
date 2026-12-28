"""The agent runners Ragon no longer has, and what is said to someone who still names one.

Ragon 0.9.13 removed the Cline, Continue and OpenHands runners. A saved config file or an
environment variable may still name one, and so may a command typed from memory. Ragon only says
so: the other program, its container, extension and settings files are its owner's and stay as
they are.
"""

import argparse
import contextlib
import contextvars
from collections.abc import Iterator
from typing import Final

REMOVED_RUNNERS: Final[dict[str, str]] = {
    "cline": "Cline",
    "continue": "Continue",
    "openhands": "OpenHands",
}

# What a saved choice is told, in every way in. The native start has the same names and the same
# words (`ragon-rs/src/removed_runners.rs`); tests/test_removed_runners.py compares the two.
SAVED_MESSAGE: Final[str] = (
    "The {label} runner was removed in Ragon 0.9.13. Ragon's own agent runs instead. Ragon leaves "
    "{label} and its settings alone; to keep using it, point it at the model server by hand. To "
    "stop this message, remove agent_runner from Ragon's config file (dreamference.toml or "
    "~/.config/dreamference/config.toml), or unset DREAMFERENCE_AGENT and DREAMFERENCE_RUNNER."
)

# The names met while someone collects them, in the order met; None while nobody does.
_COLLECTED: contextvars.ContextVar[dict[str, None] | None] = contextvars.ContextVar(
    "removed_runners_collected", default=None
)


class RemovedRunners:
    """The notice for a removed runner's name."""

    @staticmethod
    def message(name: str) -> str:
        """Returns what a refused `--agent` is told.

        Args:
            name: A key of REMOVED_RUNNERS.

        Returns:
            What was removed, what to use, and what is left alone.
        """
        label = REMOVED_RUNNERS[name]
        return (
            f"The {label} runner was removed in Ragon 0.9.13. Ragon's own agent is what runs now "
            f"(`--agent codex`, or no --agent). Ragon leaves {label} and its settings alone; to "
            "keep using it, point it at the model server by hand."
        )

    @staticmethod
    def saved_message(name: str) -> str:
        """Returns the notice for a config file or variable that still names a removed runner.

        Args:
            name: A key of REMOVED_RUNNERS.

        Returns:
            What was removed, what runs instead, what is left alone and how to end the notice.
        """
        return SAVED_MESSAGE.replace("{label}", REMOVED_RUNNERS[name])

    @staticmethod
    def met(name: str) -> None:
        """Notes that a configuration read just now names a removed runner.

        Args:
            name: A key of REMOVED_RUNNERS.
        """
        collected = _COLLECTED.get()
        if collected is not None:
            collected[name] = None

    @staticmethod
    @contextlib.contextmanager
    def collecting() -> Iterator[dict[str, None]]:
        """Collects the names met inside the block, for a caller that has no stderr to say them on.

        Yields:
            The names met so far, each once.
        """
        collected: dict[str, None] = {}
        token = _COLLECTED.set(collected)
        try:
            yield collected
        finally:
            _COLLECTED.reset(token)

    @classmethod
    def argument(cls, value: str) -> str:
        """Checks what `--agent` was given, as argparse's `type`.

        Args:
            value: The value as typed.

        Returns:
            The same value, for argparse to check against its choices.

        Raises:
            argparse.ArgumentTypeError: The value names a removed runner.
        """
        if value.lower() in REMOVED_RUNNERS:
            raise argparse.ArgumentTypeError(cls.message(value.lower()))
        return value
