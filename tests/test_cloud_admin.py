"""Tests for `ragon-admin cloud` actions, CLI dispatch and Docker gate cloud mounts (row 7)."""

import asyncio
import importlib
import json
import os
import plistlib
import stat
import sys

import pytest

from dreamference.admin import cloud_actions
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.vllm_server import model_gate
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_cloud import CloudTasks


@pytest.fixture(autouse=True)
def missing(monkeypatch):
    """What this machine lacks for cloud tasks; the real trial is tests/test_cloud_task_real.py."""
    found = []
    monkeypatch.setattr(cloud_actions.cloud_task_check, "problems", lambda _state: list(found))
    return found


REPO = "https://forge.example/acme/app.git"


def test_cloud_actions_imports_without_pwd(monkeypatch):
    monkeypatch.setitem(sys.modules, "pwd", None)
    importlib.reload(cloud_actions)


def test_cloud_on_off_status_and_gate_mounts(tmp_path, monkeypatch):
    gate_dir = tmp_path / "model-gate"
    monkeypatch.setattr(model_gate, "GATE_DIR", gate_dir)

    assert ModelGate.cloud_mounts() == []
    code, status_off = cloud_actions.cloud_status()
    assert code == 0 and status_off["enabled"] is False

    code, turned_on = cloud_actions.set_cloud_enabled(True)
    assert code == 0 and turned_on["enabled"] is True
    if sys.platform != "win32":  # Windows has no POSIX mode bits.
        assert stat.S_IMODE((gate_dir / mgc.CLOUD_FILE).stat().st_mode) == 0o600
        assert stat.S_IMODE((gate_dir / mgc.STORE_DIR).stat().st_mode) == 0o700
        assert stat.S_IMODE((gate_dir / mgc.SPOOL_DIR).stat().st_mode) == 0o700

    cmd = ModelGate.run_command(8000, "lmsysorg/sglang@sha256:abc")
    assert f"{gate_dir}:/ragon-gate:ro" in cmd
    assert f"{gate_dir / mgc.STORE_DIR}:/ragon-gate/{mgc.STORE_DIR}:rw" in cmd
    assert f"{gate_dir / mgc.SPOOL_DIR}:/ragon-gate/{mgc.SPOOL_DIR}:rw" in cmd

    # With cloud-store/ present, mutable state and notices live inside cloud-store/.
    tasks = CloudTasks(str(gate_dir))
    env_id = tasks.add_environment("acme", REPO)
    assert env_id is not None
    assert (gate_dir / mgc.STORE_DIR / mgc.STATE_FILE).is_file()
    tasks.record_notice(
        {"id": "task_1", "node_id": "sec-1", "status": "completed", "environment_label": "acme"},
        1000.0,
    )
    assert (gate_dir / mgc.STORE_DIR / mgc.NOTICES_FILE).is_file()

    code, turned_off = cloud_actions.set_cloud_enabled(False)
    assert code == 0 and turned_off["enabled"] is False
    assert ModelGate.cloud_mounts() == []


def test_environment_add_list_remove_and_active_task_guard(tmp_path):
    gate_dir = tmp_path / "gate"
    assert cloud_actions.set_cloud_enabled(True, gate_dir)[0] == 0

    bad_code, _ = cloud_actions.environment_add("bad", "/etc/passwd", state_dir=gate_dir)
    assert bad_code == 1

    code, added = cloud_actions.environment_add("acme", REPO, "pytest -q", state_dir=gate_dir)
    assert code == 0
    env_id = added["id"]

    code, listed = cloud_actions.environment_list(gate_dir)
    assert code == 0 and len(listed["environments"]) == 1
    assert listed["environments"][0]["has_setup"] is True

    # An environment with a pending or running task cannot be removed.
    tasks = CloudTasks(str(gate_dir))
    create_payload = json.dumps(
        {
            "new_task": {"environment_id": env_id, "branch": "main", "qa_mode": False},
            "input_items": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [{"content_type": "text", "text": "fix"}],
                }
            ],
        }
    ).encode()
    task_id = tasks.answer("alice", "POST", "wham/tasks", {}, create_payload)[1]["id"]
    assert cloud_actions.environment_remove(env_id, gate_dir)[0] == 1

    # Once the task finishes (failed when no node takes it), removal succeeds.
    async def no_node(_user):
        return None

    async def no_launch(_node, _job):
        return False

    asyncio.run(tasks.dispatch("alice", task_id, no_node, no_launch))
    assert cloud_actions.environment_remove(env_id, gate_dir)[0] == 0
    assert cloud_actions.environment_list(gate_dir)[1]["environments"] == []


