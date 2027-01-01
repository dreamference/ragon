"""Error-path tests for the 0.9.11 `update.*` and power handlers (`AdminUpdatePowerActions`)."""

from __future__ import annotations

import http.client
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.root_ticket import RootTicket
from dreamference.admin.root_ticket_error import RootTicketError
from dreamference.admin.update_power_actions import (
    UPDATE_PREV_FILE,
    UPDATE_ROLL_FILE,
)
from dreamference.admin.update_power_actions import AdminUpdatePowerActions as Act
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_reboot_record import KEEP_RECORDS, NodeRebootRecord

OWN = "11111111-1111-4111-8111-111111111111"
PEER = "22222222-2222-4222-8222-222222222222"
THIRD = "33333333-3333-4333-8333-333333333333"
NIGHT_SHIFT = "⚠️  Night Shift migration did not complete: ragon-admin night migrate exited with 1."
NOTICE = "⚠️  ragon-admin node upgrade exited with exit status: 1"
CHAT, SIGNAL = "ragon-chat.service", "ragon-signal.service"
NAMED_SIGNAL = "ragon-signal@.service"
USER_UNITS = ".config/systemd/user"
REFRESH = "ragon signal setup --refresh"
# Like systemd: a unit without a file cannot be restarted, and one that is installed is enabled only
# with its link. In a process of its own, as no test may change a unit from this one.
SYSTEMCTL = """#!/bin/sh
for unit; do :; done
case "$*" in
  "is-enabled --quiet "*) [ -e "$HOME/system/multi-user.target.wants/$unit" ]; exit;;
  "--user restart "*)
    [ -e "$HOME/removed-now" ] && rm "$HOME/.config/systemd/user/$unit"
    missing=$unit
    if [ -e "$HOME/.config/systemd/user/$unit" ] || [ -e "$HOME/.local/share/systemd/user/$unit" ]; then
      [ -e "$HOME/needs" ] || { echo "$unit" >> "$HOME/restarted"; exit 0; }
      missing=$(cat "$HOME/needs")
    fi
    echo "Failed to restart $unit: Unit $missing not found." >&2; exit 5;;
esac
exit 1
"""
RESTART_BRIDGES = """
import json
from pathlib import Path
from dreamference.admin.runner import AdminRunner
from dreamference.audit.egress_audit import EgressAudit
EgressAudit.SYSTEMD_SYSTEM_DIR = str(Path.home() / "system")
call = {"action": "update.restart", "inputs": {"which": "bridges"}}
print(json.dumps(AdminRunner.run(call, platform="linux", airgapped=False)))
"""


@pytest.fixture
def home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    h = tmp_path / "home"
    h.mkdir()
    monkeypatch.setenv("HOME", str(h))
    monkeypatch.setenv("USERPROFILE", str(h))
    monkeypatch.delenv("RAGON_ADMIN_JOB_ID", raising=False)
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: OWN))
    for name in (
        "RELEASE_CHECK",
        "UPDATE_RUNNER",
        "SERVICE_RESTART",
        "POWER_CALL",
        "REMOTE_NODE_CALL",
    ):
        monkeypatch.setattr(Act, name, None)
    return h


def _job(home: Path, name: str, record: str | None) -> None:
    folder = home / ".local" / "state" / "dreamference" / "admin-jobs" / name
    folder.mkdir(parents=True)
    if record is not None:
        (folder / "record.json").write_text(record, encoding="utf-8")


