"""Every container the product starts has its upstream's usage statistics switched off.

`_start_commands` finds each `docker run`, `docker create` and `podman run` argv in the package. Each
is either in `OPTED_OUT`, and then its argv must pass the shared opt-out before the image, or in
`NOTHING_TO_SWITCH_OFF` with the reason. A new container in neither table fails the first test.
"""

from __future__ import annotations

import ast
import json
import os
import re
import subprocess
import sys
from itertools import pairwise
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock

import pytest

from dreamference.chat import image_search_sidecar as image_module
from dreamference.chat.api_sidecar import SIDECARS
from dreamference.chat.api_sidecars import ApiSidecars
from dreamference.chat.image_search_sidecar import SIGLIP_CONTAINER_NAME, ImageSearchSidecar
from dreamference.chat.sidecar_network import SIDECAR_NETWORK
from dreamference.chat.speech_sidecar import STT_IMAGE, SpeechSidecar
from dreamference.runner import openhands_runner
from dreamference.vllm_server.diffusion_server_manager import DiffusionServerManager
from dreamference.vllm_server.vllm_server_manager import CONTAINER_TELEMETRY_OPT_OUT
from tests.fake_docker import FakeDocker

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / "dreamference"
SHARED_NAMES = {"CONTAINER_TELEMETRY_OPT_OUT", "TELEMETRY_OPT_OUT_ARGS"}

OPTED_OUT = {
    "chat/api_sidecars.py:run_command",
    "chat/image_search_sidecar.py:siglip_command",
    "chat/speech_sidecar.py:run_command",
    "hardware/model_downloader.py:tensorize_model",
    "runner/openhands_runner.py:run_session",
    "vllm_server/diffusion_server_manager.py:build_launch_command",
    "vllm_server/vllm_server_manager.py:_docker_run_prefix",
    "vllm_server/vllm_server_manager.py:probe_image",
}
OWN_CODE = "runs Ragon's own program, which reports nothing"
NEVER_STARTED = "created to copy files out, never started"
NO_NETWORK = "has no network"
NOT_A_CONTAINER = "npm or lego, not a container"
NOTHING_TO_SWITCH_OFF = {
    "chat/desktop_runner.py:build": NOT_A_CONTAINER,
    "chat/desktop_runner.py:run": NOT_A_CONTAINER,
    "chat/google_service.py:run_command": OWN_CODE,
    "chat/image_search_sidecar.py:run_command": OWN_CODE,
    "chat/matrix_homeserver.py:run_command": "Tuwunel's Sentry reports are off unless enabled",
    "chat/searxng_sidecar.py:run_command": "SearXNG has no usage statistics",
    "chat/searxng_sidecar.py:write_settings_as_owner": NO_NETWORK,
    "chat/speech_sidecar.py:weights_in_volume": NO_NETWORK,
    "forge/forge_container.py:docker": "passes on run_arguments' argv",
    "forge/forge_container.py:run_arguments": "the update check is off in forge_app_ini.py",
    "remote/cloud_task_sandbox.py:_container": NO_NETWORK,
    "remote/remote_box.py:relay_binary": NEVER_STARTED,
    "remote/remote_control_plane.py:run_command": "disableAnonymousMetrics in its config.yaml",
    "remote/remote_public_certificate.py:obtain": NOT_A_CONTAINER,
    "runner/codex_branded_builder.py:build_web_ui": NOT_A_CONTAINER,
    "swe_bench/swe_bench_code_index.py:copy_testbed": NEVER_STARTED,
    "swe_bench/swe_bench_image_builder.py:agent_check": NO_NETWORK,
    "swe_bench/swe_bench_instance_run.py:_start_container": OWN_CODE,
    "vllm_server/model_gate.py:run_command": OWN_CODE,
    "vllm_server/sglang_runtime_patcher.py:extract": NEVER_STARTED,
    "vllm_server/vllm_server_manager.py:_reset_stale_compile_cache": "runs rm",
    "vllm_server/vllm_server_manager.py:ragon_serve_plan": OWN_CODE,
}


def _starts_container(node: ast.List) -> bool:
    """`["docker", "run", ...]`, `[program, "run", ...]` or, for a helper, `["run", ...]`."""
    words = [item.value if isinstance(item, ast.Constant) else None for item in node.elts[:2]]
    verbs = ("run", "create")
    if len(words) == 2 and words[1] in verbs:
        return words[0] in ("docker", "podman", None)
    return bool(words) and words[0] in verbs


