"""What the advisor's stage loader takes on the GPU for one half; the memory plan counts by this rule.

The Windows loader must keep this layout, or the plan no longer holds:

- One device block holds all weights of the half. It is asked for once, at its full size.
- Each tensor of the pack takes one slice of that block, and so does each scale tensor. A slice
  starts on a 4,096-byte boundary.
- An NVFP4 expert is one slice: its gate, up and down values with their block scales. The set has one
  slice of 8-byte pointers and one slice of matrix scales (F32, three per expert). The scalars of an
  expert are read on the host. A slice for each of them would add 148 MB to the front half.
- Uploads go through four pinned 64 MiB host buffers. The two 64 MiB device buffers hold only expert
  tensors before they are tiled; every other tensor is copied straight into its slice.
"""

from collections.abc import Iterable
from typing import Final

HIDDEN: Final = 4_096
EXPERTS: Final = 288
TOP_K: Final = 8
EXPERT_WIDTH: Final = 2_048
SLICE: Final = 4_096
SCRATCH_SLICE: Final = 256
UPLOAD_BUFFER: Final = 64 << 20


class WindowsPairLoader:
    """Bytes held on the GPU, from the sizes of what is loaded."""

    # The four host buffers are not GPU memory on a box with dedicated memory. They are counted
    # because the loader's own plan counts them: 256 MiB that the driver can use.
    UPLOAD: Final = (4 + 2) * UPLOAD_BUFFER

    @staticmethod
    def aligned(size: int, boundary: int = SLICE) -> int:
        """`size` rounded up to a boundary."""
        return -(-size // boundary) * boundary

    @classmethod
    def held(cls, slices: Iterable[int]) -> int:
        """The size of the block that holds these slices."""
        return sum(cls.aligned(size) for size in slices)

    @staticmethod
    def expert_set(experts: int, width: int) -> list[int]:
        """The slices of one set of NVFP4 experts: a block for each, the pointers, the scales."""
        values = 3 * width * HIDDEN
        return [values // 2 + values // 16] * experts + [experts * 8, experts * 3 * 4]

    @classmethod
    def _expert_scratch(cls, rows: int) -> int:
        picks = rows * TOP_K
        buffers = (
            rows * EXPERTS * 4,
            picks * 4,
            picks * 4,
            (2 * EXPERTS + 2 + picks) * 4,
            rows * HIDDEN // 2,
            rows * HIDDEN // 16,
            picks * EXPERT_WIDTH // 2,
            picks * EXPERT_WIDTH // 16,
            picks * HIDDEN * 2,
            rows * HIDDEN * 2,
            rows * EXPERT_WIDTH * 2,
            rows * HIDDEN * 2,
        )
        return sum(cls.aligned(size, SCRATCH_SLICE) for size in buffers)

    @classmethod
    def scratch(cls, rows: int, context: int) -> int:
        """The engine's scratch_plan for a half with both kinds of attention."""
        # BF16 values per row: five hidden rows, the widest projections, the widest attention
        # output, and the latents, keys and queries of the sparse attention's index.
        values = 5 * HIDDEN + (5 * 8_192 + 2 * 128 + 64) + 64 * 256
        values += 2 * 1_536 + 512 + 2 * 128 + 32 * 128 + 32
        streams = (4 + 4 * 4 + 8 * 24) * 4
        attended = (2_048 + 4 - 1) * 4 + 2 * 64 * 512 * 2
        select = ((context + rows) // 4 + 1) * 4
        return rows * (values * 2 + streams + attended + select) + cls._expert_scratch(rows)
