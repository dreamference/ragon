"""Exercise the checked-in Mac probes against raw measurements and engine fixtures."""

import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CANDIDATE = "test-candidate"
ENV = {"NODE_GATE_RUN_ID": "fixture-run", "NODE_GATE_CANDIDATE": CANDIDATE}


def _record(tmp_path: Path, row: str, **settings: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [
            "bash",
            str(ROOT / "scripts/node_gate_evidence.sh"),
            "record",
            str(tmp_path / "evidence"),
            row,
            "mac",
        ],
        env={**os.environ, **ENV, **settings},
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )


def _keys(tmp_path: Path, row: str) -> dict[str, str]:
    return dict(
        line.split("=", 1)
        for line in (tmp_path / "evidence" / f"{row}.out").read_text().splitlines()
    )


def _json(path: Path, value: object) -> str:
    path.write_text(json.dumps(value), encoding="utf-8")
    return str(path)


@pytest.mark.parametrize("broken", [False, True])
def test_g4_measures_decode_and_compares_complete_token_runs(tmp_path: Path, broken: bool) -> None:
    trace = {
        "candidate": CANDIDATE,
        "workload": "agentlong",
        "streams": 1,
        "byte_model_tokens_per_s": 100,
        "turns": [
            {
                "plain_ids": list(range(97)),
                "spec_ids": list(range(97)),
                "repeat_ids": list(range(97)),
                "steps": [
                    {"tokens": 6, "wall_ms": 62.5, "host_wait_ms": [0.125, 0.375]}
                    for _ in range(16)
                ],
            }
        ],
    }
    if broken:
        trace["turns"][0]["repeat_ids"][-1] = 100
    result = _record(tmp_path, "G4", NODE_GATE_MAC_DECODE_TRACE=_json(tmp_path / "trace", trace))
    assert result.returncode == 0, result.stderr
    assert _keys(tmp_path, "G4") == {
        "host_gap_ms": "0.5",
        "decode_byte_model_fraction": "0.96",
        "spec_equals_plain": "1",
        "repeat_identical": str(int(not broken)),
    }


@pytest.mark.parametrize("broken", [False, True])
def test_g5_uses_cold_prefill_and_matched_gb10_reference(tmp_path: Path, broken: bool) -> None:
    prompt = tmp_path / "prefill.ids"
    prompt.write_text("1," * 34999 + "1\n", encoding="utf-8")
    digest = hashlib.sha256(prompt.read_bytes()).hexdigest()
    reference = _json(
        tmp_path / "gb10",
        {
            "candidate": CANDIDATE,
            "prompt_sha256": "wrong prompt" if broken else digest,
            "prefill_prompt_tokens": 35000,
            "prefill_seconds": 14,
        },
    )
    runner = tmp_path / "ragon-metal-run"
    runner.write_text(
        "#!/bin/bash\n"
        '[[ "$*" == *"--max-tokens 1"* ]] || exit 3\n'
        "echo 'prompt 0: 35000 prompt tokens, prefill 70.000 s (500.0 tok/s), "
        "decode 1 tokens 0.00 tok/s, min top1-top2 gap 1.0'\n",
        encoding="utf-8",
    )
    runner.chmod(0o755)
    result = _record(
        tmp_path,
        "G5",
        NODE_GATE_METAL_RUN=str(runner),
        NODE_GATE_METAL_MODEL=str(tmp_path),
        NODE_GATE_MAC_PREFILL_IDS=str(prompt),
        NODE_GATE_MAC_GB10_PREFILL=reference,
    )
    if broken:
        assert result.returncode != 0
        assert "prompt" in result.stderr
    else:
        assert result.returncode == 0, result.stderr
        assert _keys(tmp_path, "G5") == {
            "prefill_prompt_tokens": "35000",
            "prefill_tokens_per_s": "500",
            "gb10_prefill_tokens_per_s": "2500",
        }


