"""`scripts/decode_speed.py --out` writes the result.json format of ragon-profile (schema 1)."""

import importlib.util
import json
import pathlib
import subprocess
import sys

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
        "model": "m1",
        "weights": "w1",
        "precision": "NVFP4",
        "date": "2026-12-21",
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
        ({"model": "other-model"}, "model differs"),
        ({"weights": "w2"}, "weights differ"),
        ({"model": ""}, "model missing"),
        ({"precision": None}, "precision missing"),
        ({"quality": None}, "quality proof missing"),
        ({"quality": {"check": "paired-v1", "passed": False}}, "quality proof missing"),
        ({"quality": {"check": "other", "passed": True}}, "same check"),
        ({"quality": {"passed": True}}, "check missing"),
        ({"bars": None}, "missing or empty"),
        ({"bars": {"ttft_long_s": {"32768": float("inf")}}}, r"missing or empty|positive finite"),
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
    other = arm("b", weights="w2", precision_reason="engine cannot load w1")
    assert decode_speed.compare_bars(arm("a"), other)["precision_reason"]


def test_a_different_model_is_refused_even_with_a_reason():
    other = arm("b", model="different-model", precision_reason="format unsupported")
    with pytest.raises(ValueError, match="model differs"):
        decode_speed.compare_bars(arm("a"), other)


def test_both_arms_without_a_check_name_are_refused():
    ours, other = arm("a", quality={"passed": True}), arm("b", quality={"passed": True})
    with pytest.raises(ValueError, match="check missing"):
        decode_speed.compare_bars(ours, other)


def test_rows_present_in_only_one_arm_are_unmeasured_not_dropped():
    other = arm("b")
    other["bars"]["ttft_long_s"] = {"8192": 5.0}
    with pytest.raises(ValueError, match="rows differ"):
        decode_speed.compare_bars(arm("a"), other)
    ours = arm("a")
    ours["bars"]["concurrent_tok_s"]["1"] = 50.0
    with pytest.raises(ValueError, match="rows differ"):
        decode_speed.compare_bars(ours, arm("b"))


def test_a_near_miss_is_not_met_and_not_finite_is_refused():
    out = decode_speed.compare_bars(arm("a", steady=99.999), arm("b", steady=100.0))
    row = out["bars"]["steady_tok_s"]["rows"]["all"]
    assert row["ratio"] == 1.0 and row["met"] is False and not out["all_met"]
    for bad in (float("inf"), float("nan"), 0, -1, True, "5"):
        with pytest.raises(ValueError, match=r"positive finite|not a number"):
            decode_speed.compare_bars(arm("a", steady=bad), arm("b"))


def test_the_result_carries_machine_and_prompt_identity():
    out = decode_speed.compare_bars(arm("a"), arm("b"))
    assert (out["machine_id"], out["prompts_sha256"], out["model"]) == ("box-1", "p1", "m1")


def test_steady_is_the_median_of_per_repeat_rates_on_decode_rows_only():
    def row(i, rep, tokens, secs, kind="decode"):
        return {
            "id": f"code-{i:02d}",
            "rep": rep,
            "rows": kind,
            "usage": {"completion_tokens": tokens},
            "decode_s": secs,
        }

    # per repeat: 100, 100 and 300/2.5 = 120 tok/s -> median 100; pooled would be 111.1.
    rows = [row(1, 0, 101, 1.0), row(1, 1, 101, 1.0), row(1, 2, 301, 2.0), row(2, 2, 1, 0.5)]
    rows += [row(3, 0, 9999, 1.0, "smoke")]
    steady = decode_speed.bars_from_rows(rows)["steady_tok_s"]["all"]
    assert steady == 100.0  # reps: 100, 100, 300/2.5 = 120
    pooled = (100 + 100 + 300 + 0) / (1.0 + 1.0 + 2.0 + 0.5)
    assert pooled != steady


def test_bars_fold_from_bench_rows():
    rows = []
    for rep, t in enumerate((10.0, 12.0, 11.0)):
        rows.append({"id": f"cold-1024-r{rep}", "ttft": t})
    rows.append(
        {
            "id": "code-01",
            "rep": 0,
            "rows": "decode",
            "usage": {"completion_tokens": 101},
            "decode_s": 2.0,
        }
    )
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


def test_a_record_without_bars_or_not_json_is_refused_with_exit_two(tmp_path, capsys):
    a, b = tmp_path / "a.json", tmp_path / "b.json"
    a.write_text(json.dumps(arm("a")))
    broken = arm("b")
    del broken["bars"]
    b.write_text(json.dumps(broken))
    assert decode_speed.main(["--compare", str(a), str(b)]) == 2
    b.write_text("[1]")
    assert decode_speed.main(["--compare", str(a), str(b)]) == 2
    b.write_text("{nope")
    assert decode_speed.main(["--compare", str(a), str(b)]) == 2
    assert "refused" in capsys.readouterr().err


