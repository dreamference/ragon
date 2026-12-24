"""The memory plan of the Windows advisor pair: one session per box at the fixed GLM-5.3 cut."""

from collections.abc import Callable, Iterator
from dataclasses import dataclass
from typing import Final

from dreamference.advisor.windows_pair_box import DEDICATED_MIB, WindowsPairBox
from dreamference.advisor.windows_pair_loader import (
    EXPERT_WIDTH,
    EXPERTS,
    HIDDEN,
    WindowsPairLoader,
)
from dreamference.advisor.windows_pair_storage import WindowsPairStorage

GIB: Final = 1 << 30
MIB: Final = 1 << 20
LAYERS: Final = 45
CUT: Final = 24
CONTEXT: Final = 65_536
CHUNK: Final = 512
# What a half leaves free of the GPU's memory: the desktop's share, the driver's headroom and what
# the plan does not count. So only what other programs are measured to hold comes off beside it.
RESERVE_MIB: Final = 12 * 1024
WINDOWS_RESERVE: Final = RESERVE_MIB * MIB
# A box set to 96 GiB may read up to 256 MiB less.
CARVE_OUT_MIB: Final = DEDICATED_MIB - 256
# What a half leaves of the memory Windows can still commit; GPU memory is charged to it as well.
COMMIT_RESERVE_MIB: Final = 10 * 1024
# What the named page file has above the shortfall: 512 MiB for the check's rows, 256 for a peak
# above the plan, and other programs' changes, 572 MiB in 95 minutes on an idle box.
PAGE_FILE_SPARE_MIB: Final = 2_048
# Left for what the plan cannot count: the driver rounds up about 65 separate buffers (cache,
# scratch, rows). That adds 1.3 MB if it rounds to 64 KiB, and 69 MB if it rounds to 2 MiB.
MIN_MARGIN: Final = 64 * MIB

# Shapes and sizes from the 33 shard headers of GLM-5.3-Flash-NVFP4.
VOCAB: Final = (154_880, HIDDEN)
FINAL_NORM: Final = 8_192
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

