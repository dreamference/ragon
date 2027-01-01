"""Structured Report result functions for endpoints and node reads (row X15, part 1: 8 reads)."""

from __future__ import annotations

import json
import socket
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.admin.result_adapters import AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_job_sender import NodeJobSender
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_power_settings import NodePowerSettings
from dreamference.node.node_prepare import NodePrepare
from dreamference.node.node_provisioner import NodeProvisioner
from dreamference.node.node_service_file import NodeServiceFile


def _seed_home(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> tuple[Path, str]:
    home = tmp_path / "home"
    cfg = home / ".config" / "dreamference"
    cfg.mkdir(parents=True)
    node_id = "11111111-1111-4111-8111-111111111111"
    (cfg / "node-id").write_text(node_id + "\n", encoding="utf-8")
    (cfg / "node-advertise.json").write_text(
        json.dumps({"advertise": True, "web": True}),
        encoding="utf-8",
    )
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    return home, node_id


def test_endpoints_returns_structured_items_and_keeps_cli_text(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """1/8 `endpoints`: structured Report items via runner while CLI stdout stays unchanged."""
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda _cls: True))
    monkeypatch.setattr(AdminRunner, "_endpoint_host", classmethod(lambda _cls: "node-a.local"))
    out = AdminRunner.run({"action": "endpoints", "inputs": {}}, platform="linux", airgapped=False)
    assert out["ok"] is True
    assert out["log"] == []
    assert out["fields"]["diffusionEnabled"] is True
    assert out["fields"]["baseUrlLocal"].endswith("/v1")
    assert [row["id"] for row in out["fields"]["items"]] == [
        "/v1/models",
        "/v1/chat/completions",
        "/v1/completions",
        "/v1/embeddings",
        "/health",
    ]
    adapted = AdminResultAdapters.adapt(
        "Report", out, AdminResultAdapters.Context(action="endpoints")
    )
    assert len(adapted["items"]) == 5
    assert adapted["items"][0]["id"] == "/v1/models"

    def refuse_udp(_self: object, _addr: object) -> None:
        raise OSError("offline")

    monkeypatch.setattr(socket.socket, "connect", refuse_udp)
    parser = DreamferenceCLIController.build_parser()
    DreamferenceCLIController.run_cli(args=parser.parse_args(["endpoints"]))
    assert "/v1/chat/completions" in capsys.readouterr().out


