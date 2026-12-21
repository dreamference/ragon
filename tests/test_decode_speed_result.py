"""`scripts/decode_speed.py --out` writes the result.json format of ragon-profile (schema 1)."""

import importlib.util
import json
import pathlib

import pytest

ROOT = pathlib.Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("decode_speed", ROOT / "scripts" / "decode_speed.py")
decode_speed = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(decode_speed)

# The top-level keys and the figure keys ragon-profile's run.rs writes (ragon-rs/profile/src/run.rs).
RESULT_KEYS = {
    "schema",
    "build",
    "flags",
    "shape",
    "workload_sha256",
    "window",
    "started_utc",
    "machine",
    "state",
    "identical",
    "figures",
    "verdict",
}
FIGURE_KEYS = {
    "ttft_s",
    "cache_state",
    "prompt_tokens",
    "reused_tokens",
    "prefill_ms_per_1k",
    "decode_tok_s",
    "inter_token_gap_ms",
    "tokens_per_pass",
    "acceptance_pct",
    "draft_ms_per_step",
    "verify_ms_per_step",
    "step_period_ms",
    "energy_j_per_token",
}


def kinds():
    return {
        k: {
            "decode_tps": 40.0,
            "ttft_s": 0.2,
            "completion_tokens": [9, 9, 9],
            "correct": True,
            "why": "",
            "identical_runs": True,
            "accept": {},
            "sample": "",
        }
        for k in decode_speed.PROMPTS
    }


def test_the_result_has_the_profile_crates_keys():
    prefill = {"prompt_tokens": 13000, "ttft_s": 2.0, "prefill_tps": 6500.0}
    result = decode_speed.result_json("m", "http://h:1", 3, kinds(), prefill, 0)
    assert set(result) == RESULT_KEYS and result["schema"] == 1
    assert result["shape"]["name"] == "one-stream" and result["shape"]["streams"] == 1
    assert result["shape"]["reps_counted"] == 3 and result["state"] == "clean"
    assert result["identical"] == f"{len(decode_speed.PROMPTS)}/{len(decode_speed.PROMPTS)}"
    for kind in decode_speed.PROMPTS:
        assert set(result["figures"][kind]) == FIGURE_KEYS
        assert result["figures"][kind]["decode_tok_s"] == 40.0
    assert result["figures"]["prefill"]["prefill_tok_s"] == 6500.0
    json.dumps(result)


def test_a_failed_check_is_in_the_state_and_the_verdict():
    result = decode_speed.result_json("m", "h", 3, kinds(), None, 2)
    assert "2 correctness" in result["state"] and result["verdict"].startswith("no verdict (2")
    assert "prefill" not in result["figures"]


def test_a_published_row_needs_three_repetitions_and_four_hundred_words():
    with pytest.raises(ValueError, match="needs 3"):
        decode_speed.result_json("m", "h", 2, kinds(), None, 0)
    short = kinds()
    short["prose"]["words"] = 399
    with pytest.raises(ValueError, match="needs 400"):
        decode_speed.result_json("m", "h", 3, short, None, 0)
    enough = kinds()
    enough["prose"]["words"] = 400
    assert decode_speed.result_json("m", "h", 3, enough, None, 0)["state"] == "clean"
    assert decode_speed.PROSE_MIN_WORDS == 400


def test_out_with_fewer_than_three_runs_is_refused(capsys):
    with pytest.raises(SystemExit):
        decode_speed.main(["--runs", "2", "--out", "x.json"])
    assert "at least 3" in capsys.readouterr().err


# --- the three bars from two matched recorded runs (tracker #313) ---


def arm(engine, ttft=10.0, steady=80.0, conc=90.0, **over):
    record = {
        "engine": engine,
        "machine_id": "box-1",
        "prompts_sha256": "p1",
        "model": "w1",
        "precision": "NVFP4",
        "quality": {"check": "paired-v1", "passed": True},
        "bars": {
            "ttft_long_s": {"32768": ttft},
            "steady_tok_s": {"all": steady},
            "concurrent_tok_s": {"4": conc},
        },
    }
    record.update(over)
    return record


