"""CI contract between the launch command and the parser shipped in each pinned engine image."""

import json
import os
import re
import subprocess
from pathlib import Path
from unittest.mock import Mock

import pytest

from dreamference.hardware import get_model_launch_overrides
from dreamference.hardware.gpu_platform import (
    PLATFORM_ENV,
    PLATFORM_GB10,
    PLATFORM_STRIX_HALO_LINUX,
)
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    QWEN38_RAGON_ENGINE_COMMIT,
    QWEN38_RAGON_HIP_ENGINE_COMMIT,
    QWEN38_RAGON_HIP_IMAGE,
    QWEN38_RAGON_IMAGE,
    QWEN38_RAGON_IMAGE_TAKES_TELEMETRY,
)
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.ragon_serve_launch_builder import (
    TELEMETRY_FLAG,
    RagonServeLaunchBuilder,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

ROOT = Path(__file__).resolve().parents[1]
PINS = {
    PLATFORM_GB10: (QWEN38_RAGON_ENGINE_COMMIT, QWEN38_RAGON_IMAGE),
    PLATFORM_STRIX_HALO_LINUX: (QWEN38_RAGON_HIP_ENGINE_COMMIT, QWEN38_RAGON_HIP_IMAGE),
}


@pytest.fixture(scope="module", params=PINS)
def platform(request) -> str:
    return request.param


@pytest.fixture(scope="module")
def parsed_flags(platform) -> set[str]:
    return flags_at(PINS[platform][0], "src/serve/main.cpp", '"unknown argument "')


def flags_at(pin: str, parser: str, end_marker: str) -> set[str]:
    engine = os.environ.get("RAGON_ENGINE_SOURCE", str(ROOT / "ragon-engine"))
    source = subprocess.check_output(["git", "-C", engine, "show", f"{pin}:{parser}"], text=True)
    # Only the argv dispatch counts. The usage string can still advertise a removed flag.
    source = re.sub(r"/\*.*?\*/|//[^\n]*", "", source, flags=re.DOTALL)
    _, start, dispatch = source.partition("std::string a = argv[i];")
    loop, end, _ = dispatch.partition(end_marker)
    assert start and end, "Cannot identify ragon-serve's argv dispatch at the image pin"
    conditions = re.findall(r"\bif\s*\(\s*(a\s*==[^)]*)\)", loop)
    return set(re.findall(r'\ba\s*==\s*"(--[\w-]+)"', " ".join(conditions)))


def assert_flags_parsed(args: list[str], parsed_flags: set[str]) -> None:
    emitted = {arg.partition("=")[0] for arg in args if arg.startswith("--")}
    assert emitted and not (emitted - parsed_flags), sorted(emitted - parsed_flags)


@pytest.mark.parametrize("paging", ["0", "1"])
@pytest.mark.parametrize("gate", [False, True])
def test_launch_flags(platform, parsed_flags, paging, gate, monkeypatch):
    monkeypatch.setenv(PLATFORM_ENV, platform)
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", paging)
    monkeypatch.setattr(AdapterServing, "launch_adapters", lambda *_a, **_k: [{"name": "example"}])
    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON, gate=gate
    )
    assert PINS[platform][1] in cmd
    args = RagonServeLaunchBuilder.server_args_of(cmd)
    assert args
    assert_flags_parsed(args, parsed_flags)


def test_each_pin_says_for_itself_whether_it_takes_the_telemetry_flag(platform, parsed_flags):
    takes = TELEMETRY_FLAG in parsed_flags
    assert QWEN38_RAGON_IMAGE_TAKES_TELEMETRY[PINS[platform][1]] == takes, (
        f"the engine of the {platform} pin {'takes' if takes else 'does not take'} {TELEMETRY_FLAG} and "
        "the registry says otherwise. An image may list telemetry only after tracker #1800: until then "
        "the writer refuses the spans of an engine that runs as root"
    )


def test_plan_only_flags(platform, parsed_flags, monkeypatch):
    monkeypatch.setenv(PLATFORM_ENV, platform)
    image = PINS[platform][1]
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    run = Mock(return_value=subprocess.CompletedProcess([], 0, stdout=""))
    monkeypatch.setattr(subprocess, "run", run)
    VLLMServerManager.ragon_serve_plan(image, DEFAULT_MODEL_ALIAS, recipe)
    run.assert_called_once()
    cmd = run.call_args.args[0]
    args = cmd[cmd.index(image) + 1 :]
    assert "--plan-only" in args
    assert_flags_parsed(args, parsed_flags)


def flags_in(path: str, start: str, end: str) -> list[str]:
    source = (ROOT / path).read_text(encoding="utf-8")
    _, found, rest = source.partition(start)
    body, closed, _ = rest.partition(end)
    assert found and closed, f"Cannot identify the node engine arguments in {path}"
    return re.findall(r'"(--[\w-]+)"', body)


@pytest.mark.parametrize(
    ("platform", "parser", "end_marker", "arguments"),
    [
        (
            "macos",
            "src/serve/metal_serve.mm",
            "else return usage();",
            [
                ("ragon-rs/src/metal_recipe.rs", "pub fn serve_args(", "\n    }"),
                ("ragon-rs/src/mac_engine.rs", "pub fn engine_command(", "\n}"),
            ],
        ),
        (
            "windows",
            "src/serve/main.cpp",
            '"unknown argument "',
            [("install.ps1", "function Get-DefaultEngineArgs(", "\n}")],
        ),
    ],
)
def test_native_node_arguments_are_parsed_by_the_shipped_engine(
    platform, parser, end_marker, arguments
):
    pin_file = ROOT / ".github" / f"release-engine-{platform}.json"
    pin = json.loads(pin_file.read_text(encoding="utf-8"))["engine_commit"]
    args = [flag for path, start, end in arguments for flag in flags_in(path, start, end)]
    assert_flags_parsed(args, flags_at(pin, parser, end_marker))
