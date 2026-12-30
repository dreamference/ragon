"""Unit tests for X14 batch 3 Admin handlers (`update.*`, `node.reboot`, `node.shutdown`, `services.restart`)."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.availability import READY, TICKET, AdminAvailability
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.admin.update_power_actions import AdminUpdatePowerActions
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_reboot_record import NodeRebootRecord
from dreamference.node.node_settings import NodeSettings

LOCAL_NODE = "11111111-1111-4111-8111-111111111111"
MEMBER_NODE = "22222222-2222-4222-8222-222222222222"


def _run(action: str, inputs: dict[str, Any]) -> dict[str, Any]:
    return AdminRunner.run({"action": action, "inputs": inputs}, platform="linux", airgapped=False)


@pytest.fixture
def update_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Isolated HOME and local node identity for update/power tests."""
    home = tmp_path / "home"
    home.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))  # Windows resolves `~` from this, not HOME
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: LOCAL_NODE))
    monkeypatch.setattr(
        AdminLocalReads,
        "known_node_ids",
        staticmethod(lambda: [LOCAL_NODE, MEMBER_NODE]),
    )
    monkeypatch.setattr(AdminUpdatePowerActions, "RELEASE_CHECK", None)
    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", None)
    monkeypatch.setattr(AdminUpdatePowerActions, "SERVICE_RESTART", None)
    monkeypatch.setattr(AdminUpdatePowerActions, "POWER_CALL", None)
    monkeypatch.setattr(AdminUpdatePowerActions, "REMOTE_NODE_CALL", None)
    return home


def test_batch3_availability_ready_and_ticket(update_home: Path) -> None:
    del update_home
    inv = AdminAvailability.inventory(
        AdminAvailability.NodeFacts(platform="linux", has_source=True, airgapped=False)
    )["actions"]
    for ready_id in (
        "update.check",
        "update.run",
        "update.restart",
        "update.roll",
        "update.rollback",
        "update.full",
        "services.restart",
    ):
        assert inv[ready_id]["state"] == READY, ready_id
        assert inv[ready_id]["handler"] is True
    for ticket_id in ("node.reboot", "node.shutdown"):
        assert inv[ticket_id]["state"] == TICKET, ticket_id
        assert inv[ticket_id]["handler"] is True


def test_update_check_run_rollback_and_dashboard_status(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    if sys.platform == "win32":
        fake_bin = update_home / "ragon.cmd"
        fake_bin.write_text("@echo ragon 0.9.10\r\n")
    else:
        fake_bin = update_home / "ragon"
        fake_bin.write_text("#!/bin/sh\necho 'ragon 0.9.10'\n")
        fake_bin.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(fake_bin))
    )
    monkeypatch.setattr(
        AdminUpdatePowerActions,
        "RELEASE_CHECK",
        lambda _repo: {
            "tag_name": "v0.9.11",
            "assets": [{"name": "SHA256SUMS"}, {"name": "SHA256SUMS.sig"}],
        },
    )

    chk = _run("update.check", {})
    assert chk["ok"] is True
    assert chk["fields"]["installedVersion"] == "0.9.10"
    assert chk["fields"]["latestVersion"] == "0.9.11"
    assert chk["fields"]["updateAvailable"] is True
    assert chk["fields"]["signed"] is True

    def do_update(binary: str) -> tuple[bool, str]:
        if sys.platform == "win32":
            Path(binary).write_text("@echo ragon 0.9.11\r\n")
        else:
            Path(binary).write_text("#!/bin/sh\necho 'ragon 0.9.11'\n")
            Path(binary).chmod(0o755)
        return True, "Updated to 0.9.11."

    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", do_update)
    up = _run("update.run", {})
    assert up["ok"] is True
    assert up["fields"]["previousVersion"] == "0.9.10"
    assert up["fields"]["version"] == "0.9.11"
    assert up["fields"]["changed"] is True

    status_file = update_home / ".local/share/dreamference/admin/update-status.json"
    assert json.loads(status_file.read_text())["state"] == "ok"

    rb = _run("update.rollback", {"nodes": [LOCAL_NODE]})
    assert rb["ok"] is True
    assert rb["fields"]["items"][0]["version"] == "0.9.10"
    assert "0.9.10" in fake_bin.read_text()


