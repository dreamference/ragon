"""Weight-free checks for the one-box advisor study."""

import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

KIT = Path(__file__).resolve().parents[1] / "scripts/studies/advisor_packing"


@pytest.mark.skipif(shutil.which("c++") is None, reason="needs a C++ compiler")
def test_resident_tiles_match_golden_bytes_and_tensor_core_words(tmp_path: Path) -> None:
    """Compare every packed word and scale at both precisions and the native control."""
    check = tmp_path / "tile-check"
    subprocess.run(["c++", "-std=c++17", str(KIT / "tile_check.cpp"), "-o", str(check)], check=True)
    subprocess.run([str(check)], check=True, cwd=tmp_path)


def test_a_wrong_packed_kernel_stops_the_study_before_any_quality_run(tmp_path: Path) -> None:
    """Stand-in programs: equal bytes pass, one changed width and inputs that cannot differ have exit 6."""

    def programs(root: Path, wrong: str = "", output: str = "$1") -> None:
        for name in ("baseline", "2", "3", "4"):
            (root / name).mkdir(parents=True)
            check = root / name / "advisor-kernel-check"
            fault = "x" if name == wrong else ""
            check.write_text(f'#!/bin/sh\nprintf %s "{output}{fault}" > "$2"\n')
            check.chmod(0o755)

    for case, options, code, message in (
        ("good", {}, 0, "equals the stock kernel"),
        ("wrong", {"wrong": "2"}, 6, "WRONG KERNEL: 2 bits"),
        ("blind", {"output": "same"}, 6, "BLIND CHECK"),
    ):
        programs(tmp_path / case, **options)
        done = subprocess.run(
            [
                "bash",
                str(KIT / "study.sh"),
                "kernels",
                str(tmp_path / case),
                str(tmp_path / f"{case}-out"),
            ],
            capture_output=True,
            text=True,
        )
        assert done.returncode == code
        assert message in done.stdout + done.stderr


def test_paired_answers_count_changed_tokens_and_exclude_prefill(tmp_path: Path) -> None:
    """Compare the actual native row format, then reject rows from a different checkpoint."""
    prompts = tmp_path / "prompts"
    prompts.write_text(
        json.dumps({"id": "p", "render": {e: {"ids_sha256": e} for e in ("low", "high")}})
    )
    argv = [sys.executable, str(KIT / "paired.py"), str(prompts)]
    for cut in (24, 45):
        binary = tmp_path / f"binary-{cut}"
        binary.write_bytes(bytes([cut]))
        run = {
            "build": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "ckpt": "source",
            "cut": cut,
            "stop": [9],
        }
        run.update(layers=45, weights="bf16" if cut == 24 else "w8", max_chunk=512)
        rows = [
            {
                "run": run,
                "prompt_id": "p",
                "effort": effort,
                "prompt_sha256": effort,
                "max_new": 2048 if effort == "low" else 4096,
                "end": "stop",
                "ids": [1 if cut == 24 or effort == "low" else 2, 3, 9],
                "prefill_ms": 1000,
                "decode_ms": 4 if cut == 24 else 2,
            }
            for effort in ("high", "low")
        ]
        output = tmp_path / f"answers-{cut}"
        output.write_text("".join(json.dumps(row) + "\n" for row in rows))
        argv.extend((str(binary), str(output)))
    comparison = subprocess.run(argv, capture_output=True, text=True)
    assert comparison.returncode == 3
    report = comparison.stdout
    assert "low | 1/1 | 500.000 | 1000.000 | 1 | w8" in report
    assert "high | 0/1 | 500.000 | 1000.000 | 1 | w8" in report
    identical = [{**r, "ids": [1, 3, 9]} for r in rows]
    output.write_text("".join(json.dumps(row) + "\n" for row in identical))
    assert subprocess.run(argv, capture_output=True).returncode == 0
    for invalid, message in (
        (rows[:1], "missing answers"),
        ([*rows, rows[0]], "repeated prompt"),
        ([{**r, "run": {**run, "build": "other"}} for r in rows], "wrong binary"),
        ([{**r, "run": {**run, "ckpt": "other"}} for r in rows], "checkpoint"),
        ([{**r, "run": {**run, "weights": "other"}} for r in rows], "8-bit form"),
    ):
        output.write_text("".join(json.dumps(row) + "\n" for row in invalid))
        refused = subprocess.run(argv, capture_output=True, text=True)
        assert refused.returncode != 0
        assert message in refused.stderr
    output.write_text("".join(json.dumps(row) + "\n" for row in rows))
    baseline = tmp_path / "answers-24"
    shared = [json.loads(line) for line in baseline.read_text().splitlines()]
    for row in shared:
        row["run"]["stage_cuts"] = [24]
    baseline.write_text("".join(json.dumps(row) + "\n" for row in shared))
    refused = subprocess.run(argv, capture_output=True, text=True)
    assert "advisor_windows_pair off" in refused.stderr


def test_size_table_counts_scales_context_and_only_target_routed_values(tmp_path: Path) -> None:
    """Mixed target/draft groups retain metadata, scale bytes and the uncompressed dense tensor."""
    manifest = tmp_path / "manifest"
    config = tmp_path / "config"
    manifest.write_text(
        json.dumps(
            {
                "patterns": [
                    {
                        "pattern": "m.mlp.experts.E.up_proj.weight",
                        "layers": [0, 1, 2],
                        "bytes": 384,
                        "dtype": "U8",
                    },
                    {
                        "pattern": "m.mlp.experts.E.up_proj.weight_scale",
                        "layers": [0, 1],
                        "bytes": 32,
                        "dtype": "F8_E4M3",
                    },
                    {
                        "pattern": "m.mlp.up_proj.weight",
                        "layers": [0],
                        "bytes": 64,
                        "dtype": "U8",
                    },
                    {"pattern": "embed.weight", "layers": [-1], "bytes": 80, "dtype": "BF16"},
                    {"pattern": "visual.weight", "layers": [-1], "bytes": 120, "dtype": "BF16"},
                ]
            }
        )
    )
    config.write_text(
        json.dumps(
            {
                "text_config": {
                    "num_hidden_layers": 2,
                    "linear_num_heads": 1,
                    "linear_head_dim": 8,
                    "linear_conv_kernel_dim": 4,
                    "index_kpool": 4,
                    "kv_lora_rank": 16,
                    "index_head_dim": 8,
                    "layer_types": ["linear_attention", "deepseek_sparse_attention"],
                }
            }
        )
    )
    budget = (10 << 30) + 2_360_564
    report = subprocess.run(
        [sys.executable, str(KIT / "sizes.py"), str(manifest), str(config), str(budget)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    # 544 bytes of recurrent state and 2,359,440 bytes of DSA state.
    assert "4 | 432 | 2359984 | 148" in report
    assert "3 | 368 | 2359984 | 212" in report
    assert "2 | 304 | 2359984 | 276" in report