def _record_systemctl(monkeypatch, tmp_path, codes=None):
    calls = []

    def run(argv):
        calls.append(argv)
        word = argv[1] if argv[0] == "launchctl" else argv[2]
        return (codes or {}).get(word, 0)

    monkeypatch.setattr(cloud_actions.ConsumerTimer, "run", staticmethod(run))
    monkeypatch.setattr(cloud_actions.ConsumerTimer, "unit_dir", classmethod(lambda cls: tmp_path))
    # On a Mac `switch` defaults to the launchd agent: keep its plist out of ~/Library too.
    agent = tmp_path.parent / "agents" / f"{cloud_actions.CONSUMER_AGENT}.plist"
    monkeypatch.setattr(cloud_actions.ConsumerTimer, "agent_path", classmethod(lambda cls: agent))
    return calls


def test_cloud_on_starts_the_consumer_timer_and_off_removes_it(tmp_path, monkeypatch):
    units = tmp_path / "units"
    calls = _record_systemctl(monkeypatch, units)
    assert cloud_actions.ConsumerTimer.switch(True, "linux") == "on"
    service = (units / cloud_actions.CONSUMER_SERVICE).read_text()
    timer = (units / cloud_actions.CONSUMER_TIMER).read_text()
    assert "ExecStart=%h/.local/bin/ragon-admin cloud tick --json" in service
    assert "Type=oneshot" in service and "OnUnitActiveSec=15s" in timer
    assert calls[-1] == ["systemctl", "--user", "enable", "--now", cloud_actions.CONSUMER_TIMER]
    assert cloud_actions.ConsumerTimer.switch(False, "linux") == "off"
    assert not list(units.iterdir())
    assert ["systemctl", "--user", "disable", "--now", cloud_actions.CONSUMER_TIMER] in calls
    calls.clear()
    assert cloud_actions.ConsumerTimer.switch(True, "win32") == "manual" and calls == []
    _record_systemctl(monkeypatch, units, {"enable": 1})
    assert cloud_actions.ConsumerTimer.switch(True, "linux") == "failed"


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="a launchd agent is a macOS service; the switch asks for the user id Windows lacks",
)
def test_cloud_on_on_a_mac_loads_a_launchd_agent_that_ticks(tmp_path, monkeypatch):
    calls = _record_systemctl(monkeypatch, tmp_path / "units")
    agent = tmp_path / "LaunchAgents" / "ai.ragon.cloud-consumer.plist"
    monkeypatch.setattr(cloud_actions.ConsumerTimer, "agent_path", classmethod(lambda cls: agent))
    assert cloud_actions.ConsumerTimer.switch(True, "darwin") == "on"
    loaded = plistlib.loads(agent.read_bytes())
    assert loaded["ProgramArguments"][1:] == ["cloud", "tick", "--json"]
    assert loaded["StartInterval"] == 15 and loaded["Label"] == "ai.ragon.cloud-consumer"
    assert calls[-1][:2] == ["launchctl", "bootstrap"] and calls[-1][-1] == str(agent)
    assert cloud_actions.ConsumerTimer.switch(False, "darwin") == "off" and not agent.exists()
    assert calls[-1][:2] == ["launchctl", "bootout"]
    _record_systemctl(monkeypatch, tmp_path / "units", {"bootstrap": 1})
    monkeypatch.setattr(cloud_actions.ConsumerTimer, "agent_path", classmethod(lambda cls: agent))
    assert cloud_actions.ConsumerTimer.switch(True, "darwin") == "failed"


def test_cli_cloud_on_reports_a_timer_that_did_not_start(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    monkeypatch.setattr(
        cloud_actions.ConsumerTimer, "switch", classmethod(lambda cls, on: "failed")
    )
    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(["cloud", "on", "--json"])
    doc = json.loads(capsys.readouterr().out)
    assert exc.value.code == 1 and doc["ok"] is False and doc["consumer_timer"] == "failed"
    assert doc["enabled"] is False and "stay off" in doc["error"]
    assert cloud_actions.cloud_status()[1]["enabled"] is False


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="cloud tasks run on Linux")
def test_cli_cloud_on_refuses_and_names_what_is_missing(tmp_path, monkeypatch, capsys, missing):
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    calls = _record_systemctl(monkeypatch, tmp_path / "units")
    missing.append("Not installed: podman. Install podman.")
    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(["cloud", "on", "--json"])
    doc = json.loads(capsys.readouterr().out)
    assert exc.value.code == 1 and doc["ok"] is False and doc["missing"] == missing
    assert missing[0] in doc["error"]
    assert calls == [] and not (tmp_path / "gate").exists()  # nothing was switched
    status = cloud_actions.cloud_status()[1]
    assert status["enabled"] is False and status["missing"] is None  # off: it does not look
    cloud_actions.set_cloud_enabled(True)
    assert cloud_actions.cloud_status()[1]["missing"] == missing
    missing.clear()
    assert cloud_actions.turn_on()[0] == 0 and cloud_actions.cloud_status()[1]["missing"] == []


