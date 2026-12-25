"""`[features] telemetry` reaches ragon-serve's command line, and only an image whose engine takes the flag."""

import json
import subprocess

import pytest

from dreamference.hardware.gpu_platform import (
    PLATFORM_ENV,
    PLATFORM_GB10,
    PLATFORM_STRIX_HALO_LINUX,
)
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_FEATURE_TELEMETRY,
    ENGINE_RAGON,
    ENGINE_SGLANG,
    QWEN38_RAGON_ENGINE_FEATURES,
    QWEN38_RAGON_HIP_IMAGE,
    QWEN38_RAGON_IMAGE,
    QWEN38_RAGON_IMAGE_TAKES_TELEMETRY,
    QWEN38_RAGON_RECIPE,
)
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

OLDER = [name for name in QWEN38_RAGON_ENGINE_FEATURES if name != ENGINE_FEATURE_TELEMETRY]
SAID = "Telemetry is on, but the engine starts without --telemetry"
CONFIGS = {
    "absent": None,
    "off": "[features]\ntelemetry = false\n",
    "a string": '[features]\ntelemetry = "true"\n',
}


@pytest.fixture
def node(tmp_path, monkeypatch):
    """switch(text, features): the user's config and what the GB10's pinned engine build can do."""
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_GB10)
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "s"))
    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)

    def switch(text, features):
        config = tmp_path / "config.toml"
        config.unlink(missing_ok=True)
        if text is not None:
            config.write_text(text)
        monkeypatch.setitem(QWEN38_RAGON_RECIPE, "engine_features", features)
        takes = ENGINE_FEATURE_TELEMETRY in features
        monkeypatch.setitem(QWEN38_RAGON_IMAGE_TAKES_TELEMETRY, QWEN38_RAGON_IMAGE, takes)

    return switch


ON = "[features]\ntelemetry = true\n"
KNOWS = [*OLDER, ENGINE_FEATURE_TELEMETRY]


def command(engine=ENGINE_RAGON, **more):
    return VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=engine, **more
    )


@pytest.mark.parametrize("gate", [True, False])
def test_on_the_engine_gets_the_writers_socket_and_nothing_else_changes(node, tmp_path, gate):
    node(None, OLDER)
    today = command(gate=gate)
    node(ON, KNOWS)
    cmd = command(gate=gate)
    assert cmd[-2:] == ["--telemetry", "/ragon-telemetry/engine.sock"]
    volumes = [
        *("-v", f"{tmp_path / 's' / 'dreamference' / 'logs' / 'telemetry'}:/ragon-telemetry:ro"),
        *("--tmpfs", "/ragon-telemetry/traces:ro,size=4k"),
    ]
    assert ModelGate.telemetry_volumes() == volumes
    at = cmd.index(volumes[1]) - 1
    assert cmd[at : at + 4] == volumes
    assert cmd[:at] + cmd[at + 4 : -2] == today


@pytest.mark.parametrize("text", CONFIGS.values(), ids=CONFIGS)
def test_off_the_command_line_is_the_one_of_an_engine_without_the_flag(node, tmp_path, text):
    node(None, OLDER)
    today = command()
    node(text, KNOWS)
    assert command() == today
    assert "telemetry" not in " ".join(today) and not (tmp_path / "s" / "dreamference").exists()


@pytest.mark.parametrize("engine", [ENGINE_RAGON, ENGINE_SGLANG])
def test_an_engine_without_the_flag_is_started_as_before(node, engine):
    node(None, OLDER)
    today = command(engine)
    node(ON, OLDER)
    assert command(engine) == today


OLD_IMAGE = QWEN38_RAGON_IMAGE.split("@")[0] + "@sha256:" + "0123" * 16
IMAGES = {
    "the other platform's pin": (PLATFORM_STRIX_HALO_LINUX, None),
    "an older image by name": (PLATFORM_GB10, OLD_IMAGE),
    "a tag": (PLATFORM_GB10, "ragon-serve:mine"),
    "the other pin by name": (PLATFORM_GB10, QWEN38_RAGON_HIP_IMAGE),
}