def test_update_roll_orders_primary_last_and_update_full_manual(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fake_bin = update_home / "ragon"
    fake_bin.write_text("#!/bin/sh\necho 'ragon 0.9.11'\n")
    fake_bin.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(fake_bin))
    )

    order: list[str] = []

    def fake_remote(nid: str, subpath: str, _payload: dict[str, Any]) -> dict[str, Any]:
        order.append(f"{nid}:{subpath}")
        return {"ok": True, "summary": "ok", "fields": {"version": "0.9.11"}}

    def fake_local_update(_binary: str) -> tuple[bool, str]:
        order.append(f"{LOCAL_NODE}:local")
        return True, "ok"

    monkeypatch.setattr(AdminUpdatePowerActions, "REMOTE_NODE_CALL", fake_remote)
    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", fake_local_update)

    rolled = _run("update.roll", {"nodes": [LOCAL_NODE, MEMBER_NODE]})
    assert rolled["ok"] is True
    assert order == [f"{MEMBER_NODE}:updates:run", f"{LOCAL_NODE}:local"]

    full_all = _run("update.full", {"all": True})
    assert full_all["ok"] is True
    assert full_all["fields"]["command"] == "ragon-admin node provision --all"

    full_one = _run("update.full", {"nodes": [MEMBER_NODE], "all": False})
    assert full_one["ok"] is True
    assert full_one["fields"]["command"] == f"ragon-admin node provision {MEMBER_NODE}"


