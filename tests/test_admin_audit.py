"""T19: the admin audit store (ADMIN_UI spec §10.4, §11; RQ-14.1, RQ-14.3), with a mocked clock."""

import argparse
import csv
import json
import os
from datetime import UTC, datetime, timedelta

import pytest

from dreamference.accounts import AccountsAdmin
from dreamference.audit.admin_audit import SECRET, AdminAudit, AdminAuditError, AuditEvent

START = datetime(2026, 11, 29, 10, 0, 0, tzinfo=UTC)


class Clock:
    """A clock the test moves by hand."""

    def __init__(self, now: datetime = START) -> None:
        self.now = now

    def __call__(self) -> datetime:
        return self.now

    def advance(self, **delta: float) -> None:
        self.now += timedelta(**delta)


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def journal():
    return []


@pytest.fixture
def audit(tmp_path, clock, journal):
    return AdminAudit(path=tmp_path / "admin-audit.jsonl", clock=clock, journal=journal.append)


def _action(audit, **over):
    base = {
        "user": "ana",
        "user_id": "u-1",
        "client": "web",
        "origin": "lan",
        "node": "node-a",
        "action": "server.start",
        "risk": "change",
        "result": "ok",
    }
    base.update(over)
    return audit.record(AuditEvent(**base))


def _stored(audit):
    return [json.loads(raw) for raw in audit.path.read_text(encoding="utf-8").splitlines()]


@pytest.mark.xfail(strict=True, reason="bug #6234: unreadable audit row")
def test_a_cut_character_does_not_hide_the_other_lines(audit):
    _action(audit, action="first")
    _action(audit, action="last")
    first, last = audit.path.read_bytes().splitlines(keepends=True)
    audit.path.write_bytes(first + b'{"action":"broken\xc3"}\n' + last)

    assert [row["action"] for row in audit.search()] == ["first", "last"]
    assert audit.prune() == 0


def test_every_action_writes_who_what_when_node_result(audit, journal):
    _action(audit, job="job-7", step_up=True, risk="danger", action="node.remove")
    (line,) = _stored(audit)
    assert line["time"] == "2026-11-29T10:00:00Z"
    assert (line["user"], line["userId"]) == ("ana", "u-1")
    assert (line["action"], line["node"], line["result"]) == ("node.remove", "node-a", "ok")
    assert (line["client"], line["from"], line["via"]) == ("web", "lan", "page")
    assert line["stepUp"] is True and line["risk"] == "danger" and line["job"] == "job-7"
    assert json.loads(journal[0]) == line


@pytest.mark.parametrize(
    ("via", "key", "expected_key"),
    [("page", None, None), ("apiKey", "deploy-bot", "deploy-bot"), ("phone", "ignored", None)],
)
def test_the_line_names_the_path_page_api_key_or_phone(audit, via, key, expected_key):
    line = _action(audit, via=via, key=key, client="phone" if via == "phone" else "api")
    assert line["via"] == via and line["key"] == expected_key
    assert _stored(audit)[0]["via"] == via


def test_a_refusal_is_recorded_with_its_reason(audit):
    _action(audit, result="refused", reason="step-up locked")
    assert _stored(audit)[0]["result"] == "refused: step-up locked"


def test_secrets_never_reach_the_file_or_the_journal(audit, journal):
    inputs = {
        "name": "bo",
        "password": "hunter2-pw",
        "hfToken": "hf_abcdef",
        "botToken": "123:abc",
        "apiKey": "sk-123",
        "adminPassword": "pw-2",
        "custom": "plain-but-secret",
        "nested": {"refreshToken": "r-1", "keep": 3},
    }
    _action(audit, inputs=inputs, secret_fields=frozenset({"custom"}))
    text = audit.path.read_text(encoding="utf-8") + "".join(journal)
    for secret in (
        "hunter2-pw",
        "hf_abcdef",
        "123:abc",
        "sk-123",
        "pw-2",
        "plain-but-secret",
        "r-1",
    ):
        assert secret not in text
    stored = _stored(audit)[0]["inputs"]
    assert stored["name"] == "bo" and stored["password"] == SECRET
    assert stored["nested"] == {"refreshToken": SECRET, "keep": 3}


@pytest.mark.parametrize(
    "bad",
    [
        {"client": "curl"},
        {"origin": "internet"},
        {"risk": "huge"},
        {"result": "maybe"},
        {"via": "x"},
    ],
)
def test_unknown_values_are_refused(audit, bad):
    with pytest.raises(AdminAuditError):
        _action(audit, **bad)
    assert not audit.path.exists()


def test_the_file_is_private(audit):
    _action(audit)
    expected = 0o666 if os.name == "nt" else 0o600
    assert audit.path.stat().st_mode & 0o777 == expected


def test_default_path_is_the_state_directory():
    assert (
        AdminAudit.default_path().as_posix().endswith(".local/state/dreamference/admin-audit.jsonl")
    )


def test_rotation_at_the_size_limit_keeps_every_line(tmp_path, clock):
    audit = AdminAudit(
        path=tmp_path / "admin-audit.jsonl", clock=clock, journal=lambda _: None, rotate_bytes=600
    )
    for index in range(12):
        _action(audit, job=f"j{index}")
        clock.advance(seconds=1)
    assert len(audit.files()) > 1
    assert all(path.stat().st_size <= 600 for path in audit.files())
    assert [line["job"] for line in audit.search()] == [f"j{index}" for index in range(12)]