def test_cli_controller_cloud_commands_and_symlink_refusal(tmp_path, monkeypatch, capsys):
    gate_dir = tmp_path / "cli-gate"
    monkeypatch.setattr(model_gate, "GATE_DIR", gate_dir)
    _record_systemctl(monkeypatch, tmp_path / "units")

    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(["cloud", "on", "--json"])
    assert exc.value.code == 0
    assert json.loads(capsys.readouterr().out)["enabled"] is True

    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(
            ["cloud", "environments", "add", "my-repo", REPO, "--json"]
        )
    assert exc.value.code == 0
    env_id = json.loads(capsys.readouterr().out)["id"]

    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(["cloud", "status", "--json"])
    assert exc.value.code == 0
    st = json.loads(capsys.readouterr().out)
    assert st["enabled"] is True and st["environments"] == 1

    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(["cloud", "tick", "--json"])
    assert exc.value.code == 0
    assert json.loads(capsys.readouterr().out)["started"] == 0

    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(["cloud", "environments", "remove", env_id, "--json"])
    assert exc.value.code == 0

    if hasattr(os, "symlink"):
        (gate_dir / mgc.CLOUD_FILE).unlink()
        victim = tmp_path / "victim"
        victim.write_text("keep")
        (gate_dir / mgc.CLOUD_FILE).symlink_to(victim)
        assert cloud_actions.set_cloud_enabled(False)[0] == 1
        assert victim.read_text() == "keep"


def test_a_proof_stand_gets_its_own_unit_names_and_runs_its_own_ragon_admin(monkeypatch, tmp_path):
    monkeypatch.setenv(cloud_actions.STAND_ENV, "/stand/dir")
    timer = cloud_actions.ConsumerTimer
    assert timer.timer_name() == "ragon-cloud-consumer-stand.timer"
    assert timer.service_name() == "ragon-cloud-consumer-stand.service"
    units = timer.units()
    assert set(units) == {timer.service_name(), timer.timer_name()}
    service = units[timer.service_name()]
    assert "ExecStart=/stand/dir/bin/ragon-admin cloud tick --json" in service
    assert f"Environment=HOME={cloud_actions.Path.home()}" in service
    monkeypatch.delenv(cloud_actions.STAND_ENV)
    assert timer.timer_name() == cloud_actions.CONSUMER_TIMER
    assert "ExecStart=%h/.local/bin/ragon-admin" in timer.units()[cloud_actions.CONSUMER_SERVICE]


@pytest.mark.skipif(sys.platform == "win32", reason="the switch asks for the user id Windows lacks")
def test_cloud_on_a_mac_bootstraps_into_the_gui_domain_when_a_login_exists(tmp_path, monkeypatch):
    """A non-root caller cannot use the user domain on macOS; a login gets the gui domain."""
    calls = _record_systemctl(monkeypatch, tmp_path / "units")
    agent = tmp_path / "LaunchAgents" / "ai.ragon.cloud-consumer.plist"
    monkeypatch.setattr(cloud_actions.ConsumerTimer, "agent_path", classmethod(lambda cls: agent))
    assert cloud_actions.ConsumerTimer.switch(True, "darwin") == "on"
    bootstrap = next(call for call in calls if call[:2] == ["launchctl", "bootstrap"])
    assert bootstrap[2] == f"gui/{os.getuid()}"
    bootout = next(call for call in calls if call[:2] == ["launchctl", "bootout"])
    assert bootout[2].startswith(f"gui/{os.getuid()}/")
    # Without a graphical login there is no gui domain: the user domain is the fallback.
    calls = _record_systemctl(monkeypatch, tmp_path / "units", {"print": 113})
    monkeypatch.setattr(cloud_actions.ConsumerTimer, "agent_path", classmethod(lambda cls: agent))
    cloud_actions.ConsumerTimer.switch(True, "darwin")
    assert next(c for c in calls if c[1] == "bootstrap")[2] == f"user/{os.getuid()}"