def test_update_restart_services_restart_and_node_power(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    restarted: list[str] = []

    def fake_restart(unit: str) -> tuple[bool, str]:
        restarted.append(unit)
        return True, f"Restarted {unit}."

    monkeypatch.setattr(AdminUpdatePowerActions, "SERVICE_RESTART", fake_restart)
    assert "web" in AdminLocalReads.choices("node.services")

    ur = _run("update.restart", {"which": "web"})
    assert ur["ok"] is True
    sr = _run("services.restart", {"node": LOCAL_NODE, "service": "monitor"})
    assert sr["ok"] is True
    assert restarted == ["ragon-web.service", "ragon-node-monitor.service"]

    power_calls: list[tuple[str, list[str], str]] = []

    def fake_power(nid: str, args: list[str], reason: str) -> tuple[bool, str]:
        power_calls.append((nid, args, reason))
        return True, "ok"

    monkeypatch.setattr(AdminUpdatePowerActions, "POWER_CALL", fake_power)
    rb_res = _run("node.reboot", {"name": LOCAL_NODE, "force": False})
    assert rb_res["ok"] is True
    sd_res = _run("node.shutdown", {"name": LOCAL_NODE, "force": True})
    assert sd_res["ok"] is True
    assert power_calls == [
        (LOCAL_NODE, ["reboot"], "reboot"),
        (LOCAL_NODE, ["poweroff", "--force"], "shutdown"),
    ]
    reasons = [row["reason"] for row in NodeRebootRecord.expected(update_home)]
    assert reasons == ["reboot", "shutdown"]


def test_restarting_the_web_on_a_secondary_says_where_the_web_ui_is_now(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """From 0.9.11 only the primary serves the web UI: the update's web restart says so, once."""
    monkeypatch.setattr(AdminUpdatePowerActions, "SERVICE_RESTART", lambda unit: (True, "ok"))
    monkeypatch.setattr(
        NodeSettings, "primary_name", classmethod(lambda cls, timeout=2: "node-7c1e0c7a")
    )
    assert "primary" not in _run("update.restart", {"which": "web"})["summary"]
    NodeSettings.set_pinned_primary("7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001")
    summary = _run("update.restart", {"which": "web"})["summary"]
    assert summary.count("This node is not the primary") == 1 and "node-7c1e0c7a" in summary
    assert "primary" not in _run("update.restart", {"which": "server"})["summary"]


def test_failed_stash_keeps_the_previous_rollback_backup_intact(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A copy that dies midway must not truncate the backup that `update.rollback` restores."""
    import dreamference.admin.update_power_actions as module

    binary = update_home / "bin" / "ragon"
    binary.parent.mkdir()
    binary.write_bytes(b"release-one")
    assert AdminUpdatePowerActions._stash_current_binary(binary, "1") is not None
    backup = binary.with_name(".ragon.rollback")
    assert backup.read_bytes() == b"release-one"

    binary.write_bytes(b"release-two")
    real_copy = module.shutil.copy2

    def dying_copy(src: Any, dst: Any, **kwargs: Any) -> Any:
        Path(dst).write_bytes(b"rele")  # partial write, then the disk fills
        raise OSError("no space left")

    monkeypatch.setattr(module.shutil, "copy2", dying_copy)
    assert AdminUpdatePowerActions._stash_current_binary(binary, "2") is None
    monkeypatch.setattr(module.shutil, "copy2", real_copy)
    assert backup.read_bytes() == b"release-one"
    assert not list(binary.parent.glob(".ragon.rollback*.tmp"))


# ---- rows 10 and 12 of the fake-tests audit: what the stubs above hid -------------------------------


@pytest.mark.skipif(sys.platform == "win32", reason="shell stand-ins for the installed programs")
def test_update_rollback_restores_the_programs_beside_ragon_not_only_ragon(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`ragon update` replaces `codex-code-mode-host` and its siblings too; a rollback puts all of them back."""
    bin_dir = update_home / "bin"
    bin_dir.mkdir()
    ragon = bin_dir / "ragon"
    host = bin_dir / "codex-code-mode-host"
    for path, version in ((ragon, "0.9.10"), (host, "0.9.10")):
        path.write_text(f"#!/bin/sh\necho '{path.name} {version}'\n")
        path.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(ragon))
    )

    def update_everything(_binary: str) -> tuple[bool, str]:
        for path in (ragon, host):
            path.write_text(f"#!/bin/sh\necho '{path.name} 0.9.11'\n")
        return True, "Updated to 0.9.11."

    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", update_everything)
    assert _run("update.run", {})["ok"] is True
    assert "0.9.11" in host.read_text() and "0.9.11" in ragon.read_text()

    rolled = _run("update.rollback", {"nodes": [LOCAL_NODE]})
    assert rolled["ok"] is True, rolled
    assert "0.9.10" in ragon.read_text()
    assert "0.9.10" in host.read_text(), "codex-code-mode-host stayed on the newer release"
    assert host.stat().st_mode & 0o111


@pytest.mark.skipif(sys.platform == "win32", reason="shell stand-ins for the installed programs")
def test_update_rollback_fails_when_a_stashed_sibling_is_gone(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    bin_dir = update_home / "bin"
    bin_dir.mkdir()
    ragon, host = bin_dir / "ragon", bin_dir / "codex-code-mode-host"
    for path in (ragon, host):
        path.write_text("#!/bin/sh\necho old\n")
        path.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(ragon))
    )

    def update_everything(_binary: str) -> tuple[bool, str]:
        for path in (ragon, host):
            path.write_text("#!/bin/sh\necho new\n")
        return True, "ok"

    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", update_everything)
    assert _run("update.run", {})["ok"] is True
    (bin_dir / ".codex-code-mode-host.rollback").unlink()
    rolled = _run("update.rollback", {"nodes": [LOCAL_NODE]})
    assert rolled["ok"] is False and "codex-code-mode-host" in rolled["summary"]


@pytest.mark.skipif(sys.platform == "win32", reason="shell stand-ins for the installed programs")
def test_a_rollback_that_restores_ragon_but_not_a_sibling_says_programs_changed(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Bug #2853: the node the rollback stops on has already had one program put back."""
    bin_dir = update_home / "bin"
    bin_dir.mkdir()
    ragon, host = bin_dir / "ragon", bin_dir / "codex-code-mode-host"
    for path in (ragon, host):
        path.write_text("#!/bin/sh\necho old\n")
        path.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(ragon))
    )

    def update_everything(_binary: str) -> tuple[bool, str]:
        for path in (ragon, host):
            path.write_text("#!/bin/sh\necho new\n")
        return True, "ok"

    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", update_everything)
    assert _run("update.run", {})["ok"] is True
    (bin_dir / ".codex-code-mode-host.rollback").unlink()
    rolled = AdminUpdatePowerActions.update_rollback({"nodes": [LOCAL_NODE]})
    assert rolled["ok"] is False and "codex-code-mode-host" in rolled["summary"]
    assert "echo old" in ragon.read_text() and "echo new" in host.read_text()
    assert rolled["fields"]["stoppedOn"] == LOCAL_NODE
    assert rolled["fields"]["changed"] is True