def _start_commands() -> dict[str, list[ast.AST]]:
    """The functions of the package that start or create a container, by `file:function`."""
    found: dict[str, list[ast.AST]] = {}

    def visit(node: ast.AST, function: ast.AST, path: str) -> None:
        if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef):
            function = node
        if isinstance(node, ast.List) and _starts_container(node):
            name = getattr(function, "name", "<module>")
            found.setdefault(f"{path}:{name}", []).append(function)
        for child in ast.iter_child_nodes(node):
            visit(child, function, path)

    for file in sorted(PACKAGE.rglob("*.py")):
        tree = ast.parse(file.read_text(encoding="utf-8"))
        visit(tree, tree, file.relative_to(PACKAGE).as_posix())
    return found


def _assert_opted_out(argv: list[str], image: str, *more: str) -> None:
    """Every opt-out is an `-e NAME=value` pair before the image, where Docker reads it."""
    options = argv[: argv.index(image)]
    pairs = {value for flag, value in pairwise(options) if flag == "-e"}
    wanted = {f"{name}={value}" for name, value in CONTAINER_TELEMETRY_OPT_OUT.items()}
    assert wanted | set(more) <= pairs, argv


def test_every_container_start_is_opted_out_or_says_why_not() -> None:
    commands = _start_commands()
    assert set(commands) == OPTED_OUT | set(NOTHING_TO_SWITCH_OFF)
    missing = [
        key
        for key in sorted(OPTED_OUT)
        for function in commands[key]
        if not any(
            isinstance(node, ast.Name) and node.id in SHARED_NAMES for node in ast.walk(function)
        )
    ]
    assert not missing, f"containers started without the telemetry opt-out: {missing}"


def test_no_rust_program_starts_a_container() -> None:
    start = re.compile(r'Command::new\("(?:docker|podman)"\)[^;]{0,200}?"(?:run|create)"')
    found = [
        path.relative_to(ROOT).as_posix()
        for folder in ("ragon-rs", "ragon-code-rs")
        for path in sorted((ROOT / folder).glob("**/src/**/*.rs"))
        if "target" not in path.relative_to(ROOT).parts
        and start.search(path.read_text(encoding="utf-8"))
    ]
    assert not found, f"give these containers the telemetry opt-out and a test: {found}"


def test_the_siglip_container_is_opted_out() -> None:
    _assert_opted_out(ImageSearchSidecar.siglip_command(), image_module.SIGLIP_IMAGE)


def test_the_speech_container_is_opted_out() -> None:
    _assert_opted_out(SpeechSidecar.run_command(), STT_IMAGE)


@pytest.mark.parametrize("sidecar", SIDECARS, ids=lambda sidecar: sidecar.name)
def test_the_containers_of_the_api_are_opted_out(sidecar) -> None:
    # They run the speech image too (#921).
    _assert_opted_out(ApiSidecars.run_command(sidecar), STT_IMAGE)


def test_the_diffusion_container_is_opted_out(monkeypatch) -> None:
    monkeypatch.setattr(DiffusionServerManager, "resolve_docker_image", lambda *_: "an-image")
    argv = DiffusionServerManager().build_launch_command("tiny", "main", 8001)
    _assert_opted_out(argv, "an-image")


def test_the_openhands_container_is_opted_out(monkeypatch, tmp_path) -> None:
    assert _openhands_command(monkeypatch, tmp_path)


def _openhands_command(monkeypatch, tmp_path) -> list[str]:
    """The command OpenHands' container runs, once its options and image were checked."""
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(openhands_runner, "VLLMServerManager", MagicMock())
    monkeypatch.setattr(openhands_runner, "OpenHandsInstaller", MagicMock())
    waiter = MagicMock()
    waiter.served_model.return_value = "m"
    monkeypatch.setattr(openhands_runner, "VLLMReadinessWaiter", waiter)
    run = MagicMock()
    run.call.return_value = 0
    monkeypatch.setattr(openhands_runner, "subprocess", run)
    config = SimpleNamespace(vllm_host="http://node-a.example.invalid:8000", model="m")
    assert openhands_runner.OpenHandsRunner(config).run_session() == 0
    argv = run.call.call_args.args[0]
    image = openhands_runner.OPENHANDS_IMAGE
    assert re.search(r"@sha256:[0-9a-f]{64}$", image), "the switch is proven for one image only"
    # browser_use, a library in the image, has a PostHog client of its own and reads its own name.
    # The new conversations' sandboxes take no variables from here, so those are off.
    _assert_opted_out(
        argv,
        image,
        "OPENHANDS_CONFIG_CLS=ragon_openhands_config.NoStatistics",
        "ANONYMIZED_TELEMETRY=false",
        "ENABLE_V1=0",
    )
    # The sandboxes it starts itself get theirs through its settings, read with literal_eval.
    name = "SANDBOX_RUNTIME_STARTUP_ENV_VARS="
    sandbox = next(word for word in argv if word.startswith(name)).removeprefix(name)
    passed_on = {**CONTAINER_TELEMETRY_OPT_OUT, "ANONYMIZED_TELEMETRY": "false"}
    assert ast.literal_eval(sandbox) == passed_on
    return argv[argv.index(image) + 1 :]


