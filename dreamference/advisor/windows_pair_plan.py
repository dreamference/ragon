"""The memory plan of the Windows advisor pair: one session per box at the fixed GLM-5.3 cut."""

from collections.abc import Callable, Iterator
from dataclasses import dataclass
from typing import Final

from dreamference.advisor.windows_pair_storage import WindowsPairStorage

GIB: Final = 1 << 30
MIB: Final = 1 << 20
LAYERS: Final = 45
CUT: Final = 24
CONTEXT: Final = 65_536
CHUNK: Final = 512
WINDOWS_RESERVE: Final = 12 * GIB
DEDICATED_MIB: Final = 96 * 1024
# The desktop and other programs hold about 180 MiB on an idle box.
ADAPTER_MIB: Final = 256
# The engine's loader keeps 384 MiB of upload buffers while it reads a stage.
STAGING: Final = 384 * MIB
# The engine's scratch_plan at 512 rows and 65,536 tokens.
SCRATCH: Final = 244_319_488
# One uploader block: a smaller margin can be lost to rounding when the weights are allocated.
MIN_MARGIN: Final = 64 * MIB

# Checkpoint bytes, summed from the 33 shard headers of GLM-5.3-Flash-NVFP4.
DENSE_LAYER: Final = 362_201_840
KDA_LAYER: Final = 4_406_829_656
DSA_LAYER: Final = 4_380_980_824
FINAL_NORM: Final = 8_192
VOCAB: Final = (154_880, 4_096)
DENSE_LAYERS: Final = 3
DSA_EVERY: Final = 4

# The BF16 matrices of a layer, by the tensor name after its layer prefix.
HYPER: Final = {"hc_attn_fn": (24, 16_384), "hc_ffn_fn": (24, 16_384)}
KDA: Final = {
    "self_attn.q_proj.weight": (8_192, 4_096),
    "self_attn.k_proj.weight": (8_192, 4_096),
    "self_attn.v_proj.weight": (8_192, 4_096),
    "self_attn.o_proj.weight": (4_096, 8_192),
    "self_attn.f_a_proj.weight": (128, 4_096),
    "self_attn.f_b_proj.weight": (8_192, 128),
    "self_attn.g_a_proj.weight": (128, 4_096),
    "self_attn.g_b_proj.weight": (8_192, 128),
    "self_attn.b_proj.weight": (64, 4_096),
}
DSA: Final = {
    "self_attn.o_proj.weight": (4_096, 16_384),
    "self_attn.q_a_proj.weight": (1_536, 4_096),
    "self_attn.q_b_proj.weight": (16_384, 1_536),
    "self_attn.kv_a_proj_with_mqa.weight": (512, 4_096),
    "self_attn.kv_b_proj.weight": (32_768, 512),
    "self_attn.indexer.wq_b.weight": (4_096, 1_536),
    "self_attn.indexer.wk.weight": (128, 4_096),
    "self_attn.indexer.weights_proj.weight": (32, 4_096),
    "self_attn.indexer.index_kpool_compress_gate": (128, 4_096),
    "self_attn.indexer.index_kpool_compress_ape": (4, 128),
}
MOE: Final = {
    "mlp.gate.weight": (288, 4_096),
    "mlp.shared_experts.gate_proj.weight": (2_048, 4_096),
    "mlp.shared_experts.up_proj.weight": (2_048, 4_096),
    "mlp.shared_experts.down_proj.weight": (4_096, 2_048),
}


