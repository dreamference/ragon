"""The Admin API's contract fixtures and request recorder (conformance/admin-api)."""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.admin.catalogue import load_catalogue
from dreamference.admin.jobs import NO_CANCEL_ACTIONS

ROOT = Path(__file__).resolve().parents[1]
HERE = ROOT / "conformance" / "admin-api"


def _module(name: str):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


policy = _module("policy_vectors")
traces = _module("trace_check")


def _rows() -> dict:
    return {
        row["action"]: row
        for row in json.loads((HERE / "vectors" / "policy.json").read_text(encoding="utf-8"))[
            "actions"
        ]
    }


def test_policy_vectors_are_current_and_cover_the_catalogue():
    assert policy.main([]) == 0
    assert set(_rows()) == set(load_catalogue()["actions"])


def test_scopes_match_the_route_registry_once_it_is_in_the_tree():
    registry = ROOT / "ragon-rs" / "web" / "admin-rest.json"
    if not registry.is_file():
        pytest.skip("the route registry has not landed")
    published = {
        op["id"]: op.get("scope") for op in json.loads(registry.read_text(encoding="utf-8"))
    }
    assert {name: row["scope"] for name, row in _rows().items()} == {
        name: published[name] for name in _rows()
    }


def test_cancel_exclusions_match_the_job_store():
    assert set(policy.NO_CANCEL) == set(NO_CANCEL_ACTIONS)


def test_a_key_never_gets_a_grant_or_a_root_approval():
    actions = load_catalogue()["actions"]
    for name, row in _rows().items():
        if actions[name].get("noKey") or actions[name]["root"] != "none":
            assert {case["status"] for case in policy.cases(row)} == {404, 403}, name


def test_a_destructive_action_needs_the_admin_scope_and_the_right_target():
    row = _rows()["node.user.remove"]
    assert (row["scope"], row["confirm"]) == ("admin", True)
    decided = {
        (c["principal"], c["granted"], c["confirm"]): (c["status"], c["dispatched"])
        for c in policy.cases(row)
    }
    assert decided[("read", True, "right")] == (403, 0)
    assert decided[("operate", True, "right")] == (403, 0)
    assert decided[("admin", False, "right")] == (403, 0)
    assert decided[("admin", True, "absent")] == (428, 0)
    assert decided[("admin", True, "wrong")] == (400, 0)
    assert decided[("admin", True, "right")] == ("accepted", 1)
    assert [c["dispatched"] for c in policy.cases(row)].count(1) == 1


def test_a_read_is_open_to_every_scope_with_the_grant_only():
    accepted = [c for c in policy.cases(_rows()["status"]) if c["dispatched"]]
    assert [(c["principal"], c["granted"]) for c in accepted] == [(s, True) for s in policy.SCOPES]


DESCRIPTION = {
    "paths": {
        "/nodes": {"get": {"parameters": [{"$ref": "#/components/parameters/Size"}]}},
        "/nodes/{nodeId}/server": {"get": {}},
        "/nodes/{nodeId}/server:stop": {
            "post": {"parameters": [{"name": "Idempotency-Key", "in": "header", "required": True}]}
        },
        "/nodes/{nodeId}/operations/{id}": {"get": {}},
    },
    "components": {"parameters": {"Size": {"name": "pageSize", "in": "query"}}},
}


def _request(method: str, path: str, **more) -> dict:
    return {"screen": "14", "kind": "fetch", "method": method, "path": path, **more}


def _violations(*requests: dict) -> list[str]:
    return traces.violations(list(requests), DESCRIPTION, {"/assets/app.js"}, {"/admin"})


def test_documented_operations_assets_and_pages_pass():
    assert (
        _violations(
            _request("GET", "/api/admin/v1/nodes", query=["pageSize"]),
            _request("GET", "/api/admin/v1/nodes/n1/server"),
            _request("POST", "/api/admin/v1/nodes/n1/server:stop", idempotencyKey=True),
            _request("GET", "/assets/app.js", kind="asset"),
            _request("GET", "/admin", kind="document"),
        )
        == []
    )


