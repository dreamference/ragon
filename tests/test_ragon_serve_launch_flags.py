"""Which ragon-serve flags a recipe's fields turn on."""

import pytest
from test_ragon_serve_engine import _cut_setup, _engine_plan, flag

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware import get_model_launch_overrides, gpu_platform
from dreamference.hardware.gpu_platform import (
    PLATFORM_ENV,
    PLATFORM_GB10,
    PLATFORM_STRIX_HALO_LINUX,
)
from dreamference.hardware.hardware_manager import HardwareManager, HardwareTelemetry
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    ENGINE_SGLANG,
)
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.ragon_serve_launch_builder import (
    KV_PAGES_FEATURE,
    KV_PAGES_FLAG,
    RagonServeLaunchBuilder,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager


def _args(recipe, max_model_len=None):
    return RagonServeLaunchBuilder.server_args("org/model", recipe, 8000, max_model_len)


def test_a_drafter_without_a_block_size_gets_no_draft_block():
    args = _args({"speculative_config": {"model": "org/drafter"}})
    assert "--draft" in args and "--draft-block" not in args


def test_a_drafter_with_a_block_size_gets_both_flags():
    args = _args({"speculative_config": {"model": "org/drafter", "num_speculative_tokens": 4}})
    assert args[args.index("--draft-block") + 1] == "4"


def test_a_speculative_config_without_a_model_adds_no_drafter():
    args = _args({"speculative_config": {"num_speculative_tokens": 4}})
    assert "--draft" not in args and "--draft-block" not in args


def test_without_kv_pages_sessions_and_batch_are_not_passed():
    args = _args({"sessions": 4, "batch": 2})
    assert "--sessions" not in args and "--batch" not in args and KV_PAGES_FLAG not in args


def test_kv_pages_passes_only_the_counts_the_recipe_sets():
    args = _args({"engine_features": [KV_PAGES_FEATURE], "sessions": 4})
    assert args[args.index("--sessions") + 1] == "4"
    assert "--batch" not in args and KV_PAGES_FLAG in args
    args = _args({"engine_features": [KV_PAGES_FEATURE], "batch": 2})
    assert "--sessions" not in args and args[args.index("--batch") + 1] == "2"
    assert KV_PAGES_FLAG in args


def test_no_max_context_without_a_model_length():
    assert "--max-context" not in _args({})
    args = _args({}, max_model_len=4096)
    assert args[args.index("--max-context") + 1] == "4096"


# What `server start` gives ragon-serve on a DGX Spark: the command of the coding-task run that this
# default was chosen by, word for word, without the image and the box's own memory and CPU limits.
SPARK_COMMAND = (
    "ragon-serve --model /root/.cache/huggingface/hub/models--RadixArk--Qwen3.8-27B-NVFP4/snapshots/"
    "52d1adc5f38aa5ebf099c29ed7025ba34cfbb854 --served-model-name RadixArk/Qwen3.8-27B-NVFP4 "
    "--host 127.0.0.1 --port 18000 --max-context 196608 --draft /root/.cache/huggingface/hub/"
    "models--dreamference--qwen3.8-27b-dflash2-nvfp4-scalesearch/snapshots/models-2026-11-01 "
    "--draft-block 12 --sessions 3 --batch 3 --no-kv-pages --fair-pairing 0 --vision on "
    "--sparse-head-dir /root/.cache/huggingface/hub/models--dreamference--qwen3.8-27b-sparse-head/"
    "snapshots/models-2026-11-01 --graphs --pdl"
)
SPARK_ENV = {"VLLM_NO_USAGE_STATS=1", "DO_NOT_TRACK=1", "RAGON_STRUCTURED=0"}
FLAT = "--sessions 3 --batch 3 --no-kv-pages"
PAGED = "--sessions 10 --batch 8 --kv-pages --kv-pool-mb 32768"


def _command(monkeypatch, platform, engine=ENGINE_RAGON, **env):
    """The `docker run` words of a start behind the gate, `env` around it."""
    monkeypatch.setenv(PLATFORM_ENV, platform)
    for name in (
        "DREAMFERENCE_RAGON_PAGING",
        "DREAMFERENCE_RAGON_FAIR_PAIRING",
        "RAGON_STRUCTURED",
    ):
        monkeypatch.delenv(name, raising=False)
    for name, value in env.items():
        monkeypatch.setenv(name, value)
    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)
    monkeypatch.setattr(AdapterServing, "launch_adapters", lambda model: [])
    monkeypatch.setattr(ModelGate, "telemetry_volumes", list)
    return VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=engine, gate=True
    )


def _start(monkeypatch, platform, engine=ENGINE_RAGON, **env):
    """The container's variables and the server's words of that start."""
    cmd = _command(monkeypatch, platform, engine, **env)
    image = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, engine)["docker_image"]
    at = cmd.index(image)
    return {cmd[i + 1] for i in range(at) if cmd[i] == "-e"}, cmd[at + 1 :]


def test_a_dgx_spark_starts_flat_with_three_sessions_and_no_grammars(monkeypatch):
    assert _start(monkeypatch, PLATFORM_GB10) == (SPARK_ENV, SPARK_COMMAND.split())


