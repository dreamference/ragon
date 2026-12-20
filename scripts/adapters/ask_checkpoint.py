"""Reconstruct the served text weights for a GB10 training pilot using the pinned engine's CPU reader."""

import argparse
import hashlib
import json
import runpy
from collections import defaultdict
from pathlib import Path
from tempfile import TemporaryDirectory

import torch
from safetensors.torch import save_file

REVISION = "52d1adc5f38aa5ebf099c29ed7025ba34cfbb854"
READER_SHA256 = "af1d21fde439ff4393989fa6ff12f896f3f69f8416636518a7c46f6b06ca94a1"
HEAD_WEIGHT = "lm_head.weight"
PACKED = "U8"
PREFIX = "model.language_model."


def parameters(snapshot):
    """Yield the text checkpoint keys and their training-model names."""
    mapping = json.loads((snapshot / "model.safetensors.index.json").read_text())["weight_map"]
    for key in mapping:
        if not (key.startswith(PREFIX) or key == HEAD_WEIGHT):
            continue
        if key.endswith(
            (".input_scale", ".weight_scale", ".weight_scale_2", ".k_scale", ".v_scale")
        ):
            continue
        yield key, key.replace(PREFIX, "model.", 1)


def tensor(reader, key):
    """Reconstruct one parameter in bounded row blocks."""
    if reader.dtype(key) not in {"F8_E4M3", "U8"}:
        return torch.from_numpy(reader.f32(key)).to(torch.bfloat16)
    raw = reader.raw(key)
    rows, cols = raw.shape
    out = torch.empty(
        (rows, cols * (2 if reader.dtype(key) == PACKED else 1)), dtype=torch.bfloat16
    )
    for start in range(0, rows, 256):
        stop = min(rows, start + 256)
        chunk = reader.weight(key.removesuffix(".weight"), rows=(start, stop))
        out[start:stop].copy_(torch.from_numpy(chunk))
    return out


def reconstruct(snapshot, reader_source, destination):
    """Write a text-only BF16 checkpoint from the pinned production snapshot."""
    from dreamference.hardware.adapter_base_digest import AdapterBaseDigest

    if (
        snapshot.name != REVISION
        or hashlib.sha256(reader_source.read_bytes()).hexdigest() != READER_SHA256
    ):
        raise ValueError("use the pinned default snapshot and its engine reference reader")
    if destination.exists():
        raise FileExistsError(destination)
    reader = runpy.run_path(str(reader_source))["Checkpoint"](str(snapshot))
    groups = defaultdict(list)
    for src, dst in parameters(snapshot):
        group = ".".join(dst.split(".")[:3]) if dst.startswith("model.layers.") else dst
        groups[group].append((src, dst))
    config = json.loads((snapshot / "config.json").read_text())["text_config"]
    config.update(architectures=["Qwen3_5ForCausalLM"], dtype="bfloat16")
    with TemporaryDirectory(dir=destination.parent) as temp:
        stage = Path(temp) / "base"
        stage.mkdir()
        index = {}
        for number, group in enumerate(sorted(groups)):
            shard = f"model-{number + 1:05d}-of-{len(groups):05d}.safetensors"
            weights = {dst: tensor(reader, src) for src, dst in groups[group]}
            save_file(weights, stage / shard, metadata={"format": "pt"})
            index.update(dict.fromkeys(weights, shard))
            del weights
        (stage / "model.safetensors.index.json").write_text(
            json.dumps({"metadata": {}, "weight_map": index})
        )
        (stage / "config.json").write_text(json.dumps(config))
        (stage / "source.json").write_text(
            json.dumps({"revision": REVISION, "digest": AdapterBaseDigest.compute(snapshot)})
        )
        stage.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("engine_reader", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    reconstruct(args.snapshot, args.engine_reader, args.output)