class _FakeMember:
    """The member node's Admin API as `NodeApiRoute.send` sees it: 202 + Operation, then the operation's states."""

    def __init__(self, states: list[dict[str, Any]]) -> None:
        self.states = states
        self.calls: list[tuple[str, str]] = []

    def send(
        self,
        _held: dict[str, str],
        method: str,
        path: str,
        body: bytes | None,
        _extra: dict[str, str],
        timeout: float | None = None,
    ) -> tuple[int, bytes]:
        del body, timeout
        self.calls.append((method, path))
        base = f"/api/admin/v1/nodes/{MEMBER_NODE}"
        if method == "POST":
            assert path == f"{base}/updates:run", path
            return 202, json.dumps({"id": "job-1", "state": "queued"}).encode()
        assert method == "GET" and path == f"{base}/operations/job-1", (method, path)
        step = self.states.pop(0)
        return 200, json.dumps({"id": "job-1", **step}).encode()


def _member(monkeypatch: pytest.MonkeyPatch, states: list[dict[str, Any]]) -> _FakeMember:
    from dreamference.node.node_api_route import NodeApiRoute

    fake = _FakeMember(states)
    monkeypatch.setattr(
        NodeApiRoute, "credential", classmethod(lambda _c, _n: {"url": "https://x"})
    )
    monkeypatch.setattr(NodeApiRoute, "send", classmethod(lambda _c, *a, **k: fake.send(*a, **k)))
    monkeypatch.setattr(AdminUpdatePowerActions, "OPERATION_POLL_S", 0.0)
    return fake