def test_the_environment_turns_paging_and_the_grammars_back_on_each_for_itself(monkeypatch):
    paged = " ".join(SPARK_COMMAND.split()).replace(FLAT, PAGED).split()
    grammars = SPARK_ENV - {"RAGON_STRUCTURED=0"} | {"RAGON_STRUCTURED=1"}
    paging, structured = {"DREAMFERENCE_RAGON_PAGING": "1"}, {"RAGON_STRUCTURED": "1"}
    assert _start(monkeypatch, PLATFORM_GB10, **paging) == (SPARK_ENV, paged)
    assert _start(monkeypatch, PLATFORM_GB10, **structured) == (grammars, SPARK_COMMAND.split())
    assert _start(monkeypatch, PLATFORM_GB10, **paging, **structured) == (grammars, paged)
    # For paging any value but "0" and "1" is no answer. The grammar variable is the engine's own, and
    # it takes only "0" for off: the container gets the operator's value as it is.
    for value in ("0", "yes", ""):
        env = {"DREAMFERENCE_RAGON_PAGING": value, "RAGON_STRUCTURED": value}
        got = SPARK_ENV - {"RAGON_STRUCTURED=0"} | {f"RAGON_STRUCTURED={value}"}
        assert _start(monkeypatch, PLATFORM_GB10, **env) == (got, SPARK_COMMAND.split())


@pytest.mark.parametrize(("around", "want"), [(None, "1"), ("0", "0"), ("yes", "yes")])
def test_a_recipes_own_grammar_variable_beats_the_dgx_sparks_default(monkeypatch, around, want):
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    recipe["env"] = {**recipe.get("env", {}), "RAGON_STRUCTURED": "1"}
    monkeypatch.setattr(
        "dreamference.hardware.get_model_launch_overrides",
        lambda *a, **k: dict(recipe),
    )
    env = {} if around is None else {"RAGON_STRUCTURED": around}
    words = _command(monkeypatch, PLATFORM_GB10, **env)
    said = [w for w in words if w.startswith("RAGON_STRUCTURED=")]
    assert said == [f"RAGON_STRUCTURED={want}"]


def test_the_compatibility_note_and_the_help_name_the_default_and_both_ways_back(
    monkeypatch, capsys
):
    # A DGX Spark's memory: a machine too small for the model gets a refusal in place of the note.
    spark = HardwareTelemetry(
        is_gb10=True,
        gpu_name="NVIDIA GB10",
        driver_version="0",
        arch="aarch64",
        total_unified_memory_gb=128.0,
        available_memory_gb=110.0,
        used_memory_gb=18.0,
        vram_gb=0.0,
    )
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_GB10)
    monkeypatch.setattr(HardwareManager, "detect_gb10_hardware", classmethod(lambda cls: spark))
    note = HardwareManager.check_model_compatibility(DEFAULT_MODEL_ALIAS)[1]
    with pytest.raises(SystemExit):
        DreamferenceCLIController.build_parser().parse_args(["server", "start", "--help"])
    for text in (note, capsys.readouterr().out):
        words = " ".join(text.split())
        assert "three sessions" in words
        assert "DREAMFERENCE_RAGON_PAGING=1" in words and "RAGON_STRUCTURED=1" in words


@pytest.mark.parametrize("structured", ["", "0", "1"])
def test_no_other_platform_or_engine_gets_the_dgx_sparks_defaults(monkeypatch, structured):
    # A Strix Halo whose memory holds all ten sessions, so that nothing but the recipe decides.
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: 110.0)
    env, server = _start(monkeypatch, PLATFORM_STRIX_HALO_LINUX, RAGON_STRUCTURED=structured)
    assert PAGED in " ".join(server) and not any(e.startswith("RAGON_") for e in env)
    off = {"DREAMFERENCE_RAGON_PAGING": "0"}
    _, server = _start(monkeypatch, PLATFORM_STRIX_HALO_LINUX, **off)
    assert "--sessions 4 --batch 4 --no-kv-pages" in " ".join(server)
    env, _ = _start(monkeypatch, PLATFORM_GB10, ENGINE_SGLANG, RAGON_STRUCTURED=structured)
    assert not any(e.startswith("RAGON_") for e in env)


@pytest.mark.parametrize(
    ("available_gb", "sessions", "said"),
    [(110.0, None, ""), (85.0, 2, "Only 2 of 3 sessions fit in the memory available (85.0 GB)")],
)
def test_a_dgx_spark_short_of_memory_starts_fewer_than_three_and_says_so(
    monkeypatch, capsys, available_gb, sessions, said
):
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_GB10)
    mgr, _ = _cut_setup(monkeypatch, available_gb)
    monkeypatch.delenv("DREAMFERENCE_RAGON_PAGING", raising=False)
    asked, seen = [], {}

    def plan(image, model, recipe):
        asked.append(_engine_plan(recipe))
        return asked[-1]

    def stop(**launch):
        seen.update(launch)
        raise TypeError("stop")

    monkeypatch.setattr(mgr, "ragon_serve_plan", plan)
    monkeypatch.setattr(mgr, "build_launch_command", stop)
    with pytest.raises(TypeError, match="stop"):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    # Never the same plan twice: the search starts at what the launch asks for.
    assert [p["sessions"] for p in asked] == ([3, 2] if sessions else [3])
    assert seen["ragon_sessions"] == sessions
    monkeypatch.setattr(mgr, "is_docker_available", lambda: True)
    cmd = VLLMServerManager.build_launch_command(mgr, **seen)
    assert flag(cmd, "--sessions") == str(sessions or 3)
    out = capsys.readouterr().out
    assert said in out if said else "Only" not in out