@pytest.mark.parametrize("reason", [True, 1, ["x"], {"a": 1}, "", "   ", "\n"])
def test_a_reason_must_be_nonblank_text(reason, tmp_path, capsys):
    other = arm("b", weights="w2", precision="Q4_K_M", precision_reason=reason)
    with pytest.raises(ValueError, match="reason"):
        decode_speed.compare_bars(arm("a"), other)
    a, b = tmp_path / "a.json", tmp_path / "b.json"
    a.write_text(json.dumps(arm("a", 50, 80, 90)))
    b.write_text(json.dumps(other))
    assert decode_speed.main(["--compare", str(a), str(b)]) == 2


def _cli(tmp_path, capsys, ours_text, other_text):
    a, b = tmp_path / "a.json", tmp_path / "b.json"
    a.write_text(ours_text)
    b.write_text(other_text)
    code = decode_speed.main(["--compare", str(a), str(b)])
    return code, capsys.readouterr()


def test_a_stored_near_miss_is_decided_on_the_exact_digits(tmp_path, capsys):
    base = json.dumps(arm("a"))
    steady = json.dumps(arm("a")["bars"]["steady_tok_s"])
    near = base.replace(steady, '{"all": 99.999999999999999}')
    full = base.replace(steady, '{"all": 100}')
    code, out = _cli(tmp_path, capsys, near, full)
    assert code == 1 and '"met": false' in out.out
    assert _cli(tmp_path, capsys, full, near)[0] == 0


def test_numbers_beyond_float_range_keep_the_json_and_exit_contract(tmp_path, capsys):
    base = json.dumps(arm("a"))
    steady = json.dumps(arm("a")["bars"]["steady_tok_s"])
    for ours, other, code in (
        ("1e300", "1e-300", 0),
        ("1e-300", "1e300", 1),
        ("1" + "0" * 400, "1", 0),
    ):
        o = base.replace(steady, f'{{"all": {ours}}}')
        t = base.replace(steady, f'{{"all": {other}}}')
        got, out = _cli(tmp_path, capsys, o, t)
        assert got == code, (ours, other)
        json.loads(out.out)  # valid JSON, no Infinity
        assert "Infinity" not in out.out and "Traceback" not in out.err
    huge = base.replace(steady, '{"all": 1e99999999}')
    assert _cli(tmp_path, capsys, huge, base)[0] == 2
    assert _cli(tmp_path, capsys, base.replace(steady, '{"all": NaN}'), base)[0] == 2
    digits = base.replace(steady, f'{{"all": {("9" * 5000)}}}')
    assert _cli(tmp_path, capsys, digits, base)[0] == 2


def test_a_decimal_overflow_in_a_stored_number_is_a_refusal_not_a_traceback(tmp_path, capsys):
    base = json.dumps(arm("a"))
    steady = json.dumps(arm("a")["bars"]["steady_tok_s"])
    for literal in ("1e9999999999999999999999999", "1e-9999999999999999999999999"):
        bad = base.replace(steady, f'{{"all": {literal}}}')
        code, out = _cli(tmp_path, capsys, bad, base)
        assert code == 2 and "Traceback" not in out.err and out.out == ""
        assert _cli(tmp_path, capsys, base, bad)[0] == 2


def test_the_scalar_digest_output_is_gone_raw_arms_are_the_nightly_input(capsys):
    with pytest.raises(SystemExit):
        decode_speed.main(["--digest", "x.json"])
    assert "--digest" not in decode_speed.__doc__


CONSUMER = ROOT / "scripts" / "qa" / "windows_speed_digest.py"


def request_rows(first_word, writing, sessions, long_row=True, four=True):
    """Recorded-style bench request rows (as bench.py writes them) with the given three bars."""
    rows = []
    for rep in range(3):
        rows.append({"id": f"cold-1024-r{rep}", "ttft": first_word / 10})
        if long_row:
            rows.append({"id": f"cold-32768-r{rep}", "ttft": first_word})
        rows.append(
            {
                "id": "code-01",
                "rep": rep,
                "rows": "decode",
                "usage": {"completion_tokens": 101},
                "decode_s": 100 / writing,
            }
        )
        for count in (2, 4) if four else (2,):
            for i in range(count):
                rows.append(
                    {
                        "id": f"sess-{count}-{i}",
                        "sessions": count,
                        "rep": rep,
                        "t_send": 0.0,
                        "t_total": 100 * count / sessions,
                        "usage": {"completion_tokens": 100},
                    }
                )
    return rows


def raw_arm(tmp_path, name, **figures):
    """An arm file whose bars come out of the producer (`bars_from_rows`), not a hand-built dict."""
    record = arm(name)
    record["bars"] = decode_speed.bars_from_rows(request_rows(**figures))
    path = tmp_path / f"{name}.json"
    path.write_text(json.dumps(record))
    return str(path)


