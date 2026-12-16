"""The disposable-node conformance suite, against a stand-in node that keeps the contract."""

import importlib.util
import json
from pathlib import Path

import pytest

SOURCE = Path(__file__).resolve().parents[1] / "conformance" / "admin-api"
NODE = "node-1"
BASE = f"/api/admin/v1/nodes/{NODE}/"
ALL = {"operate", "read", "other", "full"}


@pytest.fixture(name="suite")
def _suite():
    spec = importlib.util.spec_from_file_location("disposable", SOURCE / "admin_api_disposable.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _answer(status, body=None, **headers):
    return status, headers, json.dumps(body or {}).encode()


class StandIn:
    """A node with one operation; `fault` breaks one rule. `sent` records every request."""

    def __init__(self, **fault):
        self.fault = fault
        self.sent = []
        self.receipts = {}

    def __call__(self, method, path, key, data, headers):
        self.sent.append((method, path, key))
        assert path.startswith(BASE)
        path = path[len(BASE) :]
        if key is None or (method == "POST" and key == "read"):
            return _answer(404 if key is None else 403)
        if path == "storage:clean" and key == "operate":
            return _answer(403)
        if path == "storage:clean":
            return _answer(self.fault.get("unconfirmed", 400 if b'"confirm"' in data else 428))
        if path == "backups:now":
            return self._backup(data, headers)
        if path.endswith(":cancel") and "Idempotency-Key" not in headers:
            return _answer(400)
        return self._operation(path, key)

    def _backup(self, data, headers):
        request = headers.get("Idempotency-Key")
        refusal = None
        if headers.get("Content-Type") != "application/json":
            refusal = 415
        elif not request or b"notAField" in data:
            refusal = 400
        elif request in self.receipts and self.receipts[request][0] != data:
            refusal = self.fault.get("changed", 409)
        if refusal:
            return _answer(refusal)
        job = self.receipts.setdefault(request, (data, f"job-{len(self.receipts) + 1}"))[1]
        if self.fault.get("replay_starts_again"):
            self.receipts[request] = (data, job + "x")
        return _answer(
            202, {"id": job}, location=self.fault.get("location", f"{BASE}operations/{job}")
        )

    def _operation(self, path, key):
        if key == "other":
            status = self.fault.get("other", 404)
        elif path.endswith(":cancel"):
            status = 202
        elif path.endswith("/artifact"):
            status = 404
        else:
            status = 200
        return _answer(status, {"id": self.fault.get("read_id", "job-1")})


def verdicts(report):
    return {r["id"]: r["verdict"] for r in report["results"]}


def test_a_conforming_node_passes_and_starts_one_job(suite):
    send = StandIn()
    found = verdicts(suite.run(NODE, ALL, send))
    assert set(found.values()) == {"pass"}, found


def test_a_check_without_its_key_is_unavailable_and_sends_nothing(suite):
    send = StandIn()
    found = verdicts(suite.run(NODE, {"operate"}, send))
    for name in ("readKeyCannotWrite", "confirmRequired", "operationIsPrivate"):
        assert found[name] == "unavailable"
    assert {key for _, _, key in send.sent} == {None, "operate"}
    assert "fail" not in found.values()


@pytest.mark.parametrize(
    "fault, failed",
    [
        ({"unconfirmed": 202}, "confirmRequired"),
        ({"replay_starts_again": True}, "replayIsTheSameOperation"),
        ({"other": 200}, "operationIsPrivate"),
        ({"location": ""}, "location"),
        ({"changed": 400}, "changedInputUnderOneId"),
        ({"read_id": "job-9"}, "operationIsTheOneAsked"),
    ],
)
def test_each_broken_rule_fails_its_check(suite, fault, failed):
    send = StandIn(**fault)
    assert verdicts(suite.run(NODE, ALL, send))[failed] == "fail"


def test_it_runs_only_on_a_node_named_twice(suite, capsys):
    send = StandIn()
    with pytest.raises(SystemExit):
        suite.main(["--node", NODE, "--disposable", "node-2"], send=send)
    assert not send.sent
