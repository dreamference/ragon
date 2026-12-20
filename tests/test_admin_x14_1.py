"""Tests for X14 batch 1 Admin actions: server.options, diffusion-model.set, settings.get and signal.*."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.availability import READY, TICKET, AdminAvailability
from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.admin.signal_server_actions import AdminSignalServerActions
from dreamference.config.dreamference_config import DEFAULT_DIFFUSION_MODEL
from dreamference.hardware import ModelMatrixRegistry


def _seed_signal_root(tmp_path: Path) -> Path:
    root = tmp_path / "signal-root"
    (root / "var/lib/ragon-signal").mkdir(parents=True)
    (root / "var/lib/ragon-signal-work").mkdir(parents=True)
    run_default = root / "run/ragon-signal"
    run_default.mkdir(parents=True)
    (run_default / "status.json").write_text(
        json.dumps(
            {
                "running": True,
                "mode": "linked",
                "user": "alice",
                "ownerPaired": True,
                "webConnected": True,
                "airgapped": False,
                "identityRefusals": 1,
                "owner": "owner-aci-1",
                "bridgeVersion": "0.9.11",
                "signalCliVersion": "0.14.9",
            }
        ),
        encoding="utf-8",
    )
    run_work = root / "run/ragon-signal-work"
    run_work.mkdir(parents=True)
    (run_work / "status.json").write_text(
        json.dumps({"running": False, "mode": "dedicated", "ownerPaired": False}),
        encoding="utf-8",
    )
    return root


def test_batch1_availability_no_longer_not_wired() -> None:
    inv = AdminAvailability.inventory(
        AdminAvailability.NodeFacts(platform="linux", has_source=True, airgapped=False)
    )["actions"]
    for ready_id in (
        "server.options",
        "diffusion-model.set",
        "settings.get",
        "signal.status",
        "signal.trust",
        "signal.delivery",
    ):
        assert inv[ready_id]["state"] == READY, ready_id
        assert inv[ready_id]["handler"] is True
    for ticket_id in ("signal.setup", "signal.start", "signal.stop", "signal.remove"):
        assert inv[ticket_id]["state"] == TICKET, ticket_id
        assert inv[ticket_id]["handler"] is True


def test_server_options_and_picker_choices(monkeypatch: pytest.MonkeyPatch) -> None:
    def _fake_docker(*_args: Any, **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        return subprocess.CompletedProcess(
            ["docker"],
            returncode=0,
            stdout="custom/vllm:0.9.11\n<none>:<none>\n",
            stderr="",
        )

    monkeypatch.setattr("dreamference.admin.signal_server_actions.subprocess.run", _fake_docker)
    out = AdminRunner.run({"action": "server.options", "inputs": {}}, platform="linux")
    assert out["ok"] is True
    options = out["fields"]["options"]
    assert options["server.engines"] == ["ragon", "sglang"]
    assert "custom/vllm:0.9.11" in options["server.images"]
    assert len(out["fields"]["items"]) == 9
    assert AdminLocalReads.choices("server.engines") == ["ragon", "sglang"]
    assert "fp8" in AdminLocalReads.choices("server.quantization")


def test_diffusion_model_set_respects_labs_switch_and_persists(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    cfg_path = tmp_path / "config.toml"
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.ConfigPathResolver.user_path",
        classmethod(lambda _cls: cfg_path),
    )
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda _cls: False))
    off = AdminRunner.run(
        {"action": "diffusion-model.set", "inputs": {"name": DEFAULT_DIFFUSION_MODEL}},
        platform="linux",
    )
    assert off["ok"] is False
    assert off["refused"] == "unavailable"

    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda _cls: True))
    bad = AdminRunner.run(
        {"action": "diffusion-model.set", "inputs": {"name": "qwen3.8-27b"}},
        platform="linux",
        lists={"model.list": ["qwen3.8-27b", DEFAULT_DIFFUSION_MODEL]},
    )
    assert bad["ok"] is False
    assert bad["refused"] == "inputs"

    ok = AdminRunner.run(
        {"action": "diffusion-model.set", "inputs": {"name": DEFAULT_DIFFUSION_MODEL}},
        platform="linux",
    )
    assert ok["ok"] is True
    assert ok["fields"]["model"] == DEFAULT_DIFFUSION_MODEL
    assert cfg_path.is_file()


def test_settings_get_returns_structured_fields_and_scrubbed_raw(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    cfg_path = tmp_path / "config.toml"
    cfg_path.write_text(
        'hf_token = "hf_SUPER_SECRET_TOKEN_12345"\nnum_scheduler_steps = 12\n',
        encoding="utf-8",
    )
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.ConfigPathResolver.user_path",
        classmethod(lambda _cls: cfg_path),
    )
    out = AdminRunner.run(
        {"action": "settings.get", "inputs": {"section": "server"}},
        platform="linux",
    )
    assert out["ok"] is True
    assert out["fields"]["section"] == "server"
    by_name = {row["name"]: row for row in out["fields"]["fields"]}
    assert by_name["numSchedulerSteps"]["value"] == 12
    assert "hf_SUPER_SECRET_TOKEN_12345" not in json.dumps(out)
    assert "num_scheduler_steps = 12" in out["fields"]["raw"]


def test_signal_status_and_choices_from_isolated_root(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    root = _seed_signal_root(tmp_path)
    monkeypatch.setattr(AdminSignalServerActions, "SIGNAL_ROOT", root)
    out = AdminRunner.run({"action": "signal.status", "inputs": {}}, platform="linux")
    assert out["ok"] is True
    rows = {row["name"]: row for row in out["fields"]["instances"]}
    assert list(rows) == ["default", "work"]
    assert rows["default"]["running"] is True
    assert rows["default"]["ownerPaired"] is True
    assert rows["default"]["identityRefusals"] == 1
    assert rows["work"]["running"] is False
    assert AdminLocalReads.choices("signal.instances") == ["default", "work"]
    assert AdminLocalReads.choices("signal.untrusted") == ["owner-aci-1"]


def test_signal_setup_start_stop_trust_remove_and_delivery(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    root = _seed_signal_root(tmp_path)
    monkeypatch.setattr(AdminSignalServerActions, "SIGNAL_ROOT", root)
    monkeypatch.setattr(
        AdminSignalServerActions, "_ragon_executable", staticmethod(lambda: "/bin/ragon-stub")
    )
    calls: list[tuple[list[str], bytes | None]] = []

    def _fake_run(cmd: list[str], **kwargs: Any) -> subprocess.CompletedProcess[bytes]:
        calls.append((list(cmd), kwargs.get("input")))
        stdout = (
            b"Scan QR: sgnl://linkdevice?uuid=dev-1&pub_key=SECRETKEY99\nLinked.\n"
            if "setup" in cmd
            else b"Signal command ok.\n"
        )
        return subprocess.CompletedProcess(cmd, returncode=0, stdout=stdout, stderr=b"")

    monkeypatch.setattr("dreamference.admin.signal_server_actions.subprocess.run", _fake_run)

    setup_out = AdminRunner.run(
        {"action": "signal.setup", "inputs": {"name": "work", "dryRun": True}},
        platform="linux",
        airgapped=False,
    )
    assert setup_out["ok"] is True
    assert setup_out["once"]["qr"] == "sgnl://linkdevice?uuid=dev-1&pub_key=SECRETKEY99"
    assert "SECRETKEY99" not in json.dumps({k: v for k, v in setup_out.items() if k != "once"})

    for action in ("signal.start", "signal.stop", "signal.remove"):
        ans = AdminRunner.run(
            {"action": action, "inputs": {"name": "work"}},
            platform="linux",
        )
        assert ans["ok"] is True
        assert ans["fields"]["instance"] == "work"

    trust_ans = AdminRunner.run(
        {"action": "signal.trust", "inputs": {"name": "default", "identity": "owner-aci-1"}},
        platform="linux",
    )
    assert trust_ans["ok"] is True
    assert calls[-1][1] == b"y\n"

    deliv_ans = AdminRunner.run(
        {"action": "signal.delivery", "inputs": {"name": "work", "mode": "edit"}},
        platform="linux",
    )
    assert deliv_ans["ok"] is True
    assert deliv_ans["fields"]["mode"] == "edit"
    assert calls[-1][0] == ["/bin/ragon-stub", "signal", "delivery", "edit", "--name", "work"]


def test_every_signal_action_runs_the_exact_ragon_signal_argv_the_rust_parser_is_tested_with(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """The shared fixture is also parsed by `ragon_signal::cli` (`admin_argv_is_accepted_...`)."""
    fixture = (
        Path(__file__).resolve().parent.parent
        / "ragon-rs"
        / "signal"
        / "tests"
        / "fixtures"
        / "admin_argv.json"
    )
    cases = json.loads(fixture.read_text(encoding="utf-8"))
    assert {c["action"] for c in cases} >= {
        "signal.setup",
        "signal.start",
        "signal.stop",
        "signal.trust",
        "signal.remove",
        "signal.delivery",
    }
    root = _seed_signal_root(tmp_path)
    monkeypatch.setattr(AdminSignalServerActions, "SIGNAL_ROOT", root)
    monkeypatch.setattr(
        AdminSignalServerActions, "_ragon_executable", staticmethod(lambda: "/bin/ragon-stub")
    )
    seen: list[list[str]] = []

    def _fake_run(cmd: list[str], **kwargs: Any) -> subprocess.CompletedProcess[bytes]:
        seen.append(list(cmd))
        return subprocess.CompletedProcess(cmd, returncode=0, stdout=b"ok\n", stderr=b"")

    monkeypatch.setattr("dreamference.admin.signal_server_actions.subprocess.run", _fake_run)
    for case in cases:
        seen.clear()
        out = AdminRunner.run(
            {"action": case["action"], "inputs": case["inputs"]}, platform="linux", airgapped=False
        )
        assert out["ok"] is True, case
        assert seen == [["/bin/ragon-stub", "signal", *case["argv"]]], case