def _verdicts(stdout):
    """{bar label: 'ok' | 'FLAG' | 'UNMEASURED'} from the digest line."""
    found = {}
    for part in stdout.split(": ", 1)[1].strip().split("; "):
        label = part.split(" [")[0].split(" UNMEASURED")[0]
        found[label] = next(w for w in ("UNMEASURED", "FLAG", "ok") if w in part)
    return found


def test_the_producers_bars_come_out_of_request_rows():
    bars = decode_speed.bars_from_rows(request_rows(10.0, 50.0, 80.0))
    assert bars["ttft_long_s"] == {"1024": 1.0, "32768": 10.0}
    assert bars["steady_tok_s"] == {"all": 50.0}
    assert bars["concurrent_tok_s"] == {"2": 80.0, "4": 80.0}


@pytest.mark.parametrize(
    ("omission", "bar", "required"),
    [({"long_row": False}, "ttft_long_s", "32768"), ({"four": False}, "concurrent_tok_s", "4")],
)
def test_compare_cli_refuses_required_row_missing_on_both_arms(tmp_path, omission, bar, required):
    figures = {"first_word": 10.0, "writing": 80.0, "sessions": 90.0, **omission}
    ours = raw_arm(tmp_path, "ours", **figures)
    other = raw_arm(tmp_path, "other", **figures)
    result = subprocess.run(
        [sys.executable, str(ROOT / "scripts" / "decode_speed.py"), "--compare", ours, other],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 2
    assert result.stdout == ""
    assert f"{bar}: required row {required} missing" in result.stderr


def test_an_alternate_steady_row_cannot_replace_the_pooled_rate(tmp_path, capsys):
    ours, other = arm("ours"), arm("other")
    for record in (ours, other):
        record["bars"]["steady_tok_s"] = {"one-repeat": 80.0}
    code, output = _cli(tmp_path, capsys, json.dumps(ours), json.dumps(other))
    assert code == 2
    assert "steady_tok_s: required row all missing" in output.err


@pytest.mark.skipif(not CONSUMER.exists(), reason="the #314 digest script is not on this branch")
def test_producer_arms_run_through_compare_and_the_real_nightly_digest_cli(tmp_path, capsys):
    """Producer output -> `--compare` and the #314 CLI on the same files, bar by bar."""

    def digest(*files):
        out = subprocess.run(
            [sys.executable, str(CONSUMER), *files, "--check"],
            capture_output=True,
            text=True,
            check=False,
        )
        return out.returncode, _verdicts(out.stdout)

    base = raw_arm(tmp_path, "base", first_word=10.0, writing=80.0, sessions=90.0)
    same = raw_arm(tmp_path, "same", first_word=10.0, writing=80.0, sessions=90.0)
    worse = raw_arm(tmp_path, "worse", first_word=14.0, writing=60.0, sessions=50.0)
    assert digest(base, same) == (0, {"first word": "ok", "writing": "ok", "sessions": "ok"})
    code, got = digest(base, worse)
    assert code == 1 and got == {"first word": "FLAG", "writing": "FLAG", "sessions": "FLAG"}
    assert digest(worse, base)[0] == 0 and set(digest(worse, base)[1].values()) == {"ok"}
    # one bar at a time: only the named bar is flagged
    for field, bar in (
        ("first_word", "first word"),
        ("writing", "writing"),
        ("sessions", "sessions"),
    ):
        figures = {"first_word": 10.0, "writing": 80.0, "sessions": 90.0}
        figures[field] *= 2.0 if field == "first_word" else 0.5
        one = raw_arm(tmp_path, f"one-{field}", **figures)
        code, got = digest(base, one)
        assert code == 1 and got[bar] == "FLAG"
        assert {k for k, v in got.items() if v == "FLAG"} == {bar}
    # the selected long-prompt row or four-session row missing on one night: only that bar
    no_long = raw_arm(
        tmp_path, "nolong", first_word=10.0, writing=80.0, sessions=90.0, long_row=False
    )
    no_four = raw_arm(tmp_path, "nofour", first_word=10.0, writing=80.0, sessions=90.0, four=False)
    assert digest(base, no_long)[1] == {
        "first word": "UNMEASURED",
        "writing": "ok",
        "sessions": "ok",
    }
    assert digest(base, no_four)[1] == {
        "first word": "ok",
        "writing": "ok",
        "sessions": "UNMEASURED",
    }
    # the same files through --compare: a different row set is refused (exit 2), a loss is exit 1
    assert decode_speed.main(["--compare", base, no_long]) == 2
    assert decode_speed.main(["--compare", base, same]) == 0
    assert decode_speed.main(["--compare", worse, base]) == 1
    capsys.readouterr()
