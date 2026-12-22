"""Tests for scripts/gen_admin_rest_ts.py, the Admin UI route-table generator."""

import importlib.util
import json
from pathlib import Path

import pytest

POLICY = {
    "adminActions": {
        "actions": {
            "reboot": {"risk": "danger", "inputs": {"force": "list:names"}},
            "wipe": {
                "when": [
                    {"risk": "danger", "field": "scope", "equals": "all"},
                    {"risk": "danger", "field": "quiet", "present": True},
                    {"risk": "warn", "field": "scope", "equals": "none"},
                    {"field": "nope"},
                ]
            },
            "plain": {"inputs": {"dryRun": "string"}},
        }
    }
}


def _load() -> object:
    spec = importlib.util.spec_from_file_location(
        "gen_admin_rest_ts",
        Path(__file__).resolve().parent.parent / "scripts" / "gen_admin_rest_ts.py",
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture()
def gen(tmp_path, monkeypatch):
    module = _load()
    monkeypatch.setattr(module, "ROOT", tmp_path)
    monkeypatch.setattr(module, "POLICY", tmp_path / "policy.json")
    monkeypatch.setattr(module, "REGISTRY", tmp_path / "registry.json")
    monkeypatch.setattr(module, "OUTPUT", tmp_path / "out" / "routes.ts")
    monkeypatch.setattr(module, "FLEET_OUTPUT", tmp_path / "package" / "fleet_routes.json")
    (tmp_path / "policy.json").write_text(json.dumps(POLICY), encoding="utf-8")
    return module


def _registry(gen, operations):
    gen.REGISTRY.write_text(json.dumps(operations), encoding="utf-8")


def test_policy_facts_full(gen):
    assert gen.policy_facts({"risk": "danger", "inputs": {"force": "bool", "name": "string"}}) == {
        "bools": ["force"],
        "danger": True,
    }


def test_policy_facts_when_rules(gen):
    facts = gen.policy_facts(POLICY["adminActions"]["actions"]["wipe"])
    assert facts == {
        "dangerWhen": [
            {"field": "scope", "equals": "all"},
            {"field": "quiet", "present": True},
        ]
    }


def test_policy_facts_empty(gen):
    assert gen.policy_facts({"inputs": {"dryRun": "string"}}) == {}
    assert gen.policy_facts({}) == {}


def test_render_full_table(gen):
    _registry(
        gen,
        [
            {
                "id": "reboot",
                "method": "POST",
                "path": "/admin/reboot",
                "binding": "catalogue",
                "targetField": "force",
                "parameters": [
                    {"in": "header", "name": "Admin-Confirm-Target"},
                    {"in": "query", "name": "other"},
                ],
                "success": {"202": {"schema": "Operation"}},
            },
            {
                "id": "wipe",
                "method": "DELETE",
                "path": "/admin/volumes",
                "binding": "resource",
                "scope": "admin",
                "targetField": "scope",
                "parameters": [{"in": "path", "name": "id"}],
                "success": {"200": {"schema": "Outcome"}, "202": {"schema": "Operation"}},
            },
            {"id": "plain", "method": "GET", "path": "/admin/ping", "binding": "catalogue"},
        ],
    )
    assert gen.main([]) == 0
    out = gen.OUTPUT.read_text(encoding="utf-8")
    assert '"reboot"' in out and '"confirmHeader": true' in out
    assert '"answers": "operation"' in out and '"listTarget": true' in out
    assert '"danger": true' in out and '"dangerWhen"' in out
    assert '{"field": "scope", "equals": "all"}' in out
    assert '"answers": "outcome"' not in out
    assert 'method: "GET"' in out and "as const satisfies Record<string, AdminRoute>;" in out


def test_check_fresh_and_stale(gen, capsys):
    _registry(gen, [{"id": "plain", "method": "GET", "path": "/x", "binding": "resource"}])
    assert gen.main([]) == 0
    assert gen.main(["--check"]) == 0
    assert "stale" not in capsys.readouterr().out
    gen.OUTPUT.write_text("old", encoding="utf-8")
    assert gen.main(["--check"]) == 1
    assert "stale" in capsys.readouterr().out


def test_check_missing_output_is_stale(gen, capsys):
    _registry(gen, [{"id": "plain", "method": "GET", "path": "/x", "binding": "resource"}])
    assert gen.main(["--check"]) == 1
    assert "stale" in capsys.readouterr().out


def test_fleet_routes_hold_only_the_fleet_actions_and_go_stale(gen, capsys):
    policy = {"adminActions": {"actions": {"resume": {"fleet": True}, "reboot": {}}}}
    gen.POLICY.write_text(json.dumps(policy), encoding="utf-8")
    _registry(
        gen,
        [
            {"id": "resume", "method": "POST", "path": "/r", "binding": "catalogue"},
            {"id": "reboot", "method": "POST", "path": "/b", "binding": "catalogue"},
        ],
    )
    assert gen.main([]) == 0
    routes = json.loads(gen.FLEET_OUTPUT.read_text(encoding="utf-8"))
    assert routes == {"resume": {"method": "POST", "path": "/r"}}
    gen.FLEET_OUTPUT.unlink()
    assert gen.main(["--check"]) == 1
    assert "fleet_routes.json is stale" in capsys.readouterr().out
