"""The VS Code extension installers of Cline and Continue and the OpenHands image pull."""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.runner.cline_installer import CLINE_EXTENSION_ID, ClineInstaller
from dreamference.runner.continue_installer import CONTINUE_EXTENSION_ID, ContinueInstaller
from dreamference.runner.openhands_installer import OPENHANDS_IMAGE, OpenHandsInstaller

EXTENSIONS = [
    (
        ClineInstaller,
        CLINE_EXTENSION_ID,
        "install_cline_if_missing",
        "is_cline_extension_installed",
    ),
    (
        ContinueInstaller,
        CONTINUE_EXTENSION_ID,
        "install_continue_if_missing",
        "is_continue_extension_installed",
    ),
]
IDS = ["cline", "continue"]


@pytest.mark.skipif(os.name == "nt", reason="Uses POSIX executable scripts on PATH")
@pytest.mark.parametrize(
    ("agent", "program", "install_args"),
    [
        ("cline", "code", ["--install-extension", CLINE_EXTENSION_ID]),
        ("continue", "code", ["--install-extension", CONTINUE_EXTENSION_ID]),
        ("openhands", "docker", ["pull", OPENHANDS_IMAGE]),
    ],
    ids=["cline", "continue", "openhands"],
)
def test_admin_run_installs_an_agent_and_keeps_user_files(tmp_path, agent, program, install_args):
    """Run the admin entry point and let a disposable executable record the installation."""
    home = tmp_path / "home"
    workspace = tmp_path / "workspace"
    bin_dir = tmp_path / "bin"
    for folder in (home / ".continue", workspace, bin_dir):
        folder.mkdir(parents=True)

    rules = workspace / ".clinerules"
    rules.write_text("# User rules\n", encoding="utf-8")
    config = home / ".continue" / "config.json"
    original_config = '{"allowAnonymousTelemetry": false}\n'
    config.write_text(original_config, encoding="utf-8")

    calls = tmp_path / "argv.jsonl"
    marker = tmp_path / "installed"
    executable = bin_dir / program
    executable.write_text(
        f"""#!{sys.executable}
import json
import sys
from pathlib import Path

args = sys.argv[1:]
with Path({str(calls)!r}).open("a", encoding="utf-8") as log:
    print(json.dumps(args), file=log)
if args == {install_args!r}:
    Path({str(marker)!r}).write_text(args[1], encoding="utf-8")
if args[:2] == ["image", "inspect"]:
    sys.exit(1)  # not pulled yet
""",
        encoding="utf-8",
    )
    executable.chmod(0o755)

    # This child has only the stand-in on PATH, so even Docker calls reach a disposable process.
    # Stub server readiness and the host preflight, leaving parsing, dispatch and installers real.
    result = subprocess.run(
        [
            sys.executable,
            "-c",
            """
import sys
from unittest.mock import patch


def refuse_external_services(event, args):
    if event == "socket.connect" or (
        event == "subprocess.Popen" and args[0] not in {"code", "docker"}
    ):
        raise AssertionError(f"Unexpected external call: {event}")


sys.addaudithook(refuse_external_services)

if sys.argv[1:3] == ["run", "--agent"] and sys.argv[3] == "openhands":
    from dreamference.node.service_key import ServiceKey
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    ServiceKey.write("sk-ragon-fixture-local")
    ModelGateTls.ensure(names=["localhost"])

from dreamference.cli import main
from dreamference.runner.vllm_readiness_waiter import VLLMReadinessWaiter
from dreamference.vllm_server import SandboxPrerequisite, VLLMServerManager

with (
    patch.object(SandboxPrerequisite, "gate", return_value=True),
    patch.object(VLLMServerManager, "check_health", return_value=True),
    patch.object(VLLMReadinessWaiter, "served_model", return_value="fixture/model"),
):
    main(sys.argv[1:])
""",
            "run",
            "--agent",
            agent,
            "Example task",
        ],
        cwd=workspace,
        env={
            "HOME": str(home),
            "PATH": str(bin_dir),
            "PYTHONPATH": str(Path(__file__).resolve().parents[1]),
            "DREAMFERENCE_VLLM_HOST": "http://127.0.0.1:18000",
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )

    assert result.returncode == 0, result.stdout + result.stderr
    argv = [json.loads(line) for line in calls.read_text(encoding="utf-8").splitlines()]
    if program == "code":
        assert argv == [["--list-extensions"], install_args, [str(workspace)]]
    else:
        assert argv[:5] == [
            ["ps"],
            ["ps"],
            ["image", "inspect", "--format", "{{.Id}}", OPENHANDS_IMAGE],
            ["ps"],
            install_args,
        ]
    assert marker.read_text(encoding="utf-8") == install_args[1]
    assert rules.read_text(encoding="utf-8") == "# User rules\n"
    if agent == "continue":
        settings = json.loads(config.read_text(encoding="utf-8"))
        assert settings["allowAnonymousTelemetry"] is False
        assert [model["model"] for model in settings["models"]] == ["fixture/model"]
    else:
        assert config.read_text(encoding="utf-8") == original_config


def on_path(*names):
    return lambda name: f"/usr/bin/{name}" if name in names else None


@pytest.mark.parametrize("installer, extension, install, _", EXTENSIONS, ids=IDS)
def test_an_installed_extension_is_never_installed_again(
    monkeypatch, installer, extension, install, _
):
    calls = []

    def run(cmd, **k):
        calls.append(cmd)
        return subprocess.CompletedProcess(cmd, 0, f"ms-python.python\n{extension.upper()}\n", "")

    monkeypatch.setattr(shutil, "which", on_path("code"))
    monkeypatch.setattr(subprocess, "run", run)
    assert getattr(installer, install)() is True
    assert calls == [["code", "--list-extensions"]]


@pytest.mark.parametrize("installer, extension, install, _", EXTENSIONS, ids=IDS)
def test_vscodium_serves_when_vs_code_is_absent(monkeypatch, installer, extension, install, _):
    monkeypatch.setattr(shutil, "which", on_path("codium"))
    assert installer.get_vscode_executable() == "codium"
    assert installer.is_vscode_installed()


@pytest.mark.parametrize("installer, extension, install, listed", EXTENSIONS, ids=IDS)
def test_a_hanging_extension_list_counts_as_not_installed(
    monkeypatch, installer, extension, install, listed
):
    def hang(cmd, **k):
        raise subprocess.TimeoutExpired(cmd, 5)

    monkeypatch.setattr(shutil, "which", on_path("code"))
    monkeypatch.setattr(subprocess, "run", hang)
    assert getattr(installer, listed)() is False


@pytest.mark.parametrize("installer, extension, install, listed", EXTENSIONS, ids=IDS)
def test_a_failed_extension_probe_warns_and_counts_as_not_installed(
    monkeypatch, caplog, installer, extension, install, listed
):
    def broken(cmd, **k):
        raise OSError("probe failed")

    monkeypatch.setattr(shutil, "which", on_path("code"))
    monkeypatch.setattr(subprocess, "run", broken)
    assert getattr(installer, listed)() is False
    assert "probe failed" in caplog.text


@pytest.fixture
def docker(monkeypatch):
    """A Docker CLI whose answers the test sets per subcommand; records every call."""
    answers = {"ps": 0, "image": 1, "pull": 0}
    calls = []

    def run(cmd, **k):
        calls.append(cmd[1])
        answer = answers[cmd[1]]
        if isinstance(answer, Exception):
            raise answer
        if isinstance(answer, str):
            return subprocess.CompletedProcess(cmd, 0, answer, "")
        return subprocess.CompletedProcess(cmd, answer, "", "")

    monkeypatch.setattr(shutil, "which", on_path("docker"))
    monkeypatch.setattr(subprocess, "run", run)
    return answers, calls


def test_an_image_already_pulled_is_not_pulled_again(docker):
    answers, calls = docker
    answers["image"] = "sha256:abc\n"
    assert OpenHandsInstaller.pull_image_if_missing() is True
    assert "pull" not in calls


@pytest.mark.parametrize("code, available", [(0, True), (1, False)])
def test_the_pull_decides_whether_the_image_is_available(docker, code, available):
    answers, calls = docker
    answers["pull"] = code
    assert OpenHandsInstaller.pull_image_if_missing() is available
    assert calls[-1] == "pull"


def test_a_pull_that_cannot_run_is_a_failure_not_a_crash(docker, capsys):
    answers, _ = docker
    answers["pull"] = OSError("docker vanished")
    assert OpenHandsInstaller.pull_image_if_missing() is False
    assert "Failed to pull OpenHands image" in capsys.readouterr().out


def test_a_docker_that_does_not_answer_is_unavailable(docker):
    answers, calls = docker
    answers["ps"] = subprocess.TimeoutExpired("docker", 3)
    assert OpenHandsInstaller.is_docker_available() is False
    assert OpenHandsInstaller.pull_image_if_missing() is False
    assert "pull" not in calls


def test_an_image_lookup_that_fails_means_not_downloaded(docker):
    answers, _ = docker
    answers["image"] = OSError("socket closed")
    assert OpenHandsInstaller.is_image_downloaded() is False


@pytest.mark.parametrize("present", [True, False], ids=["present", "absent"])
def test_a_digest_pinned_image_is_found_by_its_pinned_name(docker, monkeypatch, present):
    def run(cmd, **kwargs):
        # `docker images -q` lists nothing for a reference by digest, pulled or not (#2376).
        if cmd == ["docker", "image", "inspect", "--format", "{{.Id}}", OPENHANDS_IMAGE]:
            code, out = (0, "sha256:abc\n") if present else (1, "")
            return subprocess.CompletedProcess(cmd, code, out, "")
        return subprocess.CompletedProcess(cmd, 0, "", "")

    monkeypatch.setattr(subprocess, "run", run)
    assert OpenHandsInstaller.is_image_downloaded() is present
