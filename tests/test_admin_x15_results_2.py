"""Structured Report result functions for audit, remote, matrix, night and monitor reads (X15-2)."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.accounts.accounts_admin import AccountsAdmin
from dreamference.admin.result_adapters import AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.chat.matrix_homeserver import MatrixHomeserver
from dreamference.cli.monitor_command import MonitorCommand
from dreamference.night_shift import NightShiftAutomations, NightShiftQueue, NightShiftScheduler
from dreamference.night_shift.night_shift_admin import NightShiftAdmin
from dreamference.remote.remote_access import RemoteAccess
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.remote.remote_tunnel import RemoteTunnel
from dreamference.vllm_server.model_gate import ModelGate


def _seed_home(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Path:
    home = tmp_path / "home"
    (home / ".config" / "dreamference").mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    return home


def _stub_remote_healthy(monkeypatch: pytest.MonkeyPatch) -> None:
    record = {
        "dns_name": "relay.example.invalid",
        "overlay_name": "primary-box",
        "overlay_domain": "ragon.internal",
    }
    peers = [
        {
            "id": "peer-1",
            "name": "laptop",
            "dns_label": "laptop.ragon.internal",
            "connected": True,
            "last_seen": "now",
            "os": "linux",
        }
    ]
    monkeypatch.setattr(RemoteSettings, "read", classmethod(lambda _cls: record))
    monkeypatch.setattr(
        RemoteSettings,
        "read_private",
        classmethod(lambda _cls, name: "tok" if name == "admin-token" else None),
    )
    monkeypatch.setattr(
        RemoteBox,
        "unit_states",
        classmethod(lambda _cls, *_a, **_kw: {"haproxy": "active", "relay": "active"}),
    )
    monkeypatch.setattr(
        RemoteBox,
        "check_public_port",
        classmethod(lambda _cls, *_a, **_kw: {"own": "verified", "other": "closed"}),
    )
    monkeypatch.setattr(
        RemoteCertificateAuthority, "ca_certificate", classmethod(lambda _cls: "ca")
    )
    monkeypatch.setattr(RemoteCertificateAuthority, "expiry", classmethod(lambda _cls, _p: None))
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda _cls: "active"))
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda _cls: True))
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda _cls, _d, _t: list(peers)))
    monkeypatch.setattr(RemoteAccess, "squatter_lines", classmethod(lambda _cls, _p, _r: []))


def test_node_user_log_parses_account_audit_journal_rows(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """1/8 `node.user.log`: structured account audit rows while CLI `node user log` stays intact."""
    sample = (
        "2026-12-17T10:00:00+0000 node-a ragon-accounts-audit[99]: "
        "user=alice event=signin client=web result=ok\n"
    )
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda *_a, **_kw: SimpleNamespace(returncode=0, stdout=sample, stderr=""),
    )
    out = AdminRunner.run(
        {"action": "node.user.log", "inputs": {"days": 7}},
        platform="linux",
        airgapped=False,
    )
    assert out["ok"] is True
    assert out["log"] == []
    assert out["fields"]["days"] == 7
    assert out["fields"]["items"][0]["user"] == "alice"
    adapted = AdminResultAdapters.adapt(
        "Report", out, AdminResultAdapters.Context(action="node.user.log")
    )
    assert adapted["items"][0]["id"] == "audit-0"

    assert AccountsAdmin._log() == 0
    assert "user=alice" in capsys.readouterr().out


def test_remote_status_returns_structured_overlay_health(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """2/8 `remote.status`: structured remote box/overlay status; CLI `remote status` unchanged."""
    _seed_home(monkeypatch, tmp_path)
    unconfigured = AdminRunner.run(
        {"action": "remote.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert unconfigured["ok"] is True
    assert unconfigured["fields"]["configured"] is False

    _stub_remote_healthy(monkeypatch)
    status_out = AdminRunner.run(
        {"action": "remote.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert status_out["ok"] is True
    assert status_out["log"] == []
    assert status_out["fields"]["healthy"] is True
    assert status_out["fields"]["connectedPeers"] == 1
    adapted = AdminResultAdapters.adapt(
        "Report", status_out, AdminResultAdapters.Context(action="remote.status")
    )
    assert [row["id"] for row in adapted["items"]] == [
        "box",
        "public-port",
        "certificates",
        "overlay",
        "peers",
    ]

    assert RemoteAccess.status() == 0
    assert "Box:" in capsys.readouterr().out


def test_remote_peers_returns_structured_peer_items(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """3/8 `remote.peers`: structured enrolled peers list; CLI `remote peers` text unchanged."""
    _seed_home(monkeypatch, tmp_path)
    _stub_remote_healthy(monkeypatch)
    peers_out = AdminRunner.run(
        {"action": "remote.peers", "inputs": {}}, platform="linux", airgapped=False
    )
    assert peers_out["ok"] is True
    assert peers_out["log"] == []
    assert peers_out["fields"]["items"] == [
        {
            "id": "peer-1",
            "name": "laptop",
            "dnsLabel": "laptop.ragon.internal",
            "connected": True,
            "lastSeen": "now",
            "os": "linux",
        }
    ]
    adapted = AdminResultAdapters.adapt(
        "Report", peers_out, AdminResultAdapters.Context(action="remote.peers")
    )
    assert adapted["items"][0]["id"] == "peer-1"

    assert RemoteAccess.peers() == 0
    assert "laptop.ragon.internal" in capsys.readouterr().out


@pytest.mark.parametrize("action", ["remote.status", "remote.peers"])
@pytest.mark.parametrize("text", ["{", "{}", "[]"])
def test_remote_reports_say_a_remote_json_that_cannot_be_read(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, action: str, text: str
) -> None:
    """Tracker #3974: "Remote access is not set up." beside a remote.json that is there."""
    _seed_home(monkeypatch, tmp_path)
    request = {"action": action, "inputs": {}}
    absent = AdminRunner.run(request, platform="linux", airgapped=False)
    assert absent["ok"] is True and absent["fields"]["configured"] is False
    RemoteSettings.write_private("remote.json", text)
    out = AdminRunner.run(request, platform="linux", airgapped=False)
    assert out["ok"] is False
    assert "remote.json cannot be read" in out["summary"]
    _stub_remote_healthy(monkeypatch)
    valid = AdminRunner.run(request, platform="linux", airgapped=False)
    assert valid["ok"] is True and "cannot be read" not in str(valid)


