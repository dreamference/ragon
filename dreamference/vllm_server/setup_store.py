"""Storage contract shared by the host setup transaction and its platform adapters."""

from contextlib import AbstractContextManager
from typing import Protocol

from dreamference.vllm_server.setup_record import SetupRecord


class SetupStore(Protocol):
    """Provide durable state and serialize mutating operations on the same host."""

    def load(self) -> tuple[bool, list[SetupRecord]]:
        """Read the restore-in-progress flag and ordered records."""

    def locked(self) -> AbstractContextManager[None]:
        """Hold the host setup lock until the operation completes."""

    def save(self, actions: list[SetupRecord], *, restoring: bool) -> None:
        """Atomically persist a journal transition."""

    def clear(self) -> None:
        """Remove the journal after successful reconciliation."""
