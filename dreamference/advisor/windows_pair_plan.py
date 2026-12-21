"""One Windows advisor session at the fixed GLM-5.3 cut."""

from collections.abc import Callable
from dataclasses import dataclass
from typing import Final

GIB: Final = 1 << 30
CONTEXT: Final = 65_536
WINDOWS_RESERVE: Final = 12 * GIB
DEDICATED: Final = 96 * GIB


@dataclass(frozen=True)
class WindowsPairPlan:
    """Target checkpoint bytes and mixer counts for one stage, excluding vision and draft."""

    layers: str
    checkpoint_bytes: int
    matrix_bytes: int
    matrix_rows: int
    kda: int
    dsa: int

    @property
    def weights(self) -> int:
        """Counts one byte per BF16 matrix element and four bytes per row scale."""
        return self.checkpoint_bytes - self.matrix_bytes // 2 + self.matrix_rows * 4

    @property
    def cache(self) -> int:
        """Counts the F32 KDA state/history and BF16 DSA latents, pooled keys and tail."""
        kda = (64 * 128 * 128 + 3 * 3 * 64 * 128) * 4
        dsa = (CONTEXT * 512 + (CONTEXT // 4 + 1) * 128 + 2 * 4 * 128) * 2
        return self.kda * kda + self.dsa * dsa

    @classmethod
    def report(cls, emit: Callable[[str], None]) -> int:
        """Prints both lower bounds; returns failure when either exhausts dedicated memory."""
        # ragon-engine 000d3e8367607f17140f58a9688c66f476e4a416, tests/glm53/manifest.json.
        # Sum bytes, rank-two BF16 bytes, and BF16 rows by participating layer.
        # Assign embed to the front and final norm/head to the back.
        stages = (
            cls("embedding + 0-23", 94_743_712_264, 8_866_502_656, 1_508_984, 18, 6),
            cls("24-44 + norm/head", 93_682_963_768, 8_061_457_408, 1_358_404, 16, 5),
        )
        budget = DEDICATED - WINDOWS_RESERVE
        emit("One 65,536-token session per box. 96 GiB dedicated less 12 GiB Windows reserve.")
        emit(
            "Weight + cache only. Scratch, upload buffers and existing adapter use are additional."
        )
        fits = True
        for stage in stages:
            total = stage.weights + stage.cache
            margin = budget - total
            emit(
                f"{stage.layers}: weights {stage.weights} B + cache {stage.cache} B = "
                f"{total / GIB:.3f} GiB; margin {margin:+d} B"
            )
            fits = fits and margin > 0
        return 0 if fits else 1
