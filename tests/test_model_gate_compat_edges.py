"""Edge cases of the gate's compat helpers that the main compat tests leave out."""

import base64
import json

import pytest

from dreamference.vllm_server.model_gate_compat import ModelGateCompat as Compat


def _jwt(claims: object) -> str:
    body = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    return f"Bearer h.{body}.s"


def test_is_codex_query_matches_only_a_client_version_part() -> None:
    assert Compat.is_codex_query("/v1/models?client_version=1.2")
    assert Compat.is_codex_query("/v1/models?x=1&client_version=1.2")
    assert not Compat.is_codex_query("/v1/models")
    assert not Compat.is_codex_query("/v1/models?x=client_version=1")
    assert not Compat.is_codex_query("/v1/models?my_client_version=1")


def test_served_ids_skips_malformed_entries() -> None:
    assert Compat.served_ids("nope") == []
    assert Compat.served_ids({"data": None}) == []
    record = {"data": [{"id": "a"}, {"id": ""}, {"object": "model"}, "x", {"id": 5}]}
    assert Compat.served_ids(record) == ["a", "5"]


def test_alias_target_needs_a_string_alias_and_a_served_id() -> None:
    assert Compat.alias_target("ragon", []) is None
    assert Compat.alias_target(None, ["m"]) is None
    assert Compat.alias_target("ragon", ["ragon", "m"]) is None
    assert Compat.alias_target("gpt-6-astra", ["m", "n"]) == "m"
    assert not Compat.unknown(5, ["m"])


def test_models_without_data_returns_record_and_skips_taken_aliases() -> None:
    empty = {"object": "list", "data": []}
    assert Compat.models(empty, "/v1/models") == empty
    slugs = [m["slug"] for m in Compat.models(empty, "/v1/models?client_version=1")["models"]]
    assert slugs == ["ragon", "ragon-default", "gpt-6-astra"]
    record = {"data": [{"id": "ragon", "created": 3}, {"id": "m"}]}
    ids = [e["id"] for e in Compat.models(record, "/v1/models")["data"]]
    assert ids.count("ragon") == 1 and "ragon-default" in ids and "gpt-6-astra" in ids
    ranks = {
        m["slug"]: m["priority"] for m in Compat.models(record, "/x?client_version=1")["models"]
    }
    assert ranks["ragon"] == 1 and ranks["m"] == 2


def test_model_info_context_window_only_for_positive_ints() -> None:
    good = Compat.model_info("m", {"max_model_len": 4096}, 1)
    assert good["context_window"] == 4096 and good["max_context_window"] == 4096
    for bad in (0, -1, "4096", None, 1.5):
        info = Compat.model_info("m", {"max_model_len": bad}, 1)
        assert "context_window" not in info and "max_context_window" not in info


@pytest.mark.xfail(strict=True, reason="bool is an int: JSON true sets both windows to True")
def test_model_info_ignores_a_json_boolean_window() -> None:
    info = Compat.model_info("m", {"max_model_len": True}, 1)
    assert "context_window" not in info and "max_context_window" not in info


def test_is_backend_requires_a_path_segment_boundary() -> None:
    assert Compat.is_backend("/backend-api")
    assert Compat.is_backend("/backend-api/wham/usage?x=1")
    assert not Compat.is_backend("/backend-apis/x")
    assert not Compat.is_backend("/v1/backend-api")


def test_user_from_reads_claims_in_key_order_and_survives_garbage() -> None:
    local = {"id": "local", "username": "local", "role": "member"}
    token = _jwt({"user_id": "u1", "name": "n", "username": "uu", "role": "admin"})
    assert Compat.user_from(token) == {"id": "u1", "username": "uu", "role": "admin"}
    assert Compat.user_from(_jwt({"sub": "s", "user_id": "u"}))["id"] == "s"
    assert Compat.user_from(_jwt(["not", "a", "dict"])) == local
    assert Compat.user_from("Bearer a.!!!.c") == local
    assert Compat.user_from("Bearer a.b") == local
    assert Compat.user_from("Basic abc") == local
    assert Compat.user_from(None) == local
    assert Compat.user_from("  bearer " + _jwt({"sub": "z"})[7:])["id"] == "z"


def test_origins_ignores_wildcards_and_bad_shapes(tmp_path) -> None:
    path = tmp_path / "web-origins.json"
    path.write_text(json.dumps(["https://a.local:3100", "*", 7, None]))
    assert Compat.origins(str(tmp_path)) == ["app://-", "https://a.local:3100"]
    path.write_text(json.dumps({"https://a": 1}))
    assert Compat.origins(str(tmp_path)) == ["app://-"]
    path.write_text("{not json")
    assert Compat.origins(str(tmp_path)) == ["app://-"]


def test_cors_preflight_adds_methods_only_when_asked() -> None:
    allowed = ["app://-"]
    plain = dict(Compat.cors_headers("app://-", allowed))
    assert plain == {"Access-Control-Allow-Origin": "app://-", "Vary": "Origin"}
    pre = dict(Compat.cors_headers("app://-", allowed, preflight=True))
    assert "DELETE" in pre["Access-Control-Allow-Methods"]
    assert pre["Access-Control-Max-Age"] == "600"