@dataclass(frozen=True)
class WindowsPairPlan:
    """What one box must hold for layers `first` to `last`, without vision and the draft layer."""

    first: int
    last: int
    sessions: int = 1

    @classmethod
    def pair(cls, cut: int = CUT) -> tuple["WindowsPairPlan", "WindowsPairPlan"]:
        """The front and the back half."""
        return cls(0, cut - 1), cls(cut, LAYERS - 1)

    @staticmethod
    def _dsa(layer: int) -> bool:
        return (layer + 1) % DSA_EVERY == 0

    @property
    def _embeds(self) -> bool:
        return self.first == 0

    @property
    def _heads(self) -> bool:
        return self.last == LAYERS - 1

    @property
    def label(self) -> str:
        """The half in words."""
        start = "embedding + " if self._embeds else ""
        return f"{start}{self.first}-{self.last}{' + norm/head' if self._heads else ''}"

    def matrices(self) -> Iterator[tuple[str, int, int]]:
        """Name, rows and columns of every BF16 matrix of the half."""
        if self._embeds:
            yield "model.language_model.embed_tokens.weight", *VOCAB
        if self._heads:
            yield "lm_head.weight", *VOCAB
        for layer in range(self.first, self.last + 1):
            mixer = DSA if self._dsa(layer) else KDA
            mlp = {} if layer < DENSE_LAYERS else MOE
            for name, shape in (HYPER | mixer | mlp).items():
                yield f"model.language_model.layers.{layer}.{name}", *shape

    @property
    def checkpoint(self) -> int:
        """The half's bytes in the original checkpoint."""
        total = VOCAB[0] * VOCAB[1] * 2 * (self._embeds + self._heads)
        total += FINAL_NORM * self._heads
        for layer in range(self.first, self.last + 1):
            if layer < DENSE_LAYERS:
                total += DENSE_LAYER
            else:
                total += DSA_LAYER if self._dsa(layer) else KDA_LAYER
        return total

    @property
    def weights(self) -> int:
        """The half's bytes as packed."""
        saved = sum(
            rows * cols * 2 - WindowsPairStorage.stored_bytes(name, rows, cols)
            for name, rows, cols in self.matrices()
        )
        return self.checkpoint - saved

    @property
    def cache(self) -> int:
        """F32 KDA state and history; BF16 DSA latents, pooled keys and tail."""
        kda = (64 * 128 * 128 + 3 * 3 * 64 * 128) * 4
        dsa = (CONTEXT * 512 + (CONTEXT // 4 + 1) * 128 + 2 * 4 * 128) * 2
        layers = range(self.first, self.last + 1)
        return self.sessions * sum(dsa if self._dsa(layer) else kda for layer in layers)

    @property
    def rows(self) -> int:
        """Four BF16 streams and a token id per row; the last stage also keeps one F32 logit row."""
        return CHUNK * (4 * 4_096 * 2 + 4) + VOCAB[0] * 4 * self._heads

    @property
    def peak(self) -> int:
        """Everything the engine allocates on the GPU, at its highest point during the load."""
        return self.weights + self.cache + SCRATCH + self.rows + STAGING

    def margin(self, dedicated_mib: int = DEDICATED_MIB, in_use_mib: int = 0) -> int:
        """Bytes left on a box after the Windows reserve and what other programs hold."""
        adapter = max(in_use_mib, ADAPTER_MIB) * MIB
        return dedicated_mib * MIB - WINDOWS_RESERVE - adapter - self.peak

    @classmethod
    def report(
        cls,
        emit: Callable[[str], None],
        dedicated_mib: tuple[int, int] = (DEDICATED_MIB, DEDICATED_MIB),
        in_use_mib: tuple[int, int] = (0, 0),
    ) -> int:
        """Prints both plans; returns failure when a box is short."""
        emit("One 65,536-token session per box; 12 GiB of each GPU stays reserved for Windows.")
        short = False
        for stage, dedicated, in_use in zip(cls.pair(), dedicated_mib, in_use_mib, strict=True):
            budget = dedicated * MIB - WINDOWS_RESERVE
            margin = stage.margin(dedicated, in_use)
            emit(
                f"{stage.label}: weights {stage.weights} B + cache {stage.cache} B + "
                f"scratch {SCRATCH} B + rows {stage.rows} B + upload {STAGING} B + "
                f"other programs {max(in_use, ADAPTER_MIB) * MIB} B = "
                f"{(budget - margin) / GIB:.3f} of {budget / GIB:.3f} GiB; margin {margin:+d} B"
            )
            if margin < MIN_MARGIN:
                short = True
                emit(
                    f"❌ {stage.label} does not fit: this box is {MIN_MARGIN - margin} B short "
                    f"of the plan with its {MIN_MARGIN // MIB} MiB margin. Do not load it here."
                )
        return int(short)
