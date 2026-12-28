"""Estimate target tensor payload and context space from the pinned GLM checkpoint inventory."""

import json
import sys
from pathlib import Path

CONTEXT = 65_536
GIB = 1 << 30
RESERVE = 10 * GIB
ROUTED = ".mlp.experts.E."
PACKED_DTYPE = "U8"


def inventory(manifest: dict, config: dict) -> tuple[int, int, int]:
    """Return target bytes, bytes of eligible NVFP4 values, and one full session's state."""
    target = routed = 0
    for row in manifest["patterns"]:
        name = row["pattern"]
        if name.startswith(("model.visual.", "visual.")):
            continue
        layers = row["layers"]
        # Rows group tensors of identical shape and dtype, repeated once per layer (or per expert/layer).
        count = sum(layer < config["num_hidden_layers"] for layer in layers)
        size, remainder = divmod(row["bytes"] * count, len(layers))
        if remainder:
            raise ValueError(f"nonuniform tensor group: {name}")
        target += size
        if ROUTED in name and name.endswith(".weight") and row["dtype"] == PACKED_DTYPE:
            routed += size
    kda = (
        config["linear_num_heads"]
        * config["linear_head_dim"]
        * 4
        * (config["linear_head_dim"] + 3 * (config["linear_conv_kernel_dim"] - 1))
    )
    pool = config["index_kpool"]
    dsa = 2 * (
        CONTEXT * config["kv_lora_rank"]
        + (CONTEXT // pool + 1 + 2 * pool) * config["index_head_dim"]
    )
    cache = sum(
        {"linear_attention": kda, "deepseek_sparse_attention": dsa}[layer]
        for layer in config["layer_types"]
    )
    if not 0 < routed <= target:
        raise ValueError("inventory has no target routed NVFP4 weights")
    return target, routed, cache


def table(manifest: dict, config: dict, capacity: int) -> None:
    """Show remaining space after context and the host reserve, before native allocation overhead."""
    if capacity <= 0:
        raise ValueError("capacity must be positive bytes")
    target, routed, cache = inventory(manifest, config)
    sys.stdout.write(
        f"capacity {capacity} bytes; context {CONTEXT} tokens; load reserve {RESERVE} bytes\n"
    )
    sys.stdout.write(
        "routed bits | target tensor bytes | session bytes | bytes left for scratch, padding and runtime\n"
    )
    for bits in (4, 3, 2):
        payload = target - (4 - bits) * routed // 4
        sys.stdout.write(f"{bits} | {payload} | {cache} | {capacity - RESERVE - payload - cache}\n")


if __name__ == "__main__":
    table(
        json.loads(Path(sys.argv[1]).read_text()),
        json.loads(Path(sys.argv[2]).read_text())["text_config"],
        int(sys.argv[3]),
    )