def test_update_roll_waits_for_the_members_operation_to_succeed(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ran: list[str] = []
    monkeypatch.setattr(
        AdminUpdatePowerActions, "UPDATE_RUNNER", lambda _b: (ran.append("local") or True, "ok")
    )
    fake = _member(
        monkeypatch,
        [{"state": "running"}, {"state": "succeeded", "result": {"version": "0.9.11"}}],
    )
    rolled = _run("update.roll", {"nodes": [LOCAL_NODE, MEMBER_NODE]})
    assert rolled["ok"] is True, rolled
    assert [c[0] for c in fake.calls] == ["POST", "GET", "GET"]
    assert rolled["fields"]["items"][0]["version"] == "0.9.11"
    assert ran == ["local"], "the primary is updated last, after the member finished"


def test_update_roll_stops_and_leaves_the_primary_when_a_member_update_fails_after_the_202(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ran: list[str] = []
    monkeypatch.setattr(
        AdminUpdatePowerActions, "UPDATE_RUNNER", lambda _b: (ran.append("local") or True, "ok")
    )
    _member(
        monkeypatch,
        [{"state": "running"}, {"state": "failed", "error": {"message": "ragon update exited 1"}}],
    )
    rolled = _run("update.roll", {"nodes": [LOCAL_NODE, MEMBER_NODE]})
    assert rolled["ok"] is False, rolled
    assert f"stopped on {MEMBER_NODE}" in rolled["summary"]
    assert "ragon update exited 1" in rolled["summary"]
    assert ran == [], "the primary was updated onto a broken fleet"


def test_update_roll_gives_up_when_a_member_operation_never_ends(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _member(monkeypatch, [{"state": "running"}] * 50)
    monkeypatch.setattr(AdminUpdatePowerActions, "OPERATION_TIMEOUT_S", 0.0)
    rolled = _run("update.roll", {"nodes": [MEMBER_NODE]})
    assert rolled["ok"] is False and "did not finish" in rolled["summary"]


@pytest.mark.skipif(sys.platform == "win32", reason="shell stand-in for ragon")
def test_update_run_really_runs_ragon_update_and_reports_its_exit(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """No UPDATE_RUNNER stub: the real subprocess call, with a `ragon` that only answers to `update`."""
    ragon = update_home / "ragon"
    ragon.write_text(
        "#!/bin/sh\n"
        'if [ "$1" = update ]; then echo "updated"; exit 0; fi\n'
        'if [ "$1" = --version ]; then echo "ragon 0.9.10"; exit 0; fi\n'
        'echo "unknown $1"; exit 2\n'
    )
    ragon.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(ragon))
    )
    done = _run("update.run", {})
    assert done["ok"] is True and done["summary"] == "updated"
    ragon.write_text('#!/bin/sh\necho "boom"; exit 1\n')
    failed = _run("update.run", {})
    assert failed["ok"] is False and failed["summary"] == "boom"


@pytest.mark.parametrize("update_ok", [True, False])
def test_an_update_that_changes_nothing_keeps_the_older_rollback_backup(
    update_home: Path, monkeypatch: pytest.MonkeyPatch, update_ok: bool
) -> None:
    """A second `update.run` (already current, or failed) must not overwrite the 0.9.10 backup."""

    def script(version: str) -> str:
        return (
            f"@echo ragon {version}\r\n"
            if sys.platform == "win32"
            else (f"#!/bin/sh\necho 'ragon {version}'\n")
        )

    fake_bin = update_home / ("ragon.cmd" if sys.platform == "win32" else "ragon")
    fake_bin.write_text(script("0.9.10"))
    fake_bin.chmod(0o755)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(fake_bin))
    )

    def first(binary: str) -> tuple[bool, str]:
        Path(binary).write_text(script("0.9.11"))
        return True, "Updated to 0.9.11."

    monkeypatch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", first)
    assert _run("update.run", {})["fields"]["version"] == "0.9.11"

    monkeypatch.setattr(
        AdminUpdatePowerActions,
        "UPDATE_RUNNER",
        lambda _binary: (update_ok, "Already current." if update_ok else "offline"),
    )
    again = _run("update.run", {})
    assert again["ok"] is update_ok

    rolled = _run("update.rollback", {"nodes": [LOCAL_NODE]})
    assert rolled["ok"] is True
    assert rolled["fields"]["items"][0]["version"] == "0.9.10"
    assert "0.9.10" in fake_bin.read_text()
    assert not list(fake_bin.parent.glob(".ragon*.keep"))


FAILED_UPDATE_JOBS = [
    ("update.run", {}),
    ("update.roll", {"nodes": [LOCAL_NODE, MEMBER_NODE]}),
    ("update.rollback", {"nodes": [LOCAL_NODE, MEMBER_NODE]}),
]
# Nothing registers these as secrets, so `AdminJobs.scrub` cannot know them.
PRIVATE_ERROR = "could not write /home/user/.ragon/key on box-7.internal: pin QZ-4711"


