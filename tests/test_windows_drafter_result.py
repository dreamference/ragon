"""Replay a synthetic night through the offline Windows qualification command."""

import json
import subprocess
import sys
from copy import deepcopy
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "windows_drafter_result.py"


@pytest.fixture
def night():
    common = {
        "night": "sample-night",
        "machine_id": "speed-box",
        "engine": "test-build",
        "tier_gb": 64,
        "repetitions": 3,
        "model": "target",
        "weights": "target-file",
        "precision": "fp4",
        "prompts_sha256": "fixture-prompts",
    }
    existing = dict(
        common,
        drafter="original",
        prefix_cache_bytes=4_000_000_000,
        quality={"check": "shared-check", "passed": True},
        acceptance={
            "code": {"accepted": 1, "proposed": 5},
            "prose": {"accepted": 0, "proposed": 2},
        },
        bars={
            "ttft_long_s": {"32768": 4},
            "steady_tok_s": {"all": 8},
            "concurrent_tok_s": {"4": 20},
        },
    )
    converted = deepcopy(existing)
    converted.update(
        drafter="converted", drafter_bytes=2_000_000_000, prefix_cache_bytes=4_000_000_000
    )
    converted["bars"]["steady_tok_s"]["all"] = 10
    converted["acceptance"]["code"]["accepted"] = 3
    yardstick = deepcopy(existing)
    yardstick["engine"] = "reference-build"
    gate = dict(
        common,
        check="fixture-paired-night",
        existing_drafter="original",
        converted_drafter="converted",
        both=30,
        neither=8,
        baseline_only=1,
        candidate_only=1,
        passed=True,
    )
    return [existing, converted, yardstick, gate]


def replay(tmp_path, night):
    paths = []
    for i, record in enumerate(night):
        path = tmp_path / f"arm-{i}.json"
        if record is not None:
            path.write_text(json.dumps(record), encoding="utf-8")
        paths.append(path)
    return subprocess.run(
        [sys.executable, SCRIPT, *paths], capture_output=True, text=True, check=False
    )


@pytest.mark.parametrize(("tier", "budget"), [(64, 6_000_000_000), (128, 16_000_000_000)])
def test_measured_result_and_exact_memory_boundary(tmp_path, night, tier, budget):
    for record in night:
        record["tier_gb"] = tier
    night[1]["prefix_cache_bytes"] = budget - night[1]["drafter_bytes"]
    night[0]["prefix_cache_bytes"] = night[1]["prefix_cache_bytes"]
    proc = replay(tmp_path, night)
    assert proc.returncode == 0, proc.stderr
    result = json.loads(proc.stdout)
    assert result["paired_quality"] == {
        "both": 30,
        "neither": 8,
        "baseline_only": 1,
        "candidate_only": 1,
        "passed": True,
        "check": "fixture-paired-night",
    }
    assert result["acceptance"]["converted"]["code"] == {"accepted": 3, "proposed": 5, "rate": 0.6}
    assert result["acceptance"]["existing"]["prose"]["rate"] == 0
    assert result["against_existing"]["bars"]["steady_tok_s"]["rows"]["all"]["ratio"] == 1.25
    assert result["steady_gain_percent"] == 25
    assert result["memory"]["total_bytes"] == result["memory"]["budget_bytes"] == budget
    assert result["headline_eligible"] is True

    night[1]["drafter_bytes"] += 1
    proc = replay(tmp_path, night)
    assert proc.returncode == 1
    result = json.loads(proc.stdout)
    assert result["memory"]["within_budget"] is False
    assert result["qualified"] is result["headline_eligible"] is False


def test_failed_quality_records_losses_even_without_timings(tmp_path, night):
    night[3].update(passed=False, both=0, baseline_only=31)
    del night[1]["bars"]
    night[2] = None
    proc = replay(tmp_path, night)
    assert proc.returncode == 1
    result = json.loads(proc.stdout)
    assert result["paired_quality"]["baseline_only"] == 31
    assert result["paired_quality"]["passed"] is result["headline_eligible"] is False
    assert "against_yardstick" not in result


def test_headline_needs_each_yardstick_row_and_gain_needs_the_existing_drafter(tmp_path, night):
    night[2]["bars"]["ttft_long_s"]["32768"] = 3
    proc = replay(tmp_path, night)
    assert proc.returncode == 0, proc.stderr
    result = json.loads(proc.stdout)
    assert result["qualified"] is True
    assert result["headline_eligible"] is False
    assert result["against_yardstick"]["bars"]["ttft_long_s"]["rows"]["32768"]["ratio"] == 0.75
    night[0]["bars"]["steady_tok_s"]["all"] = 10
    proc = replay(tmp_path, night)
    assert proc.returncode == 1
    assert json.loads(proc.stdout)["steady_gain_percent"] == 0


@pytest.mark.parametrize(
    ("arm", "key", "value", "reason"),
    [
        (3, "existing_drafter", "converted", "drafter pair"),
        (1, "drafter", "original", "drafter pair"),
        (3, "passed", "yes", "quality verdict"),
        (0, "engine", "unmatched-build", "engine"),
        (1, "weights", "different-target", "weights"),
        (2, "engine", "test-build", "another engine"),
        (2, "night", "stale-night", "night"),
        (2, "tier_gb", 128, "tier"),
        (1, "tier_gb", 256, "tier"),
        (2, "prompts_sha256", "different", "prompts_sha256"),
        (2, "quality", {"passed": False}, "quality"),
        (3, "model", "other-target", "model"),
        (0, "prefix_cache_bytes", 0, "prefix_cache_bytes"),
        (1, "repetitions", 2, "repetitions"),
        (2, "repetitions", 4, "repetitions"),
        (1, "prefix_cache_bytes", True, "prefix_cache_bytes"),
        (1, "acceptance", {"code": {"accepted": 2, "proposed": 1}}, "exceeds"),
        (1, "acceptance", {"code": {"accepted": 1, "proposed": 1}}, "classes"),
        (0, "acceptance", {"code": {"accepted": 0, "proposed": 0}}, "proposed"),
    ],
)
def test_refuses_unmatched_or_incomplete_evidence(tmp_path, night, arm, key, value, reason):
    night[arm][key] = value
    proc = replay(tmp_path, night)
    assert proc.returncode == 2
    assert reason in proc.stderr
    assert not proc.stdout


def test_refuses_three_matched_arms_below_minimum_repetitions(tmp_path, night):
    for arm in night[:3]:
        arm["repetitions"] = 2
    proc = replay(tmp_path, night)
    assert proc.returncode == 2
    assert "repetitions must be an integer >= 3" in proc.stderr
    assert not proc.stdout