@pytest.mark.parametrize(
    "request_",
    [
        _request("POST", "/api/admin/run"),
        _request("GET", "/api/admin/jobs"),
        _request("GET", "/ragon/v1/users"),
        _request("POST", "/api/admin/v1/nodes/n1/server:stop"),
        _request("DELETE", "/api/admin/v1/nodes/n1/server"),
        _request("GET", "/api/admin/v1/nodes/n1/server/anything"),
        _request("GET", "/api/admin/v1/nodes/n1%2F..%2Fx/server"),
        _request("GET", "/api/admin/v1/nodes/%2e%2e/server"),
        _request("GET", "/api/admin/v1/nodes/.%2E/server"),
        _request("GET", "/api/admin/v1/nodes/%252e%252e/server"),
        _request("GET", "/api/admin/v1/nodes/n1%5Cx/server"),
        _request("GET", "/api/admin/v1/nodes/n1\\x/server"),
        _request("GET", "/api/admin/v1/nodes", query=["token"]),
        _request("GET", "/api/admin/v1/nodes", crossOrigin=True),
        _request("GET", "/api/admin/v1/nodes", kind="socket"),
        _request("GET", "/api/admin/v1/nodes", kind="ipc"),
        _request("GET", "/assets/other.js", kind="asset"),
        _request("POST", "/admin", kind="document"),
    ],
)
def test_anything_else_is_a_violation(request_):
    assert len(_violations(request_)) == 1


def test_an_empty_trace_proves_nothing(tmp_path):
    (tmp_path / "trace").write_text("", encoding="utf-8")
    (tmp_path / "openapi.json").write_text(json.dumps(DESCRIPTION), encoding="utf-8")
    assert traces.main([str(tmp_path / "trace"), "--openapi", str(tmp_path / "openapi.json")]) == 1


def test_the_screen_trace_names_only_catalogue_actions():
    rows = json.loads((HERE / "vectors" / "screens.json").read_text(encoding="utf-8"))["rows"]
    assert {row["class"] for row in rows} == {"H", "P", "N"}
    named = {name for row in rows for name in re.findall(r"R\(([a-z0-9.-]+)", row["current"])}
    assert named and named <= set(load_catalogue()["actions"])


@pytest.mark.skipif(not shutil.which("node"), reason="node is not installed")
def test_the_recorder_keeps_names_and_never_values():
    script = (
        f"import {{ entry }} from {json.dumps((HERE / 'recorder.mjs').as_uri())};"
        "console.log(JSON.stringify(entry('14', 'https://node.example', {url: 'https://node.example/api/admin/v1/nodes?pageToken=s3cret',"
        " method: 'GET', type: 'fetch', headers: {authorization: 'Bearer s3cret'}})));"
    )
    out = subprocess.run(
        [str(Path(shutil.which("node")).resolve()), "--input-type=module", "-e", script],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    assert "s3cret" not in out
    assert json.loads(out) == _request(
        "GET", "/api/admin/v1/nodes", query=["pageToken"], idempotencyKey=False, crossOrigin=False
    )


def test_a_read_that_a_field_turns_into_a_job_needs_operate():
    row = _rows()["main-model.inspect"]
    assert row["scope"] == "read"
    (deep,) = row["when"]
    assert (deep["field"], deep["equals"], deep["scope"], deep["confirm"]) == (
        "deep",
        True,
        "operate",
        False,
    )
    assert {c["status"] for c in policy.cases(deep) if c["principal"] == "read"} == {403}


def test_only_a_destructive_requirement_carries_a_confirmation():
    for row in _rows().values():
        for need in [row, *row.get("when", [])]:
            if not need["confirm"]:
                assert {c["confirm"] for c in policy.cases(need)} == {"absent"}, row["action"]


def test_an_optional_idempotency_key_is_not_demanded():
    description = {
        "paths": {"/x": {"post": {"parameters": [{"name": "Idempotency-Key", "in": "header"}]}}}
    }
    assert traces.violations([_request("POST", "/api/admin/v1/x")], description, set(), set()) == []


def test_a_percent_encoded_name_still_passes():
    assert _violations(_request("GET", "/api/admin/v1/nodes/n%401/server")) == []


@pytest.mark.skipif(not shutil.which("node"), reason="node is not installed")
def test_the_recorder_reads_any_header_case_and_names_a_posted_form():
    script = (
        f"import {{ entry }} from {json.dumps((HERE / 'recorder.mjs').as_uri())};"
        "const origin = 'https://node.example';"
        "console.log(JSON.stringify([entry('1', origin, {url: origin + '/pair', method: 'POST', type: 'document',"
        " headers: {'Idempotency-Key': 'k'}}),"
        " entry('1', origin, {url: origin + '/admin', method: 'GET', type: 'document'})]));"
    )
    node = str(Path(shutil.which("node")).resolve())
    command = [node, "--input-type=module", "-e", script]
    out = subprocess.run(command, capture_output=True, text=True, check=True).stdout
    posted, opened = json.loads(out)
    assert (posted["kind"], posted["idempotencyKey"], opened["kind"]) == ("form", True, "document")
