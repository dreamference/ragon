"""The portable Admin API conformance runner, against a node in memory."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

import pytest

PATH = (
    Path(__file__).resolve().parents[1] / "conformance" / "admin-api" / "admin_api_conformance.py"
)
_spec = importlib.util.spec_from_file_location("admin_api_conformance", PATH)
runner = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(runner)


def _ref(name: str) -> dict:
    return {"content": {"application/json": {"schema": {"$ref": f"#/components/schemas/{name}"}}}}


ITEMS = {
    "type": "array",
    "items": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}},
}
DESCRIPTION = {
    "paths": {
        "/nodes/{nodeId}/jobs": {
            "get": {
                "operationId": "jobs",
                "security": [{"adminBearer": []}],
                "parameters": [{"name": "pageToken", "in": "query"}],
                "responses": {"200": _ref("Jobs"), "default": _ref("Error")},
            }
        },
        "/nodes/{nodeId}/jobs/{id}": {
            "get": {
                "operationId": "job",
                "security": [{"adminBearer": []}],
                "responses": {"200": _ref("Jobs")},
            }
        },
        "/nodes/{nodeId}/server:stop": {"post": {"operationId": "server.stop", "responses": {}}},
    },
    "components": {
        "schemas": {
            "Jobs": {"type": "object", "required": ["items"], "properties": {"items": ITEMS}},
            "Error": {"type": "object", "required": ["error"]},
        }
    },
}


def _node(**fault):
    sent = []

    def send(path: str, authenticated: bool, accept: str):
        sent.append(path)
        if not authenticated:
            return fault.get("anonymous", 404), {}, b""
        if path.endswith("/openapi.json"):
            return 200, {}, json.dumps(DESCRIPTION).encode()
        if "?" in path:
            return fault.get("bad", 400), {"content-type": "application/json"}, b'{"error": {}}'
        headers = {
            "cache-control": fault.get("cache", "no-store"),
            "content-type": fault.get("media", "application/json"),
        }
        return fault.get("status", 200), headers, fault.get("body", b'{"items": [{"id": "a"}]}')

    return send, sent


def _verdicts(**fault) -> dict:
    send, _ = _node(**fault)
    return {r["id"]: r["verdict"] for r in runner.run_read_only("n1", send)["results"]}


def test_a_conforming_node_passes_and_only_reads_are_sent(tmp_path):
    send, sent = _node()
    report = tmp_path / "report.json"
    assert runner.main(["--node", "n1", "--report", str(report)], send) == 0
    assert json.loads(report.read_text(encoding="utf-8"))["counts"] == {
        "pass": 1,
        "fail": 0,
        "unavailable": 1,
    }
    assert not [path for path in sent if ":stop" in path or "{" in path]


@pytest.mark.parametrize(
    "fault",
    [
        {"anonymous": 200},
        {"anonymous": 403},
        {"status": 500},
        {"status": 404},
        {"media": "text/html"},
        {"cache": "private"},
        {"body": b"not json"},
        {"body": b"{}"},
        {"body": b'{"items": [{"id": 7}]}'},
        {"bad": 200},
    ],
)
def test_each_fault_fails_the_operation(fault):
    assert _verdicts(**fault)["jobs"] == "fail"


def test_a_refusal_to_this_key_is_not_a_pass():
    send, _ = _node(status=403)
    assert _verdicts(status=403)["jobs"] == "unavailable"
    assert runner.main(["--node", "n1"], send) == 1


def test_a_boolean_is_not_a_number():
    assert runner.mismatch({}, {"type": "integer"}, True) == "$: not integer"
    assert runner.mismatch({}, {"type": ["integer", "null"]}, None) is None


@pytest.mark.parametrize("origin", ["http://node", "https://node/path", ""])
def test_the_key_goes_to_a_bare_https_origin_only(origin, monkeypatch):
    monkeypatch.setenv("RAGON_ADMIN_KEY", "k")
    with pytest.raises(SystemExit):
        runner.main(["--node", "n1", "--origin", origin])


def test_public_and_session_routes_are_not_held_to_the_key_rules():
    description = {
        "paths": {
            "/openapi.json": {
                "get": {"operationId": "getDescription", "security": [], "responses": {}}
            },
            "/account": {
                "get": {
                    "operationId": "account",
                    "security": [{"accountBearer": []}],
                    "responses": {},
                }
            },
        }
    }
    for operation in runner.reads(description, "n1"):
        assert runner.check_read(description, operation, None) == (
            "unavailable",
            "not an Admin key route",
        )


def test_a_line_stream_is_asked_for_and_checked_by_line():
    lines = {"content": {"application/x-ndjson": {"schema": {"type": "string"}}}}
    description = {
        "paths": {
            "/audit": {
                "get": {
                    "operationId": "audit",
                    "security": [{"adminBearer": []}],
                    "responses": {"200": lines},
                }
            }
        }
    }
    (operation,) = runner.reads(description, "n1")
    asked = []

    def send(path, authenticated, accept):
        asked.append(accept)
        if not authenticated:
            return 404, {}, b""
        headers = {"cache-control": "no-store", "content-type": "application/x-ndjson"}
        return 200, headers, b'{"a": 1}\nnot json\n'

    assert runner.check_read(description, operation, send) == ("fail", "not JSON")
    assert set(asked) == {"application/x-ndjson"}