def test_lines_older_than_90_days_are_pruned(tmp_path, clock):
    audit = AdminAudit(
        path=tmp_path / "admin-audit.jsonl", clock=clock, journal=lambda _: None, rotate_bytes=400
    )
    for index in range(4):
        _action(audit, job=f"old{index}")
    clock.advance(days=60)
    _action(audit, job="mid")
    clock.advance(days=31)  # the first four are now 91 days old, "mid" 31
    assert audit.prune() == 4
    assert [line["job"] for line in audit.search(start="2026-01-01")] == ["mid"]
    raw = "".join(path.read_text(encoding="utf-8") for path in audit.files())
    assert "old0" not in raw and "mid" in raw


def test_a_write_prunes_without_being_asked(audit, clock):
    _action(audit, job="old")
    clock.advance(days=91)
    _action(audit, job="new")
    assert [line["job"] for line in _stored(audit)] == ["new"]


def test_a_line_of_day_89_is_kept(audit, clock):
    _action(audit, job="keep")
    clock.advance(days=89, hours=23)
    assert audit.prune() == 0


def _fill(audit, clock):
    _action(audit, job="a")
    clock.advance(days=1)
    _action(audit, user="bo", user_id="u-2", action="node.user.remove", risk="danger", job="b")
    clock.advance(days=1)
    _action(audit, node="node-b", result="failed", job="c")
    clock.advance(days=1)
    _action(audit, result="refused", reason="not an admin", action="node.user.promote", job="d")
    clock.advance(hours=1)


@pytest.mark.parametrize(
    ("query", "jobs"),
    [
        ({}, ["a", "b", "c", "d"]),
        ({"who": "bo"}, ["b"]),
        ({"who": "u-1"}, ["a", "c", "d"]),
        ({"action": "NODE.USER"}, ["b", "d"]),
        ({"node": "node-b"}, ["c"]),
        ({"result": "refused"}, ["d"]),
        ({"result": "failed"}, ["c"]),
        ({"result": "ok"}, ["a", "b"]),
        ({"start": "2026-11-30", "end": "2026-12-01"}, ["b", "c"]),
        ({"start": "2026-11-30T10:00:00Z", "end": "2026-11-30T10:00:00Z"}, ["b"]),
    ],
)
def test_search_by_who_what_when_node_result(audit, clock, query, jobs):
    _fill(audit, clock)
    assert [line["job"] for line in audit.search(**query)] == jobs


def test_search_refuses_a_bad_filter_or_period(audit):
    with pytest.raises(AdminAuditError):
        audit.search(result="sometimes")
    with pytest.raises(AdminAuditError):
        audit.search(start="yesterday")
    with pytest.raises(AdminAuditError):
        audit.search(start="2026-11-30", end="2026-11-29")


def test_search_skips_a_damaged_line(audit, clock):
    _action(audit, job="a")
    with audit.path.open("a", encoding="utf-8") as handle:
        handle.write("{not json\n")
    _action(audit, job="b")
    assert [line["job"] for line in audit.search()] == ["a", "b"]


def test_export_a_period_as_jsonl(audit, clock, tmp_path):
    _fill(audit, clock)
    target = tmp_path / "out" / "audit.jsonl"
    assert audit.export("2026-11-30", "2026-12-01", target) == 2
    assert [json.loads(raw)["job"] for raw in target.read_text().splitlines()] == ["b", "c"]
    expected = 0o666 if os.name == "nt" else 0o600
    assert target.stat().st_mode & 0o777 == expected


def test_export_a_period_as_csv(audit, clock, tmp_path):
    _action(audit, inputs={"model": "m1", "password": "pw-x"})
    target = tmp_path / "audit.csv"
    assert audit.export("2026-11-29", "2026-11-29", target, fmt="csv") == 1
    (row,) = csv.DictReader(target.open(encoding="utf-8"))
    assert row["action"] == "server.start" and json.loads(row["inputs"]) == {
        "model": "m1",
        "password": SECRET,
    }
    assert "pw-x" not in target.read_text(encoding="utf-8")
    with pytest.raises(AdminAuditError):
        audit.export("2026-11-29", "2026-11-29", target, fmt="xml")


def test_report_formats_the_last_days(audit, clock):
    assert audit.report(7) == ["No admin actions recorded in this period."]
    _fill(audit, clock)
    lines = audit.report(2)
    assert (
        len(lines) == 2
        and "node.user.promote" in lines[-1]
        and "refused: not an admin" in lines[-1]
    )
    _action(audit, via="apiKey", key="ci", client="api", step_up=False, job="j9")
    assert "key=ci" in audit.report(1)[-1] and "job=j9" in audit.report(1)[-1]


def test_node_user_log_admin_prints_the_admin_audit(capsys):
    _action(AdminAudit(journal=lambda _: None), action="server.stop", risk="risky")
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    assert AccountsAdmin.run(parser.parse_args(["user", "log", "--admin", "--days", "3"])) == 0
    out = capsys.readouterr().out
    assert "server.stop" in out and "node=node-a" in out


@pytest.mark.parametrize("action", ["audit.search", "audit.export"])
def test_runner_returns_public_audit_rows(action, audit, monkeypatch):
    from dreamference.admin.runner import AdminRunner

    monkeypatch.setattr(AdminAudit, "default_path", staticmethod(lambda: audit.path))
    _action(audit, result="refused", reason="restricted", via="apiKey", key="work-key")
    _action(audit, result="cancelled")
    query = {"from": "2026-11-29", "to": "2026-11-29"}
    if action == "audit.search":
        query["result"] = "refused"
    answer = AdminRunner.run({"action": action, "inputs": query})
    assert answer["ok"]
    rows = answer["fields"]["rows"]
    assert rows[0] == {
        "when": "2026-11-29T10:00:00Z",
        "what": "server.start",
        "who": "work-key",
        "node": "node-a",
        "result": "refused",
        "via": "key",
    }
    assert len(rows) == (1 if action == "audit.search" else 2)
