"""Pre-flight disk rule for a model whose weights are mapped read-only.

specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md §4.1-4.2, §4.5: the size bound is the disk, not memory.
The weight files must leave at least `MIN_FREE_AFTER_WEIGHTS_GB` of the filesystem free. Mapped
pages are reclaimable, so the mapped size is checked against disk and page cache only.
"""

from __future__ import annotations

import shutil
from pathlib import Path
from typing import Final

MIN_FREE_AFTER_WEIGHTS_GB: Final[float] = 100.0

# Sidecars an exclusive node stops before the load (§4.5).
EXCLUSIVE_STOPS: Final[tuple[str, ...]] = ("diffusion", "searxng", "forge", "signal")


def disk_fit_problem(
    mmap_weights_gb: float | None,
    free_gb: float,
    page_cache_gb: float | None = None,
    already_on_disk_gb: float = 0.0,
) -> str | None:
    """Explains why a mapped-weights model does not fit, or None when it does.

    Args:
        mmap_weights_gb: The model's `mmap_weights_gb`; None means nothing is mapped (no check).
        free_gb: Free space on the model's filesystem, in GB.
        page_cache_gb: Memory available to the page cache; None skips that check.
        already_on_disk_gb: Weight bytes already downloaded, which free space no longer needs.

    Returns:
        str | None: The refusal text, naming the numbers, or None.
    """
    if mmap_weights_gb is None:
        return None
    needed = max(0.0, mmap_weights_gb - already_on_disk_gb)
    left = free_gb - needed
    if left < MIN_FREE_AFTER_WEIGHTS_GB:
        return (
            f"The model's files ({mmap_weights_gb:.0f} GB) do not fit the disk rule: "
            f"{free_gb:.0f} GB free, {left:.0f} GB would remain, "
            f"{MIN_FREE_AFTER_WEIGHTS_GB:.0f} GB must stay free."
        )
    if page_cache_gb is not None and page_cache_gb <= 0:
        return "No memory is left for the page cache that serves the mapped weights."
    return None


def check_model_disk(model_key: str, path: Path | str = "/") -> None:
    """Refuses (SystemExit) a model whose mapped weights do not fit the disk rule.

    Args:
        model_key: A model matrix key; a model without `mmap_weights_gb` passes.
        path: A path on the model's filesystem.
    """
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

    mapped = ModelMatrixRegistry.mmap_weights_gb(model_key)
    if mapped is None:
        return
    problem = disk_fit_problem(mapped, shutil.disk_usage(path).free / 1024**3)
    if problem:
        raise SystemExit(f"❌ Refusing to load: {problem}")


def sidecars_to_stop(model_key: str) -> tuple[str, ...]:
    """Returns the sidecars an exclusive model's node stops before the load; () when not exclusive."""
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

    return EXCLUSIVE_STOPS if ModelMatrixRegistry.is_exclusive(model_key) else ()
