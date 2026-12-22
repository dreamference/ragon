"""Admission and retention policy for the single local telemetry writer."""

from collections import Counter
from collections.abc import Callable, Iterable
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from dreamference.config.log_file_sink import (
    DIAGNOSTICS_MAX_BYTES,
    MAX_AGE_S,
    TELEMETRY_QUEUE_MAX_BYTES,
    TELEMETRY_RECORD_MAX_BYTES,
    TRACE_MAX_BYTES,
)

TELEMETRY_DISABLED: Final[str] = "telemetry_disabled"


@dataclass(frozen=True)
class ClosedTrace:
    """A closed trace segment and the accounting that deleting it frees."""

    path: Path
    oldest_record_at: float
    size_bytes: int
    records: int


def record_drop_reason(
    record: bytes, queued_bytes: int = 0, *, telemetry_enabled: bool = False
) -> str | None:
    """Check a framed record against the per-record and aggregate queue caps.

    Args:
        record: Serialized record including its framing.
        queued_bytes: Bytes already queued across the node.
        telemetry_enabled: Whether the caller has enabled local telemetry.

    Returns:
        A rejection reason, or None when enabled and the record fits.
        Disabled telemetry is not counted as a capacity drop.
    """
    if not telemetry_enabled:
        return TELEMETRY_DISABLED
    if len(record) > TELEMETRY_RECORD_MAX_BYTES:
        return "record_too_large"
    if queued_bytes + len(record) > TELEMETRY_QUEUE_MAX_BYTES:
        return "queue_full"
    return None


def reserve_trace_write(  # noqa: PLR0913 - explicit switch, storage accounting and I/O inputs
    record: bytes,
    *,
    trace_bytes: int,
    diagnostics_bytes: int,
    closed_traces: Iterable[ClosedTrace],
    now: float,
    remove: Callable[[ClosedTrace], None],
    telemetry_enabled: bool = False,
) -> tuple[bool, Counter[str]]:
    """Make room for a trace write and count discarded records by reason.

    The caller serializes accounting, removal and the ensuing write. It supplies
    current sizes including outstanding reservations and the worst-case growth of
    indexes, WAL and temporary files for this write. This function adds the framed
    record bytes to both totals. Failed removal gives no byte credit.

    Args:
        record: Serialized record including its framing.
        trace_bytes: Trace bytes already in use or reserved.
        diagnostics_bytes: Total diagnostics bytes already in use or reserved.
        closed_traces: Closed trace segments eligible for removal.
        now: Wall-clock seconds in the same time base as the segments.
        remove: Remove a segment and update the writer's inventory, or raise OSError.
        telemetry_enabled: Whether the caller has enabled local telemetry.

    Returns:
        Whether the write fits and the record counts to add to the Admin counters.
    """
    drops: Counter[str] = Counter()
    reason = record_drop_reason(record, telemetry_enabled=telemetry_enabled)
    if reason == TELEMETRY_DISABLED:
        return False, drops
    if reason is not None:
        drops[reason] += 1
        return False, drops

    needed = len(record)
    trace_overflow = trace_bytes + needed - TRACE_MAX_BYTES
    diagnostics_overflow = diagnostics_bytes + needed - DIAGNOSTICS_MAX_BYTES
    remaining = max(trace_overflow, diagnostics_overflow)
    cutoff = now - MAX_AGE_S
    for segment in sorted(closed_traces, key=lambda item: (item.oldest_record_at, item.path)):
        expired = segment.oldest_record_at <= cutoff
        if not expired and remaining <= 0:
            break
        try:
            remove(segment)
        except OSError:
            drops["storage_error"] += 1
            return False, drops
        remaining -= segment.size_bytes
        drops["expired" if expired else "storage_evicted"] += segment.records

    if remaining > 0:
        drops["storage_full"] += 1
        return False, drops
    return True, drops