def test_update_restart_rejects_unknown_group_and_stops_on_first_failure(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    del home
    assert Act.update_restart({"which": "everything"})["ok"] is False
    assert Act.update_restart({})["ok"] is False
    monkeypatch.setattr(Act, "SERVICE_RESTART", lambda unit: (False, f"nope {unit}"))
    res = Act.update_restart({"which": "web"})
    assert res["ok"] is False
    assert res["summary"] == "nope ragon-web.service"
    assert res["fields"]["restarted"] == []
    assert res["fields"]["changed"] is False


@pytest.mark.parametrize(
    ("raised", "text"),
    [(OSError("x"), "unavailable"), (subprocess.TimeoutExpired("systemctl", 30), "timed out")],
)
def test_restart_unit_maps_subprocess_errors(
    raised: Exception, text: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    def boom(*_a: Any, **_k: Any) -> Any:
        raise raised

    monkeypatch.setattr(Act, "SERVICE_RESTART", None)
    monkeypatch.setattr(subprocess, "run", boom)
    ok, detail = Act._restart_unit("ragon-web.service")
    assert ok is False
    assert text in detail


def test_restart_unit_reports_stderr_of_a_failing_systemctl(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    done = subprocess.CompletedProcess([], 5, stdout="", stderr="Unit not found.\n")
    monkeypatch.setattr(Act, "SERVICE_RESTART", None)
    monkeypatch.setattr(subprocess, "run", lambda *_a, **_k: done)
    assert Act._restart_unit("u") == (False, "Unit not found.")


def test_invoke_ragon_update_summarises_output_and_maps_errors(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(Act, "UPDATE_RUNNER", None)
    done = subprocess.CompletedProcess([], 0, stdout="a\n\nUpdated to 0.9.11\n", stderr="")
    monkeypatch.setattr(subprocess, "run", lambda *_a, **_k: done)
    assert Act._invoke_ragon_update("ragon") == (True, "Updated to 0.9.11")
    silent = subprocess.CompletedProcess([], 1, stdout="", stderr="")
    monkeypatch.setattr(subprocess, "run", lambda *_a, **_k: silent)
    assert Act._invoke_ragon_update("ragon") == (False, "Update failed.")

    def timeout(*_a: Any, **_k: Any) -> Any:
        raise subprocess.TimeoutExpired("ragon", 120)

    monkeypatch.setattr(subprocess, "run", timeout)
    assert Act._invoke_ragon_update("ragon") == (False, "Ragon update timed out.")

    def missing(*_a: Any, **_k: Any) -> Any:
        raise FileNotFoundError("ragon")

    monkeypatch.setattr(subprocess, "run", missing)
    assert Act._invoke_ragon_update("ragon") == (False, "Ragon binary is unavailable on this node.")


def test_failed_update_run_records_failed_status_and_keeps_version(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(Act, "_ragon_executable", staticmethod(lambda: str(home / "missing")))
    monkeypatch.setattr(Act, "_installed_version", classmethod(lambda _c: "0.9.10"))
    monkeypatch.setattr(Act, "UPDATE_RUNNER", lambda _b: (False, "disk full"))
    res = Act.update_run({})
    assert res["ok"] is False
    assert res["fields"] == {
        "previousVersion": "0.9.10",
        "version": "0.9.10",
        "changed": False,
        "restartNeeded": [],
    }
    status = json.loads((home / ".local/share/dreamference/admin/update-status.json").read_text())
    assert status["state"] == "failed"
    assert status["detail"] == "disk full"


def test_state_json_reads_survive_corrupt_and_non_object_files(home: Path) -> None:
    state = home / ".local/share/dreamference/admin"
    state.mkdir(parents=True)
    assert Act._read_state_json(UPDATE_ROLL_FILE) == {}
    (state / UPDATE_ROLL_FILE).write_text("{not json", encoding="utf-8")
    assert Act._read_state_json(UPDATE_ROLL_FILE) == {}
    (state / UPDATE_ROLL_FILE).write_text("[1, 2]", encoding="utf-8")
    assert Act._read_state_json(UPDATE_ROLL_FILE) == {}
    Act._write_state_json(UPDATE_ROLL_FILE, {"nodes": [OWN]})
    assert Act._read_state_json(UPDATE_ROLL_FILE) == {"nodes": [OWN]}
    assert not list(state.glob("*.tmp"))


def test_local_rollback_without_backup_is_refused_and_copy_failure_is_reported(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(Act, "_ragon_executable", staticmethod(lambda: str(home / "ragon")))
    refused = Act._local_rollback()
    assert refused["ok"] is False
    assert "No previous release backup" in refused["summary"]
    backup = home / ".ragon.rollback"
    backup.write_text("old", encoding="utf-8")
    Act._write_state_json(
        UPDATE_PREV_FILE,
        {
            "previousVersion": "0.9.10",
            "binaryPath": str(home / "nodir" / "ragon"),
            "backupPath": str(backup),
        },
    )
    failed = Act._local_rollback(record_status=False)
    assert failed["ok"] is False
    assert failed["summary"] == "Could not restore the previous Ragon binary."
    assert not (home / "nodir").exists()


def test_rollback_without_record_is_refused_and_stops_at_first_failing_node(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    del home
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: ""))
    assert Act.update_rollback({})["ok"] is False
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: OWN))
    Act._write_state_json(UPDATE_ROLL_FILE, {"nodes": [PEER, THIRD, OWN]})
    calls: list[str] = []

    def remote(nid: str, sub: str, payload: dict[str, Any]) -> dict[str, Any]:
        del payload
        calls.append(f"{nid}:{sub}")
        return {"ok": False, "summary": "peer down"}

    monkeypatch.setattr(
        Act,
        "_local_rollback",
        classmethod(lambda _c: {"ok": True, "fields": {"version": "0.9.10"}}),
    )
    monkeypatch.setattr(Act, "REMOTE_NODE_CALL", remote)
    res = Act.update_rollback({})
    # Reverse roll order: own first (ok), then THIRD, which fails and stops the walk.
    assert calls == [f"{THIRD}:updates:rollback"]
    assert res["ok"] is False
    assert res["fields"]["stoppedOn"] == THIRD
    assert [r["ok"] for r in res["fields"]["items"]] == [True, False]


def test_ordered_roll_nodes_puts_own_last_and_drops_blank_entries(
    monkeypatch: pytest.MonkeyPatch, home: Path
) -> None:
    del home
    assert Act._ordered_roll_nodes([OWN, " ", PEER]) == [PEER, OWN]
    assert Act._ordered_roll_nodes([PEER]) == [PEER]
    from dreamference.admin.local_reads import AdminLocalReads

    monkeypatch.setattr(AdminLocalReads, "known_node_ids", staticmethod(list))
    assert Act._ordered_roll_nodes(None) == [OWN]


def test_update_roll_failure_persists_only_the_completed_nodes(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(
        Act, "REMOTE_NODE_CALL", lambda _n, _s, _p: {"ok": True, "fields": {"version": "0.9.11"}}
    )
    monkeypatch.setattr(
        Act, "update_run", classmethod(lambda _c, _i: {"ok": False, "summary": "bad sig"})
    )
    res = Act.update_roll({"nodes": [OWN, PEER]})
    assert res["ok"] is False
    assert res["fields"]["completedNodes"] == [PEER]
    assert res["fields"]["stoppedOn"] == OWN
    saved = json.loads((home / ".local/share/dreamference/admin" / UPDATE_ROLL_FILE).read_text())
    assert saved["nodes"] == [PEER]


def test_call_remote_update_error_paths(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(Act, "REMOTE_NODE_CALL", None)
    monkeypatch.setattr(NodeApiRoute, "credential", staticmethod(lambda _n: None))
    assert (
        "no readable Admin API key" in Act._call_remote_update(PEER, "updates:run", {})["summary"]
    )
    monkeypatch.setattr(NodeApiRoute, "credential", staticmethod(lambda _n: object()))

    def conn_error(*_a: Any, **_k: Any) -> Any:
        raise http.client.HTTPException("reset")

    monkeypatch.setattr(NodeApiRoute, "send", staticmethod(conn_error))
    got = Act._call_remote_update(PEER, "updates:run", {})
    assert got["summary"] == f"Connection to node {PEER} failed."
    monkeypatch.setattr(
        NodeApiRoute,
        "send",
        staticmethod(lambda *_a, **_k: (409, b'{"error": {"message": "busy"}}')),
    )
    assert Act._call_remote_update(PEER, "updates:run", {}) == {"ok": False, "summary": "busy"}
    monkeypatch.setattr(NodeApiRoute, "send", staticmethod(lambda *_a, **_k: (502, b"<html>")))
    got = Act._call_remote_update(PEER, "updates:run", {})
    assert got["summary"] == f"Node {PEER} answered HTTP 502."
    monkeypatch.setattr(
        NodeApiRoute,
        "send",
        staticmethod(lambda *_a, **_k: (200, b'{"result": {"version": "0.9.11"}}')),
    )
    ok = Act._call_remote_update(PEER, "updates:run", {})
    assert ok["ok"] is True
    assert ok["fields"] == {"version": "0.9.11"}


def test_other_job_running_ignores_own_closed_corrupt_and_recordless_jobs(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    assert Act._other_job_running() is False  # no jobs folder at all
    monkeypatch.setenv("RAGON_ADMIN_JOB_ID", "me")
    _job(home, "me", json.dumps({"state": "running"}))
    _job(home, "done", json.dumps({"state": "done"}))
    _job(home, "corrupt", "{oops")
    _job(home, "norecord", None)
    _job(home, "list", "[]")
    assert Act._other_job_running() is False
    _job(home, "other", json.dumps({"state": "queued"}))
    assert Act._other_job_running() is True


def test_power_refuses_wrong_target_busy_node_and_missing_ticket_key(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    called: list[Any] = []

    def power(*a: Any) -> tuple[bool, str]:
        called.append(a)
        return True, "ok"

    monkeypatch.setattr(Act, "POWER_CALL", power)
    assert Act.node_reboot({"name": PEER})["ok"] is False
    assert Act.node_reboot({"name": ""})["ok"] is False
    _job(home, "other", json.dumps({"state": "running"}))
    busy = Act.node_reboot({"name": OWN})
    assert busy["ok"] is False
    assert called == []
    assert "force=true" in busy["summary"]
    assert Act.node_shutdown({"name": OWN, "force": True})["ok"] is True
    assert called[0][1] == ["poweroff", "--force"]
    # No injected caller: a missing signing key is refused before any root call.
    monkeypatch.setattr(Act, "POWER_CALL", None)

    def no_key(*_a: Any, **_k: Any) -> Any:
        raise RootTicketError("node_id")

    monkeypatch.setattr(RootTicket, "issue", staticmethod(no_key))
    res = Act.node_reboot({"name": OWN, "force": True})
    assert res["ok"] is False
    assert "signing key" in res["summary"]


@pytest.mark.parametrize("refusal", ["caller", "helper", "ticket"])
@pytest.mark.parametrize("action", ["reboot", "shutdown"])
def test_a_refused_power_request_leaves_no_expected_reboot(
    home: Path, monkeypatch: pytest.MonkeyPatch, action: str, refusal: str
) -> None:
    """Bug #6840: the record of an earlier restart that did happen stays."""
    NodeRebootRecord.record(action, home, now=int(time.time()) - 60)
    before = NodeRebootRecord.expected(home)

    def issue(*_a: Any, **_k: Any) -> str:
        if refusal == "ticket":
            raise RootTicketError("node_id")
        return "ticket"

    monkeypatch.setattr(RootTicket, "issue", staticmethod(issue))
    monkeypatch.setattr(
        RootTicket,
        "call",
        classmethod(lambda *_a, **_k: subprocess.CompletedProcess([], 1, "", "refused")),
    )
    if refusal == "caller":
        monkeypatch.setattr(Act, "POWER_CALL", lambda *_a: (False, "refused"))
    act = Act.node_reboot if action == "reboot" else Act.node_shutdown
    assert act({"name": OWN})["ok"] is False
    assert NodeRebootRecord.expected(home) == before


@pytest.mark.parametrize("action", ["reboot", "shutdown"])
def test_a_power_helper_that_cannot_start_leaves_no_expected_reboot(
    home: Path, monkeypatch: pytest.MonkeyPatch, action: str
) -> None:
    """A missing helper command removes only the marker for this request."""
    NodeRebootRecord.record(action, home, now=int(time.time()) - 60)
    before = NodeRebootRecord.expected(home)
    monkeypatch.setattr(RootTicket, "issue", staticmethod(lambda *_a: "ticket"))
    monkeypatch.setattr(
        RootTicket, "command", staticmethod(lambda *_a: [str(home / "missing-helper-command")])
    )

    act = Act.node_reboot if action == "reboot" else Act.node_shutdown
    assert act({"name": OWN})["ok"] is False
    assert NodeRebootRecord.expected(home) == before


@pytest.mark.parametrize("action", ["reboot", "shutdown"])
def test_a_power_helper_timeout_keeps_the_expected_reboot(
    home: Path, monkeypatch: pytest.MonkeyPatch, action: str
) -> None:
    """The helper may have scheduled the restart before the caller timed out."""
    monkeypatch.setattr(RootTicket, "issue", staticmethod(lambda *_a: "ticket"))

    def timeout(*_args: Any) -> Any:
        raise subprocess.TimeoutExpired("power-helper", 1)

    monkeypatch.setattr(RootTicket, "call", staticmethod(timeout))
    act = Act.node_reboot if action == "reboot" else Act.node_shutdown
    with pytest.raises(subprocess.TimeoutExpired):
        act({"name": OWN})
    assert len(NodeRebootRecord.expected(home)) == 1


def _refuse_power(monkeypatch: pytest.MonkeyPatch, refusal: str) -> None:
    """Has every power request refused by the caller, the helper or a missing signing key."""

    def issue(*_a: Any, **_k: Any) -> str:
        if refusal == "ticket":
            raise RootTicketError("node_id")
        return "ticket"

    monkeypatch.setattr(RootTicket, "issue", staticmethod(issue))
    monkeypatch.setattr(
        RootTicket,
        "call",
        classmethod(lambda *_a, **_k: subprocess.CompletedProcess([], 1, "", "refused")),
    )
    if refusal == "caller":
        monkeypatch.setattr(Act, "POWER_CALL", lambda *_a: (False, "refused"))


@pytest.mark.parametrize("writer", ["request", "provisioning"])
@pytest.mark.parametrize("step", ["record", "take back"])
def test_a_refused_power_request_keeps_what_another_process_records_beside_it(
    home: Path, monkeypatch: pytest.MonkeyPatch, step: str, writer: str
) -> None:
    """Bug #6840: the other writer starts between this request's read of the file and its write."""
    if writer == "provisioning" and sys.platform != "linux":
        pytest.skip("the remote line is for the Linux nodes")
    _refuse_power(monkeypatch, "caller")
    write = NodeRebootRecord._write.__func__
    others: list[threading.Thread] = []
    calls: list[int] = []

    def other() -> None:
        if writer == "request":
            NodeRebootRecord.record("update", home)
        else:
            subprocess.run(["/bin/sh", "-c", NodeRebootRecord.remote_line("update")], check=True)

    def slow(cls: Any, entries: list[dict], under: Path | None) -> Path:
        if threading.current_thread() is threading.main_thread():
            calls.append(1)
            if len(calls) == (1 if step == "record" else 2):
                others.append(threading.Thread(target=other))
                others[0].start()
                others[0].join(1)
        return write(cls, entries, under)

    monkeypatch.setattr(NodeRebootRecord, "_write", classmethod(slow))
    assert Act.node_reboot({"name": OWN})["ok"] is False
    others[0].join(30)
    assert [entry["reason"] for entry in NodeRebootRecord.expected(home)] == ["update"]


def test_a_refused_power_request_evicts_no_earlier_record(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Bug #6840: the history is full, and another request succeeds while this one is asked."""
    now = int(time.time())
    for age in range(KEEP_RECORDS, 0, -1):
        NodeRebootRecord.record("update", home, now=now - 60 * age)
    before = NodeRebootRecord.expected(home)
    assert len(before) == KEEP_RECORDS
    _refuse_power(monkeypatch, "caller")
    assert Act.node_reboot({"name": OWN})["ok"] is False
    assert NodeRebootRecord.expected(home) == before

    def refuse_beside_another(*_a: Any) -> tuple[bool, str]:
        monkeypatch.setattr(Act, "POWER_CALL", lambda *_a: (True, "asked"))
        assert Act.node_shutdown({"name": OWN})["ok"] is True
        return False, "refused"

    monkeypatch.setattr(Act, "POWER_CALL", refuse_beside_another)
    assert Act.node_reboot({"name": OWN})["ok"] is False
    after = NodeRebootRecord.expected(home)
    assert after[:-1] == before[1:]
    assert after[-1]["reason"] == "shutdown"


def test_two_power_requests_in_one_second_leave_one_record_when_one_is_refused(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Bug #6840: a time and a reason are all a record says, so either of two equal ones may go."""
    monkeypatch.setattr(time, "time", lambda: 1_800_000_000.5)

    def refuse_beside_another(*_a: Any) -> tuple[bool, str]:
        monkeypatch.setattr(Act, "POWER_CALL", lambda *_a: (True, "asked"))
        assert Act.node_reboot({"name": OWN})["ok"] is True
        return False, "refused"

    monkeypatch.setattr(Act, "POWER_CALL", refuse_beside_another)
    assert Act.node_reboot({"name": OWN})["ok"] is False
    assert NodeRebootRecord.expected(home) == [{"at": 1_800_000_000, "reason": "reboot"}]


@pytest.mark.parametrize("refusal", ["caller", "helper", "ticket"])
def test_a_refusal_is_answered_when_its_record_cannot_be_taken_back(
    home: Path, monkeypatch: pytest.MonkeyPatch, refusal: str
) -> None:
    """Bug #6840: the answer is the refusal, and it says what the monitor will now believe."""
    _refuse_power(monkeypatch, refusal)

    def full(*_a: Any, **_k: Any) -> None:
        raise OSError(28, "No space left on device")

    monkeypatch.setattr(NodeRebootRecord, "discard", full)
    answer = Act.node_reboot({"name": OWN})
    assert answer["ok"] is False
    said = str(answer)
    assert ("signing key" if refusal == "ticket" else "refused") in said
    assert "No space left on device" in said and "15 minutes" in said


def test_a_refusal_says_that_its_record_could_not_be_read(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Bug #6840: the record stays, and the monitor can read it again later."""
    record, read = NodeRebootRecord.path(home), Path.read_text

    def broken(path: Path, *args: Any, **kwargs: Any) -> str:
        if path == record:
            raise OSError(5, "Input/output error")
        return read(path, *args, **kwargs)

    def refuse(*_a: Any) -> tuple[bool, str]:
        monkeypatch.setattr(Path, "read_text", broken)
        return False, "refused"

    monkeypatch.setattr(Act, "POWER_CALL", refuse)
    answer = Act.node_reboot({"name": OWN})
    monkeypatch.setattr(Path, "read_text", read)
    assert [entry["reason"] for entry in NodeRebootRecord.expected(home)] == ["reboot"]
    assert answer["ok"] is False
    said = str(answer)
    assert "refused" in said and "Input/output error" in said and "15 minutes" in said


def test_a_rollback_that_stops_part_way_says_whether_programs_changed(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Bug #1984: update.rollback over several nodes stops on one that fails."""
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: OWN))

    # The first node goes back and the second fails.
    Act._write_state_json(UPDATE_ROLL_FILE, {"nodes": [PEER, THIRD, OWN]})
    monkeypatch.setattr(
        Act,
        "_local_rollback",
        classmethod(lambda _c: {"ok": True, "fields": {"version": "0.9.10", "changed": True}}),
    )
    monkeypatch.setattr(
        Act, "REMOTE_NODE_CALL", lambda _n, _s, _p: {"ok": False, "summary": "peer down"}
    )
    rb_partial = Act.update_rollback({})
    assert rb_partial["ok"] is False
    assert rb_partial["fields"]["stoppedOn"] == THIRD
    assert rb_partial["fields"]["changed"] is True

    # The first node fails, so nothing changed.
    rb_first_fail = Act.update_rollback({"nodes": [PEER, OWN]})
    assert rb_first_fail["ok"] is False
    assert rb_first_fail["fields"]["stoppedOn"] == PEER
    assert rb_first_fail["fields"]["changed"] is False


def test_a_rolling_update_that_stops_part_way_says_that_programs_changed(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Bug #1984: the first node is updated and the second fails."""
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: OWN))
    monkeypatch.setattr(
        Act,
        "REMOTE_NODE_CALL",
        lambda _n, _s, _p: {"ok": True, "fields": {"version": "0.9.11", "changed": True}},
    )
    monkeypatch.setattr(
        Act,
        "update_run",
        classmethod(
            lambda _c, _i: {"ok": False, "summary": "bad sig", "fields": {"changed": False}}
        ),
    )
    roll_partial = Act.update_roll({"nodes": [OWN, PEER]})
    assert roll_partial["ok"] is False
    assert roll_partial["fields"]["stoppedOn"] == OWN
    assert roll_partial["fields"]["changed"] is True


@pytest.mark.parametrize("lost", ["the kept program", "the record"])
def test_a_failed_update_whose_undo_fails_too_says_that_programs_changed(
    home: Path, monkeypatch: pytest.MonkeyPatch, lost: str
) -> None:
    """Bug #1984: the new program stays, because what would undo the update is gone."""
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _c: OWN))
    bin_dir = home / "bin"
    bin_dir.mkdir()
    ragon = bin_dir / "ragon"
    ragon.write_text("#!/bin/sh\necho 'ragon 0.9.10'\n", encoding="utf-8")
    ragon.chmod(0o755)
    monkeypatch.setattr(Act, "_ragon_executable", staticmethod(lambda: str(ragon)))
    monkeypatch.setattr(
        Act,
        "_installed_version",
        classmethod(
            lambda _c: "0.9.11" if "0.9.11" in ragon.read_text(encoding="utf-8") else "0.9.10"
        ),
    )

    def failing_update(binary: str) -> tuple[bool, str]:
        Path(binary).write_text("#!/bin/sh\necho 'ragon 0.9.11'\n", encoding="utf-8")
        if lost == "the record":
            (Act._admin_state_dir() / UPDATE_PREV_FILE).unlink()
        else:
            (bin_dir / ".ragon.rollback").unlink()
        return False, "post-swap check failed"

    monkeypatch.setattr(Act, "UPDATE_RUNNER", failing_update)
    failed = Act.update_run({})
    assert failed["ok"] is False
    assert failed["fields"]["previousVersion"] == "0.9.10"
    assert failed["fields"]["version"] == "0.9.11"
    assert failed["fields"]["changed"] is True


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in for ragon is a shell script")
@pytest.mark.parametrize(
    ("stdout", "stderr", "ended"),
    [
        ("Updated.", f"{NIGHT_SHIFT}\n{NOTICE}", NOTICE),
        (f"{NIGHT_SHIFT}\n{NIGHT_SHIFT}\n{NOTICE}\nUpdated.", "", "Updated."),
    ],
    ids=["the last line is a warning", "the last line is the result"],
)
def test_update_run_answers_with_every_warning(
    stdout: str, stderr: str, ended: str, home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (home / "stdout").write_text(f"{stdout}\n", encoding="utf-8")
    (home / "stderr").write_text(f"{stderr}\n", encoding="utf-8")
    ragon = home / "ragon"
    ragon.write_text(
        "#!/bin/sh\n"
        '[ "$1" = update ] || { echo "ragon 0.9.12"; exit 0; }\n'
        f'cat "{home}/stdout"; cat "{home}/stderr" >&2\n',
        encoding="utf-8",
    )
    ragon.chmod(0o755)
    monkeypatch.setattr(Act, "_ragon_executable", staticmethod(lambda: str(ragon)))
    answer = Act.update_run({})
    assert answer["ok"] is True, answer
    assert answer["summary"].endswith(ended)
    for warning in (NIGHT_SHIFT, NOTICE):
        assert answer["summary"].count(warning) == 1, answer["summary"]


def _restart_bridges(
    home: Path, *units: str, chat_units: str = USER_UNITS, signal_on: bool = True
) -> tuple[dict[str, Any], list[str]]:
    """Admin's restart of the bridges on a node with `units`: its answer, and what was restarted."""
    for unit in units:
        folder = home / (chat_units if unit == CHAT else "system")
        folder.mkdir(parents=True, exist_ok=True)
        (folder / unit).touch()
        if unit != CHAT and signal_on:
            links = folder / "multi-user.target.wants"
            links.mkdir()
            (links / unit.replace("@.", "@work.")).touch()
    tools = home / "tools"
    tools.mkdir()
    (tools / "systemctl").write_text(SYSTEMCTL, encoding="utf-8")
    (tools / "systemctl").chmod(0o755)
    done = subprocess.run(
        [sys.executable, "-P", "-c", RESTART_BRIDGES],
        env={
            **os.environ,
            "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
            "PYTHONPATH": str(Path(__file__).parents[1]),
        },
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0, done.stderr
    log = home / "restarted"
    restarted = log.read_text(encoding="utf-8").split() if log.exists() else []
    return json.loads(done.stdout.splitlines()[-1]), restarted


@pytest.mark.skipif(sys.platform == "win32", reason="the bridges are systemd units")
@pytest.mark.parametrize("units", [(), (SIGNAL,), (CHAT, SIGNAL)], ids=["none", "signal", "both"])
def test_restarting_the_bridges_follows_what_the_node_has(
    units: tuple[str, ...], home: Path
) -> None:
    answer, restarted = _restart_bridges(home, *units)
    assert answer["ok"] is True, answer
    assert restarted == [unit for unit in units if unit == CHAT] == answer["fields"]["units"]
    assert answer["fields"]["changed"] is bool(restarted)
    assert (REFRESH in answer["summary"]) is (SIGNAL in units), answer["summary"]


@pytest.mark.skipif(sys.platform == "win32", reason="the bridges are systemd units")
def test_restarting_the_bridges_without_signal_does_not_name_it(home: Path) -> None:
    answer, restarted = _restart_bridges(home, CHAT)
    assert restarted == [CHAT]
    assert answer["summary"] == f"Restarted bridges ({CHAT})."


@pytest.mark.skipif(sys.platform == "win32", reason="the bridges are systemd units")
@pytest.mark.parametrize("unit", [SIGNAL, NAMED_SIGNAL])
def test_restarting_the_bridges_names_a_signal_that_was_stopped(unit: str, home: Path) -> None:
    """`ragon signal stop` disables the unit; the installation stays and is renewed like any other."""
    answer, _ = _restart_bridges(home, unit, signal_on=False)
    assert answer["ok"] is True, answer
    assert REFRESH in answer["summary"], answer


@pytest.mark.skipif(sys.platform == "win32", reason="the bridges are systemd units")
def test_restarting_the_bridges_names_signal_on_a_secondary_too(home: Path) -> None:
    settings = home / ".config" / "dreamference" / "node-advertise.json"
    settings.parent.mkdir(parents=True)
    settings.write_text(json.dumps({"auth": None, "primary": PEER}), encoding="utf-8")
    answer, _ = _restart_bridges(home, SIGNAL)
    assert answer["ok"] is True, answer
    assert REFRESH in answer["summary"], answer


@pytest.mark.skipif(sys.platform == "win32", reason="the bridges are systemd units")
def test_restarting_the_bridges_finds_a_chat_service_wherever_systemd_does(home: Path) -> None:
    answer, restarted = _restart_bridges(home, CHAT, chat_units=".local/share/systemd/user")
    assert restarted == [CHAT] == answer["fields"]["units"], answer


@pytest.mark.skipif(sys.platform == "win32", reason="the bridges are systemd units")
def test_restarting_the_bridges_as_the_chat_service_is_removed(home: Path) -> None:
    (home / "removed-now").touch()
    answer, restarted = _restart_bridges(home, CHAT)
    assert answer["ok"] is True, answer
    assert restarted == [] == answer["fields"]["units"]


@pytest.mark.skipif(sys.platform == "win32", reason="the bridges are systemd units")
def test_restarting_the_bridges_still_fails_for_a_chat_service_that_cannot_start(
    home: Path,
) -> None:
    (home / "needs").write_text("other.service", encoding="utf-8")
    answer, _ = _restart_bridges(home, CHAT)
    assert answer["ok"] is False, answer
    assert "Unit other.service not found." in answer["summary"]
