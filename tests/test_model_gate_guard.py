"""Unit tests for `dreamference.vllm_server.model_gate_guard`."""

import json

from dreamference.vllm_server import model_gate_guard as guard_mod
from dreamference.vllm_server.model_gate_guard import (
    BUDGET_KEY,
    MIN_BUDGET,
    SAMPLING_ARMS,
    SAMPLING_KEY,
    SURFACE_KEY,
    ModelGateGuard,
)


class _BrokenStr:
    def __str__(self):
        return 123


def _dump(payload: dict[str, object]) -> bytes:
    return json.dumps(payload).encode("utf-8")


def test_module_constants_match_loop_guard_v1_contract():
    assert (guard_mod.VERSION, MIN_BUDGET) == (1, 64)
    assert (guard_mod.GUARDED_METHOD, guard_mod.GUARDED_PATH) == ("POST", "/v1/responses")
    assert (SURFACE_KEY, BUDGET_KEY, SAMPLING_KEY) == (
        "ragon_surface",
        "ragon_max_output_tokens",
        "ragon_sampling",
    )
    assert SAMPLING_ARMS == {
        "nonthinking": {
            "temperature": 0.7,
            "top_p": 0.8,
            "top_k": 20,
            "min_p": 0.0,
            "presence_penalty": 1.5,
            "repetition_penalty": 1.0,
        },
    }


def test_applies_matches_only_post_responses_with_or_without_query():
    assert ModelGateGuard.applies("POST", "/v1/responses") is True
    assert ModelGateGuard.applies("POST", "/v1/responses?") is True
    assert ModelGateGuard.applies("POST", "/v1/responses?node=node-a&host=example.invalid") is True
    for method, path in (
        ("GET", "/v1/responses"),
        ("post", "/v1/responses"),
        ("POST", "/v1/responses/sub"),
        ("POST", "/v1/chat/completions"),
    ):
        assert ModelGateGuard.applies(method, path) is False


def test_budget_parses_valid_caps_and_rejects_missing_malformed_or_small_values():
    assert (ModelGateGuard.budget("64"), ModelGateGuard.budget("  4096 \n")) == (64, 4096)
    assert ModelGateGuard.budget(128) == 128
    for bad in (None, "", "   ", "abc", "64.5", "63", 63, "0", "-10", _BrokenStr()):
        assert ModelGateGuard.budget(bad) is None


def test_rewrite_passes_non_dict_or_unconfigured_bodies_through_byte_for_byte():
    untouched = (
        b"\xff\xfe",
        b"{not json",
        b"[]",
        b'"node-a"',
        b'{"model": "qwen", "host": "node-a.example.invalid"}',
        b'{"client_metadata": null}',
        b'{"client_metadata": ["bad"]}',
        b'{"  keep_spacing  " : true , "client_metadata": {"other": "1"}}',
        b'{"client_metadata": {"ragon_max_output_tokens": "32", "ragon_sampling": "unknown"}}',
    )
    for raw in untouched:
        out, log = ModelGateGuard.rewrite(raw)
        assert out == raw and out is raw and log is None


def test_rewrite_applies_budget_when_missing_or_null_but_preserves_client_cap():
    meta = {BUDGET_KEY: "2048", SURFACE_KEY: "exec", "node": "node-a"}
    out, log = ModelGateGuard.rewrite(_dump({"max_output_tokens": None, "client_metadata": meta}))
    assert json.loads(out)["max_output_tokens"] == 2048
    assert log == "loop guard (exec): max_output_tokens=2048"

    explicit = _dump({"max_output_tokens": 512, "client_metadata": {BUDGET_KEY: "2048"}})
    assert ModelGateGuard.rewrite(explicit) == (explicit, None)


def test_rewrite_applies_sampling_arm_only_for_missing_or_null_fields():
    meta = {SAMPLING_KEY: "  NonThinking ", SURFACE_KEY: "tui"}
    raw = _dump(
        {"temperature": 0.2, "presence_penalty": 0.0, "top_p": None, "client_metadata": meta}
    )
    out, log = ModelGateGuard.rewrite(raw)
    parsed = json.loads(out)
    assert (parsed["temperature"], parsed["presence_penalty"]) == (0.2, 0.0)
    assert (parsed["top_p"], parsed["top_k"], parsed["min_p"], parsed["repetition_penalty"]) == (
        0.8,
        20,
        0.0,
        1.0,
    )
    assert (
        log == "loop guard (tui): sampling=  NonThinking  (top_p, top_k, min_p, repetition_penalty)"
    )

    all_set = _dump(
        {**SAMPLING_ARMS["nonthinking"], "client_metadata": {SAMPLING_KEY: "nonthinking"}}
    )
    assert ModelGateGuard.rewrite(all_set) == (all_set, None)


def test_rewrite_combines_budget_and_sampling_and_defaults_missing_surface():
    meta = {BUDGET_KEY: "1024", SAMPLING_KEY: "nonthinking", SURFACE_KEY: ""}
    out, log = ModelGateGuard.rewrite(
        _dump({"host": "node-a.example.invalid", "client_metadata": meta})
    )
    parsed = json.loads(out)
    assert parsed["max_output_tokens"] == 1024
    assert all(parsed[key] == val for key, val in SAMPLING_ARMS["nonthinking"].items())
    assert log == (
        "loop guard (?): max_output_tokens=1024; "
        "sampling=nonthinking (temperature, top_p, top_k, min_p, presence_penalty, repetition_penalty)"
    )