def test_node_status_returns_structured_local_items(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """2/8 `node.status`: structured local advertisement rows and CLI status."""
    _home, node_id = _seed_home(monkeypatch, tmp_path)
    monkeypatch.setattr(NodeServiceFile, "read", classmethod(lambda _cls: {"node": node_id}))
    monkeypatch.setattr(NodeAdvertiser, "ragon_web_available", classmethod(lambda _cls: True))
    monkeypatch.setattr(
        NodeAdvertiser,
        "searxng_published_address",
        classmethod(lambda _cls: "localhost:8888"),
    )
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda _cls: [
                {
                    "node": node_id,
                    "name": "box-a",
                    "address": "box-a.local",
                    "port": 8000,
                    "state": "serving",
                    "version": "0.9.11",
                    "platform": "linux",
                }
            ]
        ),
    )
    local_out = AdminRunner.run(
        {"action": "node.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert local_out["ok"] is True
    assert local_out["log"] == []
    assert local_out["fields"]["advertised"] is True
    assert len(local_out["fields"]["items"]) == 2
    assert local_out["fields"]["items"][1]["isSelf"] is True

    parser = DreamferenceCLIController.build_parser()
    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(args=parser.parse_args(["node", "status"]))
    assert stop.value.code == 0
    assert "Node id:" in capsys.readouterr().out


@pytest.mark.skipif(sys.platform == "win32", reason="Windows does not run the search container")
@pytest.mark.xfail(strict=True, reason="bug #7256: node.status raises without a Docker client")
def test_node_status_reports_unknown_search_without_docker(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """The local report still returns when Docker is absent from PATH."""
    _home, node_id = _seed_home(monkeypatch, tmp_path)
    empty_path = tmp_path / "bin"
    empty_path.mkdir()
    monkeypatch.setenv("PATH", str(empty_path))
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda _cls: []))

    report = AdminRunner.node_status_report({})

    assert report["fields"]["nodeId"] == node_id
    assert report["fields"]["searxngAddress"] == "unknown (no Docker client)"
    assert report["fields"]["items"][0]["searxngAddress"] == report["fields"]["searxngAddress"]


def test_node_status_decodes_paired_api_reply(monkeypatch: pytest.MonkeyPatch) -> None:
    """Return structured status from the paired member's HTTP reply."""
    peer_id = "22222222-2222-4222-8222-222222222222"
    monkeypatch.setattr(
        NodePairing,
        "find",
        classmethod(
            lambda _cls, name, **_kw: (
                {"name": "member-a", "node": peer_id} if name == "member-a" else None
            )
        ),
    )
    monkeypatch.setattr(
        NodeApiRoute,
        "settle",
        classmethod(lambda _cls, _nid, _act: (NodeApiRoute.API, "ok")),
    )
    monkeypatch.setattr(
        NodeApiRoute,
        "credential",
        classmethod(lambda _cls, _nid: {"token": "sample-cred"}),
    )
    monkeypatch.setattr(
        NodeApiRoute,
        "send",
        classmethod(
            lambda _cls, *_a, **_kw: (
                200,
                b'{"online": true, "health": "ok", "port": 8000, "sessions": 2}',
            )
        ),
    )
    paired_out = AdminRunner.run(
        {"action": "node.status", "inputs": {"name": "member-a"}},
        platform="linux",
        airgapped=False,
        lists={"node.list": ["member-a"]},
    )
    assert paired_out["ok"] is True, paired_out["summary"]
    assert paired_out["fields"]["transport"] == "api"
    adapted = AdminResultAdapters.adapt(
        "Report", paired_out, AdminResultAdapters.Context(action="node.status")
    )
    assert adapted["items"][0]["id"] == peer_id
    assert paired_out["fields"]["items"][0]["online"] is True
    assert paired_out["fields"]["items"][0]["sessions"] == 2

    for reply, expected in (((200, b"{"), "unreadable"), ((503, b"{}"), "HTTP 503")):
        monkeypatch.setattr(
            NodeApiRoute, "send", classmethod(lambda _cls, *_a, _r=reply, **_kw: _r)
        )
        failed_out = AdminRunner.run(
            {"action": "node.status", "inputs": {"name": "member-a"}},
            platform="linux",
            airgapped=False,
            lists={"node.list": ["member-a"]},
        )
        assert failed_out["ok"] is False
        assert expected in failed_out["summary"]


def test_node_id_reads_uuid_without_mutating_uninitialized_home(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """3/8 `node.id`: structured fields without side effects while CLI `node id` stays intact."""
    empty_home = tmp_path / "empty"
    empty_home.mkdir()
    monkeypatch.setenv("HOME", str(empty_home))
    monkeypatch.setenv("USERPROFILE", str(empty_home))
    absent = AdminRunner.run({"action": "node.id", "inputs": {}}, platform="linux", airgapped=False)
    assert absent["ok"] is True
    assert absent["fields"]["present"] is False
    assert not (empty_home / ".config" / "dreamference" / "node-id").exists()

    _home, node_id = _seed_home(monkeypatch, tmp_path)
    present = AdminRunner.run(
        {"action": "node.id", "inputs": {}}, platform="linux", airgapped=False
    )
    assert present["ok"] is True
    assert present["log"] == []
    assert present["fields"]["items"] == [{"id": node_id, "nodeId": node_id, "present": True}]
    adapted = AdminResultAdapters.adapt(
        "Report", present, AdminResultAdapters.Context(action="node.id")
    )
    assert adapted["items"][0]["id"] == node_id

    parser = DreamferenceCLIController.build_parser()
    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(args=parser.parse_args(["node", "id"]))
    assert stop.value.code == 0
    assert capsys.readouterr().out.strip() == node_id


def test_node_jobs_returns_structured_job_items(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """4/8 `node.jobs`: structured job rows across paired nodes while CLI text stays intact."""
    record = {"name": "member-a", "node": "22222222-2222-4222-8222-222222222222"}
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda _cls: [record]))
    row = json.dumps(
        {
            "id": "0123456789abcdef",
            "status": "running",
            "command": ["pytest", "-q"],
            "branch": "job/0123456789abcdef",
            "out_files": 1,
        }
    )
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda _cls, _rec, _req, capture=True: SimpleNamespace(
                returncode=0, stdout=row + "\n", stderr=""
            )
        ),
    )

    jobs_out = AdminRunner.run(
        {"action": "node.jobs", "inputs": {}},
        platform="linux",
        airgapped=False,
    )
    assert jobs_out["ok"] is True
    assert jobs_out["log"] == []
    assert jobs_out["fields"]["items"] == [
        {
            "id": "0123456789abcdef",
            "node": "member-a",
            "status": "running",
            "command": "pytest -q",
            "branch": "job/0123456789abcdef",
            "outFiles": 1,
            "pruneAfter": None,
        }
    ]
    adapted = AdminResultAdapters.adapt(
        "Report", jobs_out, AdminResultAdapters.Context(action="node.jobs")
    )
    assert adapted["items"][0]["id"] == "0123456789abcdef"

    assert NodeJobSender.jobs() == 0
    assert "0123456789abcdef" in capsys.readouterr().out


