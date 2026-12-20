"""Shared contract between `AdminRunner` and the Admin UI's Night Shift and Forge pages.

The real runner answers `night.status`, `forge.status` and `forge.storage`; the answers are
pinned in `desktop/ui/src/admin/pages/contract.fixture.json`, which the page tests
(`night/api.test.ts`, `forge/forge.test.ts`) feed through `transportNight`, `loadForge` and
the parsers. A runner change that moves a field fails here until the fixture is regenerated
(`RAGON_REGEN_CONTRACT=1 pytest tests/test_admin_ui_contract.py`), and then the page tests
show whether the views still read it.
"""

import json
import os
from pathlib import Path

from dreamference.admin.runner import AdminRunner

FIXTURE = (
    Path(__file__).resolve().parent.parent / "desktop/ui/src/admin/pages/contract.fixture.json"
)


def _night(tmp_path, monkeypatch) -> dict:
    from dreamference.night_shift.night_shift_queue import NightShiftQueue
    from dreamference.night_shift.night_shift_scheduler import NightShiftScheduler
    from dreamference.vllm_server.model_gate import ModelGate

    tasks = tmp_path / "night" / "tasks"
    tasks.mkdir(parents=True)
    rows = [
        ("t1", {"status": "queued", "task": "Check the build"}),
        ("t2", {"status": "interrupted", "task": "Rerun the slow suite"}),
        ("t0", {"status": "done", "task": "Earlier job", "decision": "taken"}),
    ]
    for task_id, fields in rows:
        (tasks / f"{task_id}.json").write_text(
            json.dumps({"id": task_id, "repo": "/nonexistent", **fields})
        )
    reports = tmp_path / "night" / "reports"
    reports.mkdir()
    (reports / "2026-12-01.md").write_text("# report")
    monkeypatch.setattr(NightShiftQueue, "night_dir", staticmethod(lambda: tmp_path / "night"))
    monkeypatch.setattr(NightShiftScheduler, "is_enabled", staticmethod(lambda: True))
    monkeypatch.setattr(
        NightShiftScheduler, "configured_window", staticmethod(lambda: "22:00-06:00")
    )
    monkeypatch.setattr(ModelGate, "paused_until", staticmethod(lambda: None))
    return AdminRunner.run({"action": "night.status", "inputs": {}}, airgapped=False)


def _forge(monkeypatch) -> tuple[dict, dict]:
    from dreamference.forge.forge_container import ForgeContainer
    from dreamference.forge.forge_github_mirror import ForgeGithubMirror
    from dreamference.forge.forge_repositories import ForgeRepositories
    from dreamference.forge.forge_service import ForgeService
    from dreamference.forge.forge_settings import ForgeSettings
    from dreamference.forge.forge_storage import ForgeStorage
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.node.node_settings import NodeSettings

    ForgeSettings.write_secret("owner-password", "contract-owner-pass")
    ForgeSettings.write_secret("admin-token", "a" * 40)
    ForgeSettings.set_enabled(True)
    ForgeSettings.update_state(role="record")
    NodeSettings.save(advertise=True, web=True)
    ForgeGithubMirror.save_settings(True, "contract-account")
    ForgeSettings.write_secret(
        "github-mirror-status.json",
        json.dumps({"at": 1_764_900_000, "repositories": {"owner/alpha": {"ok": True}}}),
    )
    ForgeSettings.write_secret(
        "backup-status.json",
        json.dumps(
            {"at": 1_764_890_000, "ok": True, "set": "forge-20261205-063000", "sent_to": ["node-b"]}
        ),
    )
    data = ForgeSettings.data_dir()
    (data / "git" / "owner" / "alpha.git").mkdir(parents=True)
    (data / "git" / "owner" / "alpha.git" / "objects").write_bytes(b"x" * 2048)
    (data / "log").mkdir(parents=True)
    (data / "log" / "forgejo.log").write_bytes(b"y" * 512)
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "node-primary-1"))
    monkeypatch.setattr(ForgeService, "host_name", classmethod(lambda cls: "gx10-1a2b"))
    monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeStorage, "free_gb", classmethod(lambda cls: 215.4))
    monkeypatch.setattr(
        ForgeRepositories,
        "all",
        classmethod(
            lambda cls: [
                {
                    "full_name": "owner/alpha",
                    "name": "alpha",
                    "private": False,
                    "archived": False,
                    "mirror": False,
                },
            ]
        ),
    )
    status = AdminRunner.run(
        {"action": "forge.status", "inputs": {}}, platform="linux", airgapped=False
    )
    storage = AdminRunner.run(
        {"action": "forge.storage", "inputs": {}}, platform="linux", airgapped=False
    )
    return status, storage


def test_runner_answers_match_the_contract_the_admin_pages_parse(tmp_path, monkeypatch):
    night = _night(tmp_path, monkeypatch)
    status, storage = _forge(monkeypatch)
    for answer in (night, status, storage):
        assert answer["ok"] is True
    actual = {
        "night.status": night["fields"],
        "forge.status": status["fields"],
        "forge.storage": storage["fields"],
    }
    # The shape the views need, asserted on the real answer before it is compared to the pin.
    assert [row["text"] for row in actual["night.status"]["queue"]] == [
        "Check the build",
        "Rerun the slow suite",
    ]
    assert actual["forge.storage"]["usage"]["repositories"] == 2048
    if os.environ.get("RAGON_REGEN_CONTRACT") == "1":
        FIXTURE.write_text(json.dumps(actual, indent=2, sort_keys=True) + "\n")
    assert json.loads(FIXTURE.read_text()) == json.loads(json.dumps(actual)), (
        "AdminRunner output drifted from the Admin UI contract fixture; "
        "regenerate with RAGON_REGEN_CONTRACT=1 and run the desktop/ui page tests"
    )