@pytest.mark.parametrize(("platform", "image"), IMAGES.values(), ids=IMAGES)
def test_only_the_image_that_takes_the_flag_gets_it(node, monkeypatch, platform, image):
    """The GB10 pin has moved to an engine that takes the flag, the image that starts has not."""
    monkeypatch.setitem(QWEN38_RAGON_IMAGE_TAKES_TELEMETRY, QWEN38_RAGON_HIP_IMAGE, False)
    monkeypatch.setenv(PLATFORM_ENV, platform)
    node(None, KNOWS)
    today = command(docker_image=image)
    assert (image or QWEN38_RAGON_HIP_IMAGE) in today
    node(ON, KNOWS)
    monkeypatch.setenv(PLATFORM_ENV, platform)
    assert command(docker_image=image) == today


def test_the_pins_move_apart(node, monkeypatch):
    """The HIP pin alone takes the flag: its command has it, the GB10's has not."""
    node(ON, OLDER)
    monkeypatch.setitem(QWEN38_RAGON_IMAGE_TAKES_TELEMETRY, QWEN38_RAGON_HIP_IMAGE, True)
    assert "--telemetry" not in command()
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)
    assert command()[-2:] == ["--telemetry", "/ragon-telemetry/engine.sock"]


class LaunchedError(Exception):
    """The engine's container would start now."""


@pytest.mark.parametrize(
    ("text", "build", "flag_and_lines"),
    [
        (ON, (KNOWS, None), (True, 0)),
        (ON, (OLDER, None), (False, 1)),
        (ON, (KNOWS, OLD_IMAGE), (False, 1)),
        (None, (OLDER, None), (False, 0)),
        (None, (KNOWS, None), (False, 0)),
    ],
    ids=["on", "on, older engine", "on, older image by name", "off, older engine", "off"],
)
def test_the_start_says_once_that_an_engine_does_not_take_the_flag(
    node, monkeypatch, capsys, text, build, flag_and_lines
):
    from test_ragon_serve_engine import _stub_start

    features, image = build
    mgr, launch = VLLMServerManager(), VLLMServerManager.build_launch_command
    _stub_start(monkeypatch, mgr, {})
    monkeypatch.setattr(mgr, "build_launch_command", lambda **kw: launch(mgr, **kw))
    monkeypatch.setattr(ModelGate, "start", classmethod(lambda cls, *a: True))
    monkeypatch.setattr(ModelGate, "write_served", classmethod(lambda cls, *a: None))
    started: list = []

    def run(cmd, **kw):
        return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

    def guard(self):
        started.append(True)
        raise LaunchedError

    monkeypatch.setattr("dreamference.vllm_server.vllm_server_manager.subprocess.run", run)
    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.MemoryPressureWatchdog.start", guard
    )
    node(text, features)
    with pytest.raises(LaunchedError):
        mgr.start_server(
            model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON, docker_image=image
        )
    out = capsys.readouterr().out
    line = next(row for row in out.splitlines() if "Starting GB10 vLLM Server" in row)
    assert started and ("--telemetry" in line, out.count(SAID)) == flag_and_lines


def test_the_memory_plan_is_asked_without_the_flag(node, monkeypatch):
    node(ON, KNOWS)
    seen: list = []
    plan = {"sessions": 1, "batch": 1, "max_context": 1, "planned_bytes": 1}

    def run(cmd, **kw):
        seen.append(cmd)
        return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(plan), stderr="")

    monkeypatch.setattr("dreamference.vllm_server.vllm_server_manager.subprocess.run", run)
    assert VLLMServerManager.ragon_serve_plan("image", DEFAULT_MODEL_ALIAS, QWEN38_RAGON_RECIPE)
    assert "--telemetry" not in seen[0]