def test_each_bar_is_compared_in_its_own_direction():
    out = decode_speed.compare_bars(arm("a", 50, 80, 90), arm("b", 100, 40, 30))
    bars = out["bars"]
    assert bars["ttft_long_s"]["rows"]["32768"]["ratio"] == 2.0  # lower time is better
    assert bars["steady_tok_s"]["rows"]["all"]["ratio"] == 2.0
    assert bars["concurrent_tok_s"]["rows"]["4"]["ratio"] == 3.0
    assert out["all_met"]
    worse = decode_speed.compare_bars(arm("a", 200, 80, 90), arm("b", 100, 40, 30))
    assert worse["bars"]["ttft_long_s"]["met"] is False and not worse["all_met"]
    slower = decode_speed.compare_bars(arm("a", 50, 20, 90), arm("b", 100, 40, 30))
    assert slower["bars"]["steady_tok_s"]["met"] is False


@pytest.mark.parametrize(
    ("over", "match"),
    [
        ({"machine_id": "box-2"}, "machine_id differs"),
        ({"prompts_sha256": "p2"}, "prompts_sha256 differs"),
        ({"model": "w2"}, "model differs"),
        ({"model": ""}, "model missing"),
        ({"quality": None}, "quality proof missing"),
        ({"quality": {"check": "paired-v1", "passed": False}}, "quality proof missing"),
        ({"quality": {"check": "other", "passed": True}}, "same check"),
        ({"precision": "Q4_K_M"}, "no recorded reason"),
    ],
)
def test_a_mismatched_or_unproven_pair_is_refused(over, match):
    with pytest.raises(ValueError, match=match):
        decode_speed.compare_bars(arm("a"), arm("b", **over))


def test_a_precision_difference_with_a_reason_is_allowed_and_recorded():
    other = arm("b", precision="Q4_K_M", precision_reason="engine cannot load NVFP4")
    out = decode_speed.compare_bars(arm("a"), other)
    assert out["precision_reason"] == "engine cannot load NVFP4"


def test_different_weight_files_need_a_recorded_reason():
    other = arm("b", model="w2", precision_reason="engine cannot load w1")
    assert decode_speed.compare_bars(arm("a"), other)["all_met"] is not None


def test_a_bar_with_no_common_row_is_refused():
    other = arm("b")
    other["bars"]["ttft_long_s"] = {"8192": 5.0}
    with pytest.raises(ValueError, match="no row in common"):
        decode_speed.compare_bars(arm("a"), other)


def test_bars_fold_from_bench_rows():
    rows = []
    for rep, t in enumerate((10.0, 12.0, 11.0)):
        rows.append({"id": f"cold-1024-r{rep}", "ttft": t})
    rows.append({"id": "code-01", "usage": {"completion_tokens": 101}, "decode_s": 2.0})
    for i in range(2):
        rows.append(
            {
                "id": f"sess-{i}",
                "sessions": 2,
                "rep": 1,
                "t_send": 0.0,
                "t_total": 10.0,
                "usage": {"completion_tokens": 100},
            }
        )
    bars = decode_speed.bars_from_rows(rows)
    assert bars["ttft_long_s"] == {"1024": 11.0}
    assert bars["steady_tok_s"]["all"] == 50.0
    assert bars["concurrent_tok_s"] == {"2": 20.0}


def test_compare_cli_exit_codes(tmp_path, capsys):
    a, b = tmp_path / "a.json", tmp_path / "b.json"
    a.write_text(json.dumps(arm("a", 50, 80, 90)))
    b.write_text(json.dumps(arm("b", 100, 40, 30)))
    assert decode_speed.main(["--compare", str(a), str(b)]) == 0
    assert decode_speed.main(["--compare", str(b), str(a)]) == 1
    b.write_text(json.dumps(arm("b", machine_id="x")))
    assert decode_speed.main(["--compare", str(a), str(b)]) == 2
    assert "refused" in capsys.readouterr().err