@pytest.mark.parametrize(
    "scenario",
    ["matching", "top1-flip", "healthy-noise", "over-budget-25k", "over-budget-64k", "python39"],
)
def test_g6_compares_candidate_against_pinned_gb10_observations(
    tmp_path: Path, scenario: str
) -> None:
    broken = scenario == "top1-flip"
    over_budget_context = {"over-budget-25k": 25000, "over-budget-64k": 64000}.get(scenario)

    def long_context_shift(context: int, position: int) -> float:
        if context == over_budget_context:
            return 1.0
        if scenario == "healthy-noise" and position >= context + 2:
            return 0.01
        return 0.0

    def write_side(name: str) -> Path:
        path = tmp_path / name
        meta = {
            "candidate": CANDIDATE,
            "held_out_sha256": "a" * 64,
            "held_out_nll": [8, 12],
            "held_out_tokens": [10, 10],
        }
        meta["agentlong"] = [[50, 10], [60, 10]] if name == "gb10" else [[55, 10], [55, 10]]
        with path.open("w", encoding="utf-8") as output:
            print(json.dumps(meta), file=output)
            for i in range(2490):
                # The real checker aligns each teacher-forced prompt and position before scoring.
                logits = (
                    [2, 3, 1, 0, -1, -2]
                    if name == "metal" and broken and i == 0
                    else [3, 2, 1, 0, -1, -2]
                )
                print(json.dumps([0, i % 54, i // 54, logits]), file=output)
            for context in (25000, 64000):
                for position in range(context, context + 4):
                    shift = long_context_shift(context, position) if name == "metal" else 0.0
                    logits = [3 + shift, 2, 1, 0, -1, -2]
                    print(json.dumps([context, 0, position, logits]), file=output)
        return path

    settings: dict[str, str] = {}
    if scenario == "python39":
        python39 = tmp_path / "python39"
        python39.write_text(
            f"#!{sys.executable}\n"
            "import builtins, hashlib, runpy, sys\n"
            "if hasattr(hashlib, 'file_digest'):\n"
            "    del hashlib.file_digest\n"
            "original_zip = builtins.zip\n"
            "builtins.zip = lambda *iterables: original_zip(*iterables)\n"
            "sys.argv.pop(0)\n"
            "runpy.run_path(sys.argv[0], run_name='__main__')\n",
            encoding="utf-8",
        )
        python39.chmod(0o755)
        settings["NODE_GATE_PYTHON"] = str(python39)

    reference = write_side("gb10")
    capture = write_side("metal")
    result = _record(
        tmp_path,
        "G6",
        NODE_GATE_MAC_L3_CAPTURE=str(capture),
        NODE_GATE_MAC_L3_REFERENCE=str(reference),
        NODE_GATE_MAC_L3_REFERENCE_SHA256=hashlib.sha256(reference.read_bytes()).hexdigest(),
        **settings,
    )
    assert result.returncode == 0, result.stderr
    keys = _keys(tmp_path, "G6")
    assert set(keys) == {
        "candidate",
        "top1_flips",
        "max_flip_gap_nats",
        "top5_agreement",
        "mean_kl_nats",
        "kl_grows_with_position",
        "ppl_ratio",
        "acceptance_within_spread",
    }
    assert keys["candidate"] == CANDIDATE
    assert keys["top1_flips"] == str(int(broken))
    assert keys["max_flip_gap_nats"] == str(int(broken))
    assert keys["top5_agreement"] == "1"
    assert "e" not in keys["mean_kl_nats"]
    assert (float(keys["mean_kl_nats"]) > 0) == broken
    assert keys["kl_grows_with_position"] == str(int(over_budget_context is not None))
    assert keys["ppl_ratio"] == "1"
    assert keys["acceptance_within_spread"] == "1"


@pytest.mark.parametrize("failure", ["", "vision-skip", "structured-fail", "batch-fail"])
def test_g8_requires_vision_structured_and_batch_of_two(tmp_path: Path, failure: str) -> None:
    server_tests = tmp_path / "tests/server"
    server_tests.mkdir(parents=True)
    (server_tests / "test_vision.py").write_text(
        "import os\nimport pytest\n"
        "def test_fixture_vision():\n"
        "    if os.environ.get('FIXTURE_FAILURE') == 'vision-skip':\n"
        "        pytest.skip('no vision')\n"
        "    assert os.environ['RAGON_SERVE_URL'].endswith(':9999')\n",
        encoding="utf-8",
    )
    (server_tests / "test_structured.py").write_text(
        "import os\n"
        "def test_fixture_structured():\n"
        "    assert os.environ.get('FIXTURE_FAILURE') != 'structured-fail'\n",
        encoding="utf-8",
    )
    runner = tmp_path / "ragon-run"
    runner.write_text(
        "#!/bin/bash\n"
        '[[ "$*" == *"--batch-check --sessions 2"* ]] || exit 3\n'
        '[[ "$FIXTURE_FAILURE" != batch-fail ]] || exit 4\n'
        "echo 'batch check passed'\n",
        encoding="utf-8",
    )
    runner.chmod(0o755)
    prompts = tmp_path / "prompts"
    prompts.write_text('"one"\n"two"\n', encoding="utf-8")
    result = _record(
        tmp_path,
        "G8",
        FIXTURE_FAILURE=failure,
        NODE_GATE_MAC_ENGINE_TESTS=str(server_tests),
        NODE_GATE_ENGINE_URL="http://127.0.0.1:9999",
        NODE_GATE_PYTHON=sys.executable,
        NODE_GATE_METAL_BATCH_RUN=str(runner),
        NODE_GATE_METAL_MODEL=str(tmp_path),
        NODE_GATE_METAL_DRAFT=str(tmp_path),
        NODE_GATE_MAC_BATCH_PROMPTS=str(prompts),
    )
    if failure:
        assert result.returncode != 0
        assert _keys(tmp_path, "G8") == {}
    else:
        assert result.returncode == 0, result.stderr
        assert _keys(tmp_path, "G8") == {"server_tests_pass": "1"}


def test_mac_prepare_selects_platform_probes_and_preserves_canonical_rows(tmp_path: Path) -> None:
    scripts = tmp_path / "scripts"
    probes = scripts / "node_gate_probes"
    probes.mkdir(parents=True)
    evidence_script = scripts / "node_gate_evidence.sh"
    evidence_script.write_bytes((ROOT / "scripts/node_gate_evidence.sh").read_bytes())
    for name in ("G4", "G4-mac", "G5", "G12", "G16"):
        script = probes / f"{name}.sh"
        script.write_text(f"#!/bin/bash\nprintf 'observed={name}\\n'\n", encoding="utf-8")
        script.chmod(0o755)
    failed_probe = probes / "G8-mac.sh"
    failed_probe.write_text(
        "#!/bin/bash\nprintf 'server_tests_pass=1\n'\nexit 1\n", encoding="utf-8"
    )
    failed_probe.chmod(0o755)
    result = subprocess.run(
        [
            "bash",
            "-c",
            'source "$1"; work="$2"; node_gate_prepare mac; node_gate_prov_ok "$work/evidence/G4.env"',
            "fixture",
            str(evidence_script),
            str(tmp_path),
        ],
        env={**os.environ, **ENV},
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert _keys(tmp_path, "G4") == {"observed": "G4-mac"}
    assert _keys(tmp_path, "G12") == {"observed": "G12"}
    assert _keys(tmp_path, "G16") == {"observed": "G16"}
    assert not (tmp_path / "evidence/G4-mac.env").exists()
    assert not (tmp_path / "evidence/G5.env").exists()
    assert _keys(tmp_path, "G8") == {"server_tests_pass": "1"}
    assert not (tmp_path / "evidence/G8.env").exists()