# The bytes of a layer's other tensors, which the pack keeps as they are.
LAYER_KEPT: Final = {
    "hc_attn_base": 96,
    "hc_attn_scale": 12,
    "hc_ffn_base": 96,
    "hc_ffn_scale": 12,
    "input_layernorm.weight": 8_192,
    "post_attention_layernorm.weight": 8_192,
}
KDA_KEPT: Final = {
    "self_attn.A_log": 256,
    "self_attn.dt_bias": 32_768,
    "self_attn.q_conv1d.weight": 131_072,
    "self_attn.k_conv1d.weight": 131_072,
    "self_attn.v_conv1d.weight": 131_072,
    "self_attn.o_norm.weight": 256,
}
DSA_KEPT: Final = {
    "self_attn.q_a_layernorm.weight": 3_072,
    "self_attn.kv_a_layernorm.weight": 1_024,
    "self_attn.indexer.k_norm.weight": 256,
    "self_attn.indexer.k_norm.bias": 256,
}
MOE_KEPT: Final = {"mlp.gate.e_score_correction_bias": 1_152}
DENSE_WIDTH: Final = 12_288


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

    def kept(self) -> Iterator[int]:
        """The bytes of every tensor the pack keeps, without the NVFP4 experts."""
        if self._heads:
            yield FINAL_NORM
        for layer in range(self.first, self.last + 1):
            yield from LAYER_KEPT.values()
            yield from (DSA_KEPT if self._dsa(layer) else KDA_KEPT).values()
            if layer >= DENSE_LAYERS:
                yield from MOE_KEPT.values()

    def expert_sets(self) -> Iterator[tuple[int, int]]:
        """Experts and width of each layer's NVFP4 set; a dense layer is a set of one."""
        for layer in range(self.first, self.last + 1):
            yield (1, DENSE_WIDTH) if layer < DENSE_LAYERS else (EXPERTS, EXPERT_WIDTH)

    def _slices(self) -> Iterator[int]:
        for matrix in self.matrices():
            yield from WindowsPairStorage.stored_bytes(*matrix)
        yield from self.kept()
        for experts, width in self.expert_sets():
            yield from WindowsPairLoader.expert_set(experts, width)

    @property
    def weights(self) -> int:
        """The bytes the loader holds for the half's weights, with the padding of each slice."""
        return WindowsPairLoader.held(self._slices())

    @property
    def scratch(self) -> int:
        """The engine's working buffers."""
        return WindowsPairLoader.scratch(CHUNK, CONTEXT)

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
        return self.weights + self.cache + self.scratch + self.rows + WindowsPairLoader.UPLOAD

    def margin(self, dedicated_mib: int = DEDICATED_MIB, in_use_mib: int = 0) -> int:
        """Bytes left on a box after the Windows reserve and what other programs hold."""
        return (dedicated_mib - in_use_mib) * MIB - WINDOWS_RESERVE - self.peak

    def refusal(self, box: WindowsPairBox) -> str:
        """Why the engine would not load the half on this box, in its words; empty when it would."""
        planned = -(-self.peak // MIB)
        free = box.dedicated_mib - box.in_use_mib
        if box.dedicated_mib < CARVE_OUT_MIB:
            return (
                f"dedicated GPU memory: the adapter has {box.dedicated_mib} MiB and the stage needs "
                f"at least {CARVE_OUT_MIB} MiB. Set the dedicated GPU memory to 96 GiB."
            )
        if (short := planned + RESERVE_MIB - free) > 0:
            return (
                f"dedicated GPU memory: the stage plans {planned} MiB and must leave {RESERVE_MIB} "
                f"MiB free, but only {free} of {box.dedicated_mib} MiB is free and other programs "
                f"hold {box.in_use_mib} MiB: short by {short} MiB, which would spill into shared "
                "memory. Close what else uses the GPU, or move the cut."
            )
        if box.commit_mib is not None:
            short = planned + COMMIT_RESERVE_MIB - box.commit_mib
            if short > 0:
                return (
                    f"system commit: the stage plans {planned} MiB and must leave "
                    f"{COMMIT_RESERVE_MIB} MiB, but only {box.commit_mib} MiB is available: short "
                    f"by {short} MiB. {self._page_file_advice(short, box.page_file_mib)}"
                )
        if self.margin(box.dedicated_mib, box.in_use_mib) < MIN_MARGIN:
            return (
                f"packed load leaves less than the {MIN_MARGIN // MIB} MiB driver margin: other "
                f"programs hold {box.in_use_mib} MiB of the dedicated GPU memory. Close what else "
                "uses the GPU."
            )
        return ""

    @staticmethod
    def _page_file_advice(short: int, page_file_mib: int | None) -> str:
        """The Windows setting, and the size to enter when the present size is known."""
        wanted = short + PAGE_FILE_SPARE_MIB
        if page_file_mib is None:
            now, enter = f"Enlarge that computer's page file by at least {wanted} MB", ""
        else:
            size = -(-(page_file_mib + wanted) // 1024) * 1024
            now = f"The page file is {page_file_mib} MB now"
            enter = f", then enter {size} MB as both the initial and the maximum size"
        return (
            f"{now}. The size that Windows manages does not grow in time for this load. In Windows, "
            "open System, Advanced system settings, Performance, Settings, Advanced, Virtual "
            "memory, Change. Turn off the automatic size and choose Custom size"
            f"{enter}."
        )

    @classmethod
    def report(
        cls, emit: Callable[[str], None], boxes: tuple[WindowsPairBox, WindowsPairBox]
    ) -> int:
        """Prints both plans; returns failure when a box is short or its reading is invalid."""
        emit("One 65,536-token session per box; 12 GiB of each GPU stays reserved for Windows.")
        failed = False
        for stage, box in zip(cls.pair(), boxes, strict=True):
            try:
                box.check()
            except ValueError as error:
                failed = True
                emit(f"❌ {stage.label}: {error}. Read this box again.")
                continue
            budget = box.dedicated_mib * MIB - WINDOWS_RESERVE
            margin = stage.margin(box.dedicated_mib, box.in_use_mib)
            emit(
                f"{stage.label}: weights {stage.weights} B + cache {stage.cache} B + "
                f"scratch {stage.scratch} B + rows {stage.rows} B + upload {WindowsPairLoader.UPLOAD} B + "
                f"other programs {box.in_use_mib * MIB} B = "
                f"{(budget - margin) / GIB:.3f} of {budget / GIB:.3f} GiB; margin {margin:+d} B"
            )
            if why := stage.refusal(box):
                failed = True
                emit(f"❌ {stage.label} does not fit: {why}")
        return int(failed)
