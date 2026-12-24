"""CI contract between the launch command and the parser shipped in the engine image."""

import re
import subprocess
from pathlib import Path
from unittest.mock import Mock

import pytest

from dreamference.hardware import get_model_launch_overrides
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_FEATURE_TELEMETRY,
    ENGINE_RAGON,
    QWEN38_RAGON_ENGINE_COMMIT,
    QWEN38_RAGON_ENGINE_FEATURES,
    QWEN38_RAGON_IMAGE,
)
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.ragon_serve_launch_builder import (
    TELEMETRY_FLAG,
    RagonServeLaunchBuilder,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager


@pytest.fixture(scope="module")
def parsed_flags() -> set[str]:
    engine = Path(__file__).resolve().parents[1] / "ragon-engine"
    source = subprocess.check_output(
        ["git", "-C", str(engine), "show", f"{QWEN38_RAGON_ENGINE_COMMIT}:src/serve/main.cpp"],
        text=True,
    )
    # Only the argv dispatch counts. The usage string can still advertise a removed flag.
    source = re.sub(r"/\*.*?\*/|//[^\n]*", "", source, flags=re.DOTALL)
    _, start, dispatch = source.partition("std::string a = argv[i];")
    loop, end, _ = dispatch.partition('"unknown argument "')
    assert start and end, "Cannot identify ragon-serve's argv dispatch at the image pin"
    conditions = re.findall(r"\bif\s*\(\s*(a\s*==[^)]*)\)", loop)
    return set(re.findall(r'\ba\s*==\s*"(--[\w-]+)"', " ".join(conditions)))


def assert_flags_parsed(args: list[str], parsed_flags: set[str]) -> None:
    emitted = {arg.partition("=")[0] for arg in args if arg.startswith("--")}
    assert emitted and not (emitted - parsed_flags), sorted(emitted - parsed_flags)


@pytest.mark.parametrize("paging", ["0", "1"])
@pytest.mark.parametrize("gate", [False, True])
def test_launch_flags(parsed_flags, paging, gate, monkeypatch):
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", paging)
    monkeypatch.setattr(AdapterServing, "launch_adapters", lambda model: [{"name": "example"}])
    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON, gate=gate
    )
    args = RagonServeLaunchBuilder.server_args_of(cmd)
    assert args
    assert_flags_parsed(args, parsed_flags)


def test_the_features_name_telemetry_when_the_pin_takes_its_flag(parsed_flags):
    assert (ENGINE_FEATURE_TELEMETRY in QWEN38_RAGON_ENGINE_FEATURES) == (
        TELEMETRY_FLAG in parsed_flags
    )


def test_plan_only_flags(parsed_flags, monkeypatch):
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    run = Mock(return_value=subprocess.CompletedProcess([], 0, stdout=""))
    monkeypatch.setattr(subprocess, "run", run)
    VLLMServerManager.ragon_serve_plan(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe)
    run.assert_called_once()
    cmd = run.call_args.args[0]
    args = cmd[cmd.index(QWEN38_RAGON_IMAGE) + 1 :]
    assert "--plan-only" in args
    assert_flags_parsed(args, parsed_flags)
