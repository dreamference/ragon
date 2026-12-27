"""Exercise the artifact verifier on real tensor files and native log records."""

import json
import struct
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "qa" / "windows_drafter_artifact.py"


def checkpoint(path, weights, shape, tag):
    header = {
        "__metadata__": {"tag": tag},
        "q_proj.weight": {"dtype": "U8", "shape": shape, "data_offsets": [0, len(weights)]},
    }
    data = json.dumps(header).encode()
    data += b" " * (-len(data) % 8)
    path.write_bytes(struct.pack("<Q", len(data)) + data + weights)


def native_log(cache):
    return (
        "drafter head: sparse, rank 256\n"
        "drafter: 1.53 GB, block 12, fc and conv projections NVFP4 (relative squared error 0.009032)\n"
        "load: drafter buffers            0.111 s (at  17.597 s) device  +1.010 GB ( 23.258 GB)\n"
        "load: sparse head                0.021 s (at  17.618 s) device  +0.155 GB ( 23.413 GB)\n"
        f"prefix KV store: {cache} MB of {cache} asked, allocated as used (65536 MB free)\n"
        "prompt 3 tokens: plain 32 tokens 1.00 tok/s | spec 32 tokens 2.00 tok/s, 8 steps, "
        "4.00 tokens/step | tokens identical, state identical, drafter context identical\n"
        "spec check passed\n"
    )


@pytest.fixture
def capture(tmp_path):
    (tmp_path / "candidate").mkdir()
    checkpoint(tmp_path / "source", bytes([1, 2]), [1, 2], "source")
    checkpoint(tmp_path / "candidate/model.safetensors", bytes([1, 3]), [1, 2], "variant")
    (tmp_path / "conversion.log").write_text(
        "all: squared error 9.1000e+02 -> 9.0000e+02 (1.1% less)\n"
    )
    for tier, cache in ((64, 2048), (128, 4096)):
        (tmp_path / f"load-{tier}.log").write_text(native_log(cache))
    return tmp_path


def verify(capture):
    return subprocess.run(
        [sys.executable, str(SCRIPT), str(capture / "source"), str(capture)],
        capture_output=True,
        text=True,
        check=False,
    )


def test_packed_change_and_both_tier_totals(capture):
    result = verify(capture)
    assert result.returncode == 0, result.stderr
    receipt = json.loads(result.stdout)
    assert receipt["changed"] == ["q_proj.weight"]
    assert receipt["tensors"]["q_proj.weight"]["shape"] == [1, 2]
    for tier, cache, budget in (("64", 2048, 6_000_000_000), ("128", 4096, 16_000_000_000)):
        account = receipt["memory"][tier]
        assert account["total_bytes"] == 2_701_000_000 + (cache << 20)
        assert account["budget_bytes"] == budget


@pytest.mark.parametrize(
    ("weights", "shape", "message"),
    [(b"\x01\x02", [1, 2], "no packed weights"), (b"\x01\x03", [2, 1], "shape or dtype")],
)
def test_rejects_repack_or_shape_change(capture, weights, shape, message):
    checkpoint(capture / "candidate/model.safetensors", weights, shape, "different metadata")
    result = verify(capture)
    assert result.returncode != 0
    assert message in result.stderr


@pytest.mark.parametrize(
    ("tier", "old", "new", "message"),
    [
        (64, "1.53 GB", "9.00 GB", "exceeds budget"),
        (128, "1.53 GB", "15.00 GB", "exceeds budget"),
        (64, "2048 MB of 2048", "512 MB of 2048", "prefix KV store"),
        (128, "head: sparse", "head: full", "drafter head"),
        (64, "spec check passed", "SPEC CHECK FAILED", "spec check passed"),
        (128, "8 steps", "0 steps", "expected one record"),
        (64, "+1.010 GB", "+0.010 GB", "unmeasurable drafter buffers"),
        (64, "+0.155 GB", "+0.000 GB", "unmeasurable sparse head"),
    ],
)
def test_rejects_incomplete_native_proof(capture, tier, old, new, message):
    path = capture / f"load-{tier}.log"
    path.write_text(path.read_text().replace(old, new))
    result = verify(capture)
    assert result.returncode != 0
    assert message in result.stderr


def test_rejects_short_payload_with_expected_dimensions(capture):
    checkpoint(capture / "candidate/model.safetensors", b"\x03", [1, 2], "short")
    result = verify(capture)
    assert result.returncode != 0
    assert "payload size does not match shape" in result.stderr