def test_matrix_status_returns_structured_homeserver_and_allowed_users(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """4/8 `matrix.status`: structured homeserver state and allowed users; CLI text unchanged."""
    monkeypatch.setattr(
        MatrixHomeserver,
        "_load",
        classmethod(
            lambda _cls, name: (
                {"server_name": "box.ts.net", "push": False}
                if name == "matrix-admin.json"
                else {"user_id": "@ragon:box.ts.net", "allowed": ["@alice:box.ts.net"]}
            )
        ),
    )
    monkeypatch.setattr(MatrixHomeserver, "container_running", classmethod(lambda _cls: True))
    monkeypatch.setattr(MatrixHomeserver, "overlay_name", classmethod(lambda _cls: None))
    monkeypatch.setattr(MatrixHomeserver, "tailscale_name", classmethod(lambda _cls: "box.ts.net"))

    out = AdminRunner.run(
        {"action": "matrix.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert out["ok"] is True
    assert out["log"] == []
    assert out["fields"]["configured"] is True
    assert out["fields"]["running"] is True
    assert out["fields"]["allowed"] == ["@alice:box.ts.net"]
    adapted = AdminResultAdapters.adapt(
        "Report", out, AdminResultAdapters.Context(action="matrix.status")
    )
    assert [row["id"] for row in adapted["items"]] == [
        "homeserver",
        "allowed:@alice:box.ts.net",
    ]

    assert MatrixHomeserver.status() == 0
    assert "Server name: box.ts.net" in capsys.readouterr().out


def test_night_status_returns_structured_schedule_and_queue(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """5/8 `night.status`: structured Night Shift schedule, queued/finished tasks, and items."""
    _seed_home(monkeypatch, tmp_path)
    night_dir = tmp_path / "night"
    night_dir.mkdir()
    sample_tasks: list[dict[str, Any]] = [
        {"id": "t-1", "status": "pending", "task": "run tests"},
        {"id": "t-2", "status": "done", "task": "lint repo", "decision": "taken"},
    ]
    monkeypatch.setattr(NightShiftQueue, "night_dir", classmethod(lambda _cls: night_dir))
    monkeypatch.setattr(NightShiftQueue, "tasks", classmethod(lambda _cls, _d: sample_tasks))
    monkeypatch.setattr(NightShiftAdmin, "ordered", classmethod(lambda _cls, _t: [sample_tasks[0]]))
    monkeypatch.setattr(NightShiftAdmin, "reports", classmethod(lambda _cls, _d: ["2026-12-17.md"]))
    monkeypatch.setattr(NightShiftScheduler, "is_enabled", classmethod(lambda _cls: True))
    monkeypatch.setattr(
        NightShiftScheduler, "configured_window", classmethod(lambda _cls: "22:00-07:00")
    )
    monkeypatch.setattr(ModelGate, "paused_until", classmethod(lambda _cls: None))

    status_out = AdminRunner.run(
        {"action": "night.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert status_out["ok"] is True
    assert status_out["log"] == []
    assert status_out["fields"]["enabled"] is True
    assert status_out["fields"]["window"] == "22:00-07:00"
    assert status_out["fields"]["queue"] == [
        {"id": "t-1", "status": "pending", "text": "run tests"}
    ]
    adapted = AdminResultAdapters.adapt(
        "Report", status_out, AdminResultAdapters.Context(action="night.status")
    )
    assert [row["id"] for row in adapted["items"]] == ["schedule", "t-1"]


def test_night_every_list_returns_structured_templates(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """6/8 `night.every.list`: structured recurring Night Shift task templates."""
    _seed_home(monkeypatch, tmp_path)
    night_dir = tmp_path / "night"
    night_dir.mkdir()
    monkeypatch.setattr(NightShiftQueue, "night_dir", classmethod(lambda _cls: night_dir))
    monkeypatch.setattr(NightShiftScheduler, "_uses_automations", classmethod(lambda _cls: True))
    monkeypatch.setattr(
        NightShiftAutomations,
        "list_templates",
        classmethod(
            lambda _cls, _h: [{"id": "rep-1", "task": "nightly check", "cadence": "daily"}]
        ),
    )
    every_out = AdminRunner.run(
        {"action": "night.every.list", "inputs": {}}, platform="linux", airgapped=False
    )
    assert every_out["ok"] is True
    assert every_out["log"] == []
    assert every_out["fields"]["items"][0]["id"] == "rep-1"
    adapted = AdminResultAdapters.adapt(
        "Report", every_out, AdminResultAdapters.Context(action="night.every.list")
    )
    assert adapted["items"][0]["id"] == "rep-1"


def test_monitor_status_returns_structured_check_items(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """7/8 `monitor.status`: structured health checks from `ragon-node-monitor status --json`."""
    monkeypatch.setattr(
        MonitorCommand, "executable", classmethod(lambda _cls: "/usr/bin/ragon-node-monitor")
    )
    body = json.dumps(
        {
            "state": "ok",
            "items": [
                {"name": "engine_health", "state": "ok", "summary": "serving"},
                {"name": "disk_space", "state": "ok", "summary": "80% free"},
            ],
        }
    )
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda *_a, **_kw: SimpleNamespace(returncode=0, stdout=body, stderr=""),
    )

    status_out = AdminRunner.run(
        {"action": "monitor.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert status_out["ok"] is True
    assert status_out["log"] == []
    assert status_out["fields"]["state"] == "ok"
    adapted = AdminResultAdapters.adapt(
        "Report", status_out, AdminResultAdapters.Context(action="monitor.status")
    )
    assert [row["id"] for row in adapted["items"]] == ["engine_health", "disk_space"]


def test_monitor_history_returns_structured_samples(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """8/8 `monitor.history`: structured state samples while CLI `monitor history` stays intact."""
    monkeypatch.setattr(
        MonitorCommand, "executable", classmethod(lambda _cls: "/usr/bin/ragon-node-monitor")
    )
    sample = "1700000000 engine_health ok\n1700000060 engine_health degraded\n"
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda *_a, **_kw: SimpleNamespace(returncode=0, stdout=sample, stderr=""),
    )
    hist_out = AdminRunner.run(
        {
            "action": "monitor.history",
            "inputs": {"window": "1h", "item": "engine_health"},
        },
        platform="linux",
        airgapped=False,
        lists={"monitor.items": ["engine_health"]},
    )
    assert hist_out["ok"] is True
    assert hist_out["log"] == []
    assert [row["state"] for row in hist_out["fields"]["items"]] == ["ok", "degraded"]
    adapted = AdminResultAdapters.adapt(
        "Report", hist_out, AdminResultAdapters.Context(action="monitor.history")
    )
    assert len(adapted["items"]) == 2

    assert MonitorCommand.forward(["history", "--window", "1h"]) == 0
    assert "1700000000 engine_health ok" in capsys.readouterr().out
