"""The Admin UI's Night Shift and Forge pages read what `AdminRunner` really answers.

`AdminRunner.run` is called for `night.status`, `forge.status` and `forge.storage` against a
seeded temporary node, and the `fields` of each answer must equal the committed JSON under
`desktop/ui/src/admin/pages/contract/`. The page tests (`contract.test.ts`) feed the same files to
`transportNight`, `parseForgeStatus` and `parseForgeStorage`: renaming a field on either side
breaks one of the two. After an intended change, `RAGON_REGEN_CONTRACT=1 pytest <this file>`
rewrites the files.
"""

import json
import os
import pathlib

from dreamference.admin.runner import AdminRunner

CONTRACT = pathlib.Path(__file__).resolve().parents[1] / "desktop/ui/src/admin/pages/contract"


def _check(name: str, answer: dict) -> None:
    assert answer["ok"] is True
    text = json.dumps(answer["fields"], indent=2, sort_keys=True) + "\n"
    path = CONTRACT / f"{name}.json"
    if os.environ.get("RAGON_REGEN_CONTRACT") == "1":
        CONTRACT.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    assert path.read_text() == text, f"{path.name} differs from what AdminRunner answers"


def test_night_status_fields_match_the_page_contract(tmp_path, monkeypatch):
    from dreamference.night_shift.night_shift_queue import NightShiftQueue
    from dreamference.night_shift.night_shift_scheduler import NightShiftScheduler
    from dreamference.vllm_server.model_gate import ModelGate

    night = tmp_path / "night"
    (night / "tasks").mkdir(parents=True)
    (night / "reports").mkdir()
    for number, (status, task) in enumerate(
        [("queued", "fix the flaky test"), ("queued", "bump the lockfile"), ("done", "tidy docs")]
    ):
        (night / "tasks" / f"t{number}.json").write_text(
            json.dumps({"id": f"t{number}", "status": status, "task": task, "repo": "/nonexistent"})
        )
    (night / "reports" / "2026-12-01.md").write_text("# report\n")
    monkeypatch.setattr(NightShiftQueue, "night_dir", classmethod(lambda cls: night))
    monkeypatch.setattr(ModelGate, "paused_until", staticmethod(lambda: None))
    monkeypatch.setattr(NightShiftScheduler, "is_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(
        NightShiftScheduler, "configured_window", classmethod(lambda cls: "22:00-06:00")
    )
    answer = AdminRunner.run({"action": "night.status", "inputs": {}}, airgapped=False)
    _check("night-status", answer)
    assert [row["text"] for row in answer["fields"]["queue"]][:1] == ["fix the flaky test"]


def test_forge_fields_match_the_page_contract(tmp_path, monkeypatch):
    from dreamference.forge.forge_container import ForgeContainer
    from dreamference.forge.forge_repositories import ForgeRepositories
    from dreamference.forge.forge_service import ForgeService
    from dreamference.forge.forge_settings import ForgeSettings
    from dreamference.forge.forge_storage import ForgeStorage
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.node.node_settings import NodeSettings

    ForgeSettings.write_secret("owner-password", "contract-owner-password")
    ForgeSettings.set_enabled(True)
    ForgeSettings.update_state(role="record")
    NodeSettings.save(advertise=True, web=True)
    ForgeSettings.write_secret(
        "backup-status.json",
        json.dumps(
            {
                "at": 1_764_890_000,
                "ok": True,
                "set": "forge-20261205-063000",
                "sent_to": ["node-b", "node-c"],
            }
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
                {
                    "full_name": "owner/old",
                    "name": "old",
                    "private": True,
                    "archived": True,
                    "mirror": False,
                },
            ]
        ),
    )
    _check(
        "forge-status",
        AdminRunner.run(
            {"action": "forge.status", "inputs": {}}, platform="linux", airgapped=False
        ),
    )
    _check(
        "forge-storage",
        AdminRunner.run(
            {"action": "forge.storage", "inputs": {}}, platform="linux", airgapped=False
        ),
    )
