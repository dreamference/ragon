"""Tests for X14 batch 1 Admin actions: server.options, diffusion-model.set, settings.get and signal.*."""

from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path
from typing import Any
from unittest.mock import patch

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
        'hf_token = "hf_SUPER_SECRET_TOKEN_12345"\nnum_scheduler_steps = 12\nnum_speculative_tokens = 6\n',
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
    assert by_name["numSpeculativeTokens"]["value"] == 6
    assert "hf_SUPER_SECRET_TOKEN_12345" not in json.dumps(out)
    assert "num_scheduler_steps = 12" in out["fields"]["raw"]


def test_signal_status_and_choices_from_isolated_root(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    root = _seed_signal_root(tmp_path)
    monkeypatch.setattr(AdminSignalServerActions, "SIGNAL_ROOT", root)
    with patch.object(
        subprocess, "run", side_effect=AssertionError("unexpected status subprocess")
    ):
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


def _signal_argv_parser(tmp_path: Path) -> Path:
    rustc = shutil.which("rustc")
    if (
        rustc is None
        or subprocess.run([rustc, "--version"], capture_output=True, timeout=30).returncode
    ):
        pytest.skip("Rust toolchain unavailable for Signal CLI argument validation")

    parser = Path(__file__).resolve().parents[1] / "ragon-rs/signal/src/cli/arguments.rs"
    shutil.copyfile(parser, tmp_path / "arguments.rs")
    harness = tmp_path / "parse_signal.rs"
    harness.write_text(
        """
mod arguments;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Err(error) = arguments::validate_arguments(&args[0], &args[1..]) {
        match error {
            arguments::ArgumentError::UnknownCommand => eprintln!("unknown command: {}", args[0]),
            arguments::ArgumentError::Invalid(problem) => eprintln!("{problem}"),
        }
        std::process::exit(2);
    }
}
""",
        encoding="utf-8",
    )
    binary = tmp_path / "parse_signal.exe"
    build = subprocess.run(
        [rustc, "--edition", "2024", str(harness), "-o", str(binary)],
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert build.returncode == 0, build.stderr
    return binary


@pytest.mark.parametrize("check_parser", [False, True], ids=["argv", "rust-parser"])
def test_signal_setup_start_stop_trust_remove_and_delivery(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, check_parser: bool
) -> None:
    parser = _signal_argv_parser(tmp_path) if check_parser else None
    root = _seed_signal_root(tmp_path)
    monkeypatch.setattr(AdminSignalServerActions, "SIGNAL_ROOT", root)
    monkeypatch.setattr(
        AdminSignalServerActions, "_ragon_executable", staticmethod(lambda: "/bin/ragon-stub")
    )

    def run_action(
        action: str,
        inputs: dict[str, Any],
        args: list[str],
        reply: bytes = b"Signal command ok.\n",
        *,
        stdin: bytes | None = None,
    ) -> dict[str, Any]:
        with patch.object(subprocess, "run") as run:
            run.return_value = subprocess.CompletedProcess(args, 0, stdout=reply, stderr=b"")
            out = AdminRunner.run(
                {"action": action, "inputs": inputs}, platform="linux", airgapped=False
            )
        assert run.call_count == 1, action
        (command,) = run.call_args.args
        if parser is not None:
            parsed = subprocess.run(
                [str(parser), *command[2:]], capture_output=True, text=True, timeout=5
            )
            assert parsed.returncode == 0, f"{action}: {parsed.stderr}"
        assert command == ["/bin/ragon-stub", "signal", *args], action
        assert run.call_args.kwargs["input"] == stdin, action
        assert out["ok"] is True, action
        return out

    setup_out = run_action(
        "signal.setup",
        {"name": "work", "dryRun": True},
        ["setup", "--name", "work", "--dry-run"],
        b"Scan QR: sgnl://linkdevice?uuid=dev-1&pub_key=SECRETKEY99\nLinked.\n",
    )
    assert setup_out["once"]["qr"] == "sgnl://linkdevice?uuid=dev-1&pub_key=SECRETKEY99"
    assert "SECRETKEY99" not in json.dumps({k: v for k, v in setup_out.items() if k != "once"})
    run_action(
        "signal.setup",
        {"name": "work", "refresh": True, "dryRun": True},
        ["setup", "--refresh", "--name", "work", "--dry-run"],
    )
    run_action(
        "signal.setup",
        {"name": "work", "number": "+12025550123", "voice": True, "dryRun": True},
        ["setup", "--name", "work", "--number", "+12025550123", "--voice", "--dry-run"],
    )
    for command in ("start", "stop", "remove"):
        out = run_action(f"signal.{command}", {"name": "work"}, [command, "--name", "work"])
        assert out["fields"]["instance"] == "work"
    run_action(
        "signal.trust",
        {"name": "default", "identity": "owner-aci-1"},
        ["trust", "--name", "default"],
        stdin=b"y\n",
    )
    out = run_action(
        "signal.delivery", {"name": "work", "mode": "edit"}, ["delivery", "edit", "--name", "work"]
    )
    assert out["fields"]["mode"] == "edit"


def test_signal_trust_with_a_padded_instance_name_checks_the_instance_it_trusts(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    root = _seed_signal_root(tmp_path)
    status = root / "run/ragon-signal-work/status.json"
    status.write_text(json.dumps({"untrustedIdentities": ["work-aci-9"]}), encoding="utf-8")
    monkeypatch.setattr(AdminSignalServerActions, "SIGNAL_ROOT", root)
    monkeypatch.setattr(
        AdminSignalServerActions, "_ragon_executable", staticmethod(lambda: "/bin/ragon-stub")
    )
    calls: list[list[str]] = []

    def _fake_run(cmd: list[str], **kwargs: Any) -> subprocess.CompletedProcess[bytes]:
        calls.append(list(cmd))
        return subprocess.CompletedProcess(cmd, returncode=0, stdout=b"ok\n", stderr=b"")

    monkeypatch.setattr("dreamference.admin.signal_server_actions.subprocess.run", _fake_run)
    answer = AdminSignalServerActions.signal_trust({"name": " work ", "identity": "work-aci-9"})
    assert answer["ok"] is True
    assert calls[-1] == ["/bin/ragon-stub", "signal", "trust", "--name", "work"]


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
