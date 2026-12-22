"""How each advisor matrix is stored for the Windows pair, shared by the packer and the memory plan."""

import re
from typing import TYPE_CHECKING, Final

if TYPE_CHECKING:
    import torch

# Attention and shared-expert matrices take 4 bits; every other BF16 matrix takes 8. With 8 bits
# throughout, the front half is 1.5 GB over its 84 GiB. The set is all of both families, not the
# smallest one that fits: b_proj at 8 bits would cost the front only 2 MB more.
FOUR_BIT: Final = re.compile(
    r"model\.language_model\.layers\.\d+\.(self_attn\.[\w.]+|mlp\.shared_experts\.\w+)\.weight"
)
ROW_SCALE: Final = ".ragon_row_scale"
BLOCK_SCALE: Final = "_scale"
TENSOR_SCALE: Final = "_scale_2"
INPUT_SCALE: Final = "input_scale"
SCALE_NAMES: Final = (ROW_SCALE, ".weight_scale", ".weight_scale_2", "." + INPUT_SCALE)
VALUES_PER_BYTE: Final = 2
BLOCK: Final = 16
MATRIX_RANK: Final = 2
# The names safetensors gives the value and block-scale types.
EIGHT_BIT_DTYPE: Final = "I8"
FOUR_BIT_DTYPE: Final = "U8"
BLOCK_SCALE_DTYPE: Final = "F8_E4M3"
# The largest E2M1 value times the largest E4M3 value.
NVFP4_PEAK: Final = 6.0 * 448.0
SMALLEST_NORMAL: Final = 2.0**-126
E2M1_BOUNDS: Final = (0.25, 0.75, 1.25, 1.75, 2.5, 3.5, 5.0)
NEGATIVE: Final = 8
CHUNK_VALUES: Final = 1 << 20


class WindowsPairStorage:
    """Store a BF16 matrix as NVFP4 (4-bit) or as I8 with one F32 scale per row."""

    @staticmethod
    def four_bit(name: str) -> bool:
        """True when this matrix belongs to the set that may be stored in 4 bits."""
        return FOUR_BIT.fullmatch(name) is not None

    @classmethod
    def stored_bytes(cls, name: str, rows: int, cols: int) -> tuple[int, ...]:
        """The bytes of a matrix's values, followed by those of each scale tensor."""
        if cls.four_bit(name):
            return rows * cols // VALUES_PER_BYTE, rows * cols // BLOCK, 4
        return rows * cols, rows * 4

    @classmethod
    def scales(cls, name: str, dtype: str, shape: list[int]) -> dict[str, tuple[str, list[int]]]:
        """The scale tensors a stored tensor needs, with their dtypes and shapes.

        A routed or dense expert comes from the checkpoint with an activation scale; the matrices
        the packer converts to 4 bits have none.

        Raises:
            ValueError: The values are not a matrix of whole blocks.
        """
        if dtype not in {EIGHT_BIT_DTYPE, FOUR_BIT_DTYPE}:
            return {}
        block = BLOCK // VALUES_PER_BYTE if dtype == FOUR_BIT_DTYPE else 1
        if len(shape) != MATRIX_RANK or not all(shape) or shape[1] % block:
            raise ValueError(f"malformed {dtype} matrix: {name} has shape {shape}")
        if dtype == EIGHT_BIT_DTYPE:
            return {name + ROW_SCALE: ("F32", shape[:1])}
        needed: dict[str, tuple[str, list[int]]] = {
            name + BLOCK_SCALE: (BLOCK_SCALE_DTYPE, [shape[0], shape[1] // block]),
            name + TENSOR_SCALE: ("F32", []),
        }
        if not cls.four_bit(name):
            needed[name.removesuffix("weight") + INPUT_SCALE] = ("F32", [])
        return needed

    @classmethod
    def encode(cls, name: str, matrix: "torch.Tensor") -> dict[str, "torch.Tensor"]:
        """The value tensor under its own name, followed by its scales.

        Raises:
            ValueError: The matrix is empty, nonfinite, or its rows do not divide into 4-bit blocks.
        """
        import torch

        if not matrix.numel():
            raise ValueError(f"empty BF16 matrix: {name}")
        if not torch.isfinite(matrix).all():
            raise ValueError(f"nonfinite BF16 matrix: {name}")
        if cls.four_bit(name):
            values, blocks, scale = cls._nvfp4(name, matrix)
            return {name: values, name + BLOCK_SCALE: blocks, name + TENSOR_SCALE: scale}
        values, rows = cls._int8(matrix)
        return {name: values, name + ROW_SCALE: rows}

    @staticmethod
    def _int8(matrix: "torch.Tensor") -> tuple["torch.Tensor", "torch.Tensor"]:
        """Round to nearest even; reconstruction error is at most half the stored row scale."""
        import torch

        rows, cols = matrix.shape
        values = torch.empty((rows, cols), dtype=torch.int8)
        scales = torch.empty(rows, dtype=torch.float32)
        chunk = max(1, CHUNK_VALUES // cols)
        for start in range(0, rows, chunk):
            tile = matrix[start : start + chunk].double()
            peak = tile.abs().amax(dim=1)
            # A very small BF16 row can need a subnormal F32 scale.
            scale = torch.where(peak == 0, 1.0, (peak / 127).clamp_min(2.0**-149)).float()
            scales[start : start + chunk] = scale
            values[start : start + chunk] = (tile / scale[:, None]).round().clamp(-127, 127)
        return values, scales

    @staticmethod
    def _nvfp4(
        name: str, matrix: "torch.Tensor"
    ) -> tuple["torch.Tensor", "torch.Tensor", "torch.Tensor"]:
        """The checkpoint's own NVFP4 layout, by the rule of the engine's host quantize_nvfp4.

        F32 arithmetic. A value halfway between two codes takes the smaller magnitude, and the first
        value of a byte is in its low nibble. The error is at most one block scale; blocks over 64
        times smaller than the matrix peak have coarser scales and may lose up to three.
        """
        import torch

        rows, cols = matrix.shape
        if cols % BLOCK:
            raise ValueError(f"a 4-bit row must be a multiple of {BLOCK} values: {name}")
        peak = matrix.abs().max().float()
        unit = peak / torch.tensor(NVFP4_PEAK) if peak > 0 else torch.tensor(1.0)
        if unit < SMALLEST_NORMAL:
            raise ValueError(f"the values are too small for a 4-bit scale: {name}")
        values = torch.empty((rows, cols // 2), dtype=torch.uint8)
        scales = torch.empty((rows, cols // BLOCK), dtype=torch.float8_e4m3fn)
        bounds = torch.tensor(E2M1_BOUNDS)
        chunk = max(1, CHUNK_VALUES // cols)
        for start in range(0, rows, chunk):
            tile = matrix[start : start + chunk].float().unflatten(1, (-1, BLOCK))
            block = tile.abs().amax(dim=2) / torch.tensor(6.0) / unit
            stored = block.clamp_min(2.0**-9).to(torch.float8_e4m3fn)
            scaled = tile / (stored.float() * unit)[..., None]
            code = torch.bucketize(scaled.abs(), bounds).to(torch.uint8)
            code += NEGATIVE * ((scaled < 0) & (code > 0)).to(torch.uint8)
            code = code.flatten(1)
            values[start : start + chunk] = code[:, ::2] | (code[:, 1::2] << 4)
            scales[start : start + chunk] = stored
        return values, scales, unit