def _failed_job(
    monkeypatch: pytest.MonkeyPatch, action: str, inputs: dict[str, Any]
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Runs one queued job to its failed end; its stored record and the record as it is shown."""
    monkeypatch.setattr(AdminRunner, "platform_name", classmethod(lambda _cls: "linux"))
    monkeypatch.setattr(AdminRunner, "airgap_level", classmethod(lambda _cls: "off"))
    job = AdminJobs.create(LOCAL_NODE, action, inputs, {"id": "u1", "username": "ana"})["id"]
    assert AdminRunner.execute_job(job) == 1
    stored = AdminJobs.read(job)
    assert stored is not None and stored["state"] == "failed"
    return stored, AdminJobs.present(stored)


def _tells_nothing_private(record: dict[str, Any]) -> None:
    text = json.dumps(record)
    for part in (PRIVATE_ERROR, "/home/user", "box-7.internal", "QZ-4711"):
        assert part not in text


@pytest.mark.parametrize("changed", [True, False])
@pytest.mark.parametrize(("action", "inputs"), FAILED_UPDATE_JOBS)
def test_a_failed_update_job_keeps_only_whether_it_changed_a_node(
    update_home: Path,
    monkeypatch: pytest.MonkeyPatch,
    action: str,
    inputs: dict[str, Any],
    changed: bool,
) -> None:
    """Bug #4417: `changed` reaches the stored and the shown record, and nothing else does."""
    del update_home
    ran: list[str] = []

    def half_done(_inputs: Any) -> dict[str, Any]:
        ran.append(action)
        return {
            "ok": False,
            "summary": f"Stopped: {PRIVATE_ERROR}",
            "error": PRIVATE_ERROR,
            "fields": {
                "changed": changed,
                "items": [{"id": MEMBER_NODE, "ok": False, "summary": PRIVATE_ERROR}],
                "stoppedOn": MEMBER_NODE,
                "host": "box-7.internal",
                "version": "0.9.10",
            },
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, action, half_done)
    stored, shown = _failed_job(monkeypatch, action, inputs)
    assert ran == [action], "the job was refused before its handler ran"
    for record in (stored, shown):
        assert set(record["result"]) == {"ok", "summary", "fields"}
        assert record["result"]["ok"] is False
        assert record["result"]["fields"] == {"changed": changed}
        assert record["result"]["fields"]["changed"] is changed
        _tells_nothing_private(record)


@pytest.mark.parametrize(
    "fields",
    [
        None,
        "changed",
        [["changed", True]],
        {},
        {"stoppedOn": MEMBER_NODE},
        *({"changed": odd} for odd in (None, 1, 0, "true", PRIVATE_ERROR, [True], {"a": True})),
    ],
)
@pytest.mark.parametrize(("action", "inputs"), FAILED_UPDATE_JOBS)
def test_a_failed_update_job_leaves_out_a_changed_that_is_no_boolean(
    update_home: Path,
    monkeypatch: pytest.MonkeyPatch,
    action: str,
    inputs: dict[str, Any],
    fields: Any,
) -> None:
    del update_home
    ran: list[str] = []

    def malformed(_inputs: Any) -> dict[str, Any]:
        ran.append(action)
        return {"ok": False, "summary": PRIVATE_ERROR, "fields": fields}

    monkeypatch.setitem(AdminRunner.HANDLERS, action, malformed)
    stored, shown = _failed_job(monkeypatch, action, inputs)
    assert ran == [action], "the job was refused before its handler ran"
    for record in (stored, shown):
        assert set(record["result"]) == {"ok", "summary"}
        _tells_nothing_private(record)


@pytest.mark.parametrize(
    ("action", "local"), [("update.roll", "UPDATE_RUNNER"), ("update.rollback", "_own_rollback")]
)
def test_a_members_error_text_stays_out_of_the_failed_job_of_the_real_handler(
    update_home: Path, monkeypatch: pytest.MonkeyPatch, action: str, local: str
) -> None:
    """The handler itself puts a member's words in its rows; one node was changed before it."""
    del update_home
    other = "33333333-3333-4333-8333-333333333333"
    monkeypatch.setattr(
        AdminLocalReads, "known_node_ids", staticmethod(lambda: [LOCAL_NODE, other, MEMBER_NODE])
    )
    asked: list[str] = []

    def member(node: str, _path: str, _payload: dict[str, Any]) -> dict[str, Any]:
        asked.append(node)
        if len(asked) == 1:
            return {"ok": True, "summary": "ok", "fields": {"version": "0.9.10", "changed": True}}
        return {"ok": False, "summary": PRIVATE_ERROR}

    def never(*_args: Any) -> Any:
        raise AssertionError("the primary was changed after a member failed")

    monkeypatch.setattr(AdminUpdatePowerActions, "REMOTE_NODE_CALL", member)
    monkeypatch.setattr(AdminUpdatePowerActions, local, never)
    stored, shown = _failed_job(monkeypatch, action, {"nodes": [other, MEMBER_NODE]})
    assert sorted(asked) == [MEMBER_NODE, other]
    for record in (stored, shown):
        assert record["result"]["fields"] == {"changed": True}
        _tells_nothing_private(record)


def test_a_failed_queued_job_of_another_action_still_drops_its_fields(
    update_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    del update_home
    monkeypatch.setitem(
        AdminRunner.HANDLERS,
        "services.restart",
        lambda _i: {"ok": False, "fields": {"changed": True, "x": 1}},
    )
    assert "fields" not in AdminRunner._run_queued_action("services.restart", {})