def test_node_logs_returns_structured_log_lines(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """5/8 `node.logs`: structured log-line items captured for a sent remote node job."""
    record = {"name": "member-a", "node": "22222222-2222-4222-8222-222222222222"}
    monkeypatch.setattr(
        NodePairing,
        "find",
        classmethod(lambda _cls, name, **_kw: record if name == "member-a" else None),
    )
    monkeypatch.setattr(
        NodeJobSender,
        "_sent",
        classmethod(lambda _cls, jid: {"node": "member-a"} if jid == "0123456789abcdef" else None),
    )

    def fake_run(_cls: Any, _rec: Any, request: str, capture: bool = True) -> SimpleNamespace:
        assert request == "job-logs 0123456789abcdef"
        return SimpleNamespace(
            returncode=0, stdout="step 1\nstep 2\n" if capture else "", stderr=""
        )

    monkeypatch.setattr(NodePairing, "run", classmethod(fake_run))
    logs_out = AdminRunner.run(
        {"action": "node.logs", "inputs": {"job": "0123456789abcdef"}},
        platform="linux",
        airgapped=False,
        lists={"node.jobs": ["0123456789abcdef"]},
    )
    assert logs_out["ok"] is True
    assert logs_out["log"] == []
    assert [row["text"] for row in logs_out["fields"]["items"]] == ["step 1", "step 2"]
    adapted = AdminResultAdapters.adapt(
        "Report", logs_out, AdminResultAdapters.Context(action="node.logs")
    )
    assert [row["id"] for row in adapted["items"]] == ["line-0", "line-1"]
    assert NodeJobSender.logs("0123456789abcdef") == 0


def test_node_power_config_show_returns_plugs_nodes_and_items(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """6/8 `node.power-config.show`: structured plugs and node assignments; CLI JSON unchanged."""
    _seed_home(monkeypatch, tmp_path)
    assert (
        NodePowerSettings.set_plug("rack-1", "shellyplug-a1.local", channel=0, generation=2) is None
    )
    assert NodePowerSettings.set_node("member-a", "rack-1") is None

    out = AdminRunner.run(
        {"action": "node.power-config.show", "inputs": {}},
        platform="linux",
        airgapped=False,
    )
    assert out["ok"] is True
    assert out["log"] == []
    assert "rack-1" in out["fields"]["plugs"]
    assert out["fields"]["nodes"]["member-a"] == {"plug": "rack-1"}
    adapted = AdminResultAdapters.adapt(
        "Report", out, AdminResultAdapters.Context(action="node.power-config.show")
    )
    assert [item["id"] for item in adapted["items"]] == ["plug:rack-1", "node:member-a"]

    parser = DreamferenceCLIController.build_parser()
    assert NodePowerSettings.dispatch(parser.parse_args(["node", "power-config", "show"])) == 0
    assert '"rack-1"' in capsys.readouterr().out


def test_node_provision_returns_structured_manual_plan(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """7/8 `node.provision`: structured read-only manual provisioning plan without SSH prompts."""
    _seed_home(monkeypatch, tmp_path)
    monkeypatch.setattr(
        NodeProvisioner,
        "configured_model",
        classmethod(lambda _cls: "Qwen/Qwen3-8B"),
    )
    prov = AdminRunner.run(
        {
            "action": "node.provision",
            "inputs": {
                "nodes": ["member-a"],
                "all": False,
                "restart": False,
                "osUpdate": False,
                "noStart": False,
                "noForge": False,
                "web": True,
                "mesh": False,
                "dryRun": True,
            },
        },
        platform="linux",
        airgapped=False,
        lists={"node.list": ["member-a"]},
    )
    assert prov["ok"] is True
    assert prov["log"] == []
    assert prov["fields"]["hosts"] == ["member-a"]
    assert prov["fields"]["dryRun"] is True
    assert "ragon-admin node provision" in prov["fields"]["command"]
    adapted = AdminResultAdapters.adapt(
        "Report", prov, AdminResultAdapters.Context(action="node.provision")
    )
    assert adapted["items"][0]["id"] == "member-a"


def test_node_prepare_returns_structured_missing_steps(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """8/8 `node.prepare`: structured read-only inspection of missing root preparation steps."""
    _seed_home(monkeypatch, tmp_path)
    from dreamference.node import node_prepare

    # `grp` and `pwd` are POSIX-only; the inspection reads steps only where they imported.
    monkeypatch.setattr(
        node_prepare, "grp", getattr(node_prepare, "grp", None) or object(), raising=False
    )
    monkeypatch.setattr(
        node_prepare, "pwd", getattr(node_prepare, "pwd", None) or object(), raising=False
    )
    monkeypatch.setattr(NodePrepare, "user", classmethod(lambda _cls: "operator"))
    monkeypatch.setattr(
        NodePrepare,
        "steps",
        classmethod(
            lambda _cls, user: [
                {
                    "name": "lingering",
                    "why": f"enable lingering for {user}",
                    "commands": [["loginctl", "enable-linger", user]],
                }
            ]
        ),
    )
    prep = AdminRunner.run(
        {"action": "node.prepare", "inputs": {}},
        platform="linux",
        airgapped=False,
    )
    assert prep["ok"] is True
    assert prep["log"] == []
    assert prep["fields"]["user"] == "operator"
    assert prep["fields"]["ready"] is False
    adapted = AdminResultAdapters.adapt(
        "Report", prep, AdminResultAdapters.Context(action="node.prepare")
    )
    assert adapted["items"][0]["id"] == "lingering"