# What the pinned image does with its configuration class (openhands/server/config/server_config.py
# and utils/import_utils.py): its web page starts PostHog with the key this returns, if there is one.
OPENHANDS_SERVER = """
import importlib, json, os, sys
class ServerConfig:
    config_cls = os.environ.get("OPENHANDS_CONFIG_CLS", None)
    posthog_client_key = "phc_upstream"
    def verify_config(self):
        if self.config_cls:
            raise ValueError("Unexpected config path provided")
    def get_config(self):
        return {"POSTHOG_CLIENT_KEY": self.posthog_client_key}
if __name__ == "__main__":
    from openhands.server.config.server_config import ServerConfig
    module, name = os.environ["OPENHANDS_CONFIG_CLS"].rsplit(".", 1)
    chosen = getattr(importlib.import_module(module), name)
    assert issubclass(chosen, ServerConfig)
    config = chosen()
    config.verify_config()
    print(json.dumps([config.get_config(), sys.argv[1:]]))
"""


@pytest.mark.skipif(os.name == "nt", reason="the command runs in a Linux container's sh")
def test_the_openhands_page_gets_no_posthog_key(monkeypatch, tmp_path) -> None:
    """Runs the container's own command against a stand-in for the image's server (#2341)."""
    command = _openhands_command(monkeypatch, tmp_path)
    app = tmp_path / "app"
    server = app / "openhands" / "server" / "config" / "server_config.py"
    server.parent.mkdir(parents=True)
    server.write_text(OPENHANDS_SERVER)
    uvicorn = tmp_path / "bin" / "uvicorn"
    uvicorn.parent.mkdir()
    uvicorn.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{server}" "$@"\n')
    uvicorn.chmod(0o755)
    done = subprocess.run(
        [word.replace("/app/", f"{app}/") for word in command],
        env={
            "PATH": f"{uvicorn.parent}:/usr/bin:/bin",
            "PYTHONPATH": str(app),
            "OPENHANDS_CONFIG_CLS": "ragon_openhands_config.NoStatistics",
        },
        capture_output=True,
        text=True,
        check=True,
    )
    config, arguments = json.loads(done.stdout)
    assert config == {"POSTHOG_CLIENT_KEY": ""}
    # The image's own command, which this one replaces.
    listen = ["openhands.server.listen:app", "--host", "0.0.0.0", "--port", "3000"]
    assert arguments == listen


@pytest.mark.parametrize("status", ["running", "exited"])
def test_a_siglip_container_from_an_older_version_is_replaced(
    tmp_path, monkeypatch, status
) -> None:
    docker = FakeDocker.install(tmp_path / "docker", monkeypatch)
    subprocess.run(["docker", "network", "create", SIDECAR_NETWORK], check=True)
    old = ["docker", "run", "-d", "--name", SIGLIP_CONTAINER_NAME, "--network", SIDECAR_NETWORK]
    subprocess.run([*old, image_module.SIGLIP_IMAGE], check=True)
    state = docker.root / "state.json"
    state.write_text(state.read_text().replace('"running"', json.dumps(status)))

    assert ImageSearchSidecar.start_siglip()
    runs = [argv for argv in docker.argv() if argv[0] == "run"]
    assert len(runs) == 2, "the container without the opt-out was kept"
    _assert_opted_out(runs[1], image_module.SIGLIP_IMAGE)

    assert ImageSearchSidecar.start_siglip()
    assert len([argv for argv in docker.argv() if argv[0] == "run"]) == 2, "replaced again"
