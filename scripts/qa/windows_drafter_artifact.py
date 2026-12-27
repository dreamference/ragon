"""Verify one offline scale-search conversion and its two native load receipts."""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import struct
import sys
from decimal import Decimal
from pathlib import Path
from typing import BinaryIO

SCALE_DTYPE = "F8_E4M3"
PACKED_DTYPE = "U8"
ELEMENT_BYTES = {SCALE_DTYPE: 1, PACKED_DTYPE: 1, "BF16": 2, "F32": 4}
# Lower bounds for the pinned DFlash2 model. Include both sessions' K/V rings and both BF16 head matrices.
MIN_PHASE_BYTES = {
    "drafter buffers": 2 * 2 * 5 * (2048 + 6144) * 1024 * 2,
    "sparse head": (248320 + 5120) * 256 * 2,
}
MAX_HEADER_BYTES = 100_000_000
TIER_PROFILES = {64: (2048, 6_000_000_000), 128: (4096, 16_000_000_000)}


def digest_region(stream: BinaryIO, start: int, length: int) -> str:
    """Hash tensor data independently of safetensors header order and metadata."""
    stream.seek(start)
    digest = hashlib.sha256()
    while length:
        chunk = stream.read(min(length, 1024 * 1024))
        if not chunk:
            raise ValueError("truncated tensor payload")
        digest.update(chunk)
        length -= len(chunk)
    return digest.hexdigest()


def inventory(path: Path) -> dict:
    """Describe each tensor by dimensions, dtype and payload digest."""
    with path.open("rb") as stream:
        (size,) = struct.unpack("<Q", stream.read(8))
        if size > MAX_HEADER_BYTES:
            raise ValueError("invalid safetensors header length")
        header = json.loads(stream.read(size))
        header.pop("__metadata__", None)
        tensors = {}
        for name, spec in header.items():
            start, end = spec["data_offsets"]
            if not 0 <= start < end <= path.stat().st_size - size - 8:
                raise ValueError(f"invalid payload offsets for {name}")
            if end - start != math.prod(spec["shape"]) * ELEMENT_BYTES[spec["dtype"]]:
                raise ValueError(f"payload size does not match shape for {name}")
            tensors[name] = {
                "shape": spec["shape"],
                "dtype": spec["dtype"],
                "sha256": digest_region(stream, size + 8 + start, end - start),
            }
        return tensors


def conversion(source: Path, candidate: Path) -> dict:
    """Check that the candidate preserves the source contract and changes packed values."""
    before, after = inventory(source), inventory(candidate)
    if before.keys() != after.keys():
        raise ValueError("tensor names changed")
    changed = []
    for name, tensor in after.items():
        original = before[name]
        if (tensor["shape"], tensor["dtype"]) != (original["shape"], original["dtype"]):
            raise ValueError(f"shape or dtype changed for {name}")
        if tensor["sha256"] != original["sha256"]:
            if not (name.endswith(".weight_scale") and tensor["dtype"] == SCALE_DTYPE) and not (
                name.endswith(".weight") and tensor["dtype"] == PACKED_DTYPE
            ):
                raise ValueError(f"unexpected tensor change for {name}")
            changed.append(name)
    if not any(name.endswith(".weight") for name in changed):
        raise ValueError("conversion changed no packed weights")
    return {"changed": sorted(changed), "tensors": after}


def one(pattern: str, log: str) -> str:
    """Require one unambiguous record from this invocation."""
    hits = re.findall(pattern, log, re.MULTILINE)
    if len(hits) != 1:
        raise ValueError(f"expected one record matching {pattern}")
    return hits[0]


def memory(tier: int, log: str) -> dict:
    """Account for resident weights and measured load-phase increments at the requested cache size."""
    cache_mib, limit = TIER_PROFILES[tier]
    one(r"^(drafter head: sparse,.*)$", log)
    one(r"^(spec check passed)$", log)
    one(
        r"^prompt .*?spec \d+ tokens [\d.]+ tok/s, [1-9]\d* steps, "
        r".*tokens identical, state identical, drafter context identical$",
        log,
    )
    one(rf"^(prefix KV store: {cache_mib} MB of {cache_mib} asked\b.*)$", log)
    weights = Decimal(
        one(r"^drafter: (\d+\.\d{2}) GB, block 12, fc and conv projections NVFP4\b", log)
    )
    if weights <= 0:
        raise ValueError("missing resident drafter weights")
    # Weights print to .01 decimal GB. Each synchronized device-memory delta prints to .001 GB.
    components = {"weight_bytes_rounded_up": int((weights + Decimal("0.005")) * 10**9)}
    for phase, minimum in MIN_PHASE_BYTES.items():
        delta = Decimal(one(rf"^load: {phase}\s+[^\n]*?device\s+\+([\d.]+) GB", log))
        upper = int((delta + Decimal("0.0005")) * 10**9)
        if upper < minimum:
            raise ValueError(f"unmeasurable {phase}")
        components[phase.replace(" ", "_") + "_bytes_rounded_up"] = upper
    total = sum(components.values()) + (cache_mib << 20)
    if total > limit:
        raise ValueError(f"{tier} GB profile exceeds budget by {total - limit} bytes")
    return {
        **components,
        "prefix_cache_bytes": cache_mib << 20,
        "total_bytes": total,
        "budget_bytes": limit,
    }


def main() -> None:
    """Print the inventory, conversion objective and tier receipts after every check passes."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("run", type=Path)
    args = parser.parse_args()
    evidence = args.run
    result = conversion(args.source, evidence / "candidate" / "model.safetensors")
    objective = one(r"^all: squared error (.+)$", (evidence / "conversion.log").read_text())
    match = re.fullmatch(r"([\d.e+-]+) -> ([\d.e+-]+) \([\d.]+% less\)", objective)
    if match is None:
        raise ValueError("invalid conversion objective")
    before, after = match.groups()
    if not 0 <= Decimal(after) <= Decimal(before):
        raise ValueError("reported squared error increased")
    result["squared_error"] = objective
    result["memory"] = {
        tier: memory(tier, (evidence / f"load-{tier}.log").read_text()) for tier in TIER_PROFILES
    }
    sys.stdout.write(json.dumps(result, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
