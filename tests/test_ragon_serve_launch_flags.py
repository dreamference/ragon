"""Which ragon-serve flags a recipe's fields turn on."""

import sys
from pathlib import Path
from types import SimpleNamespace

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
    QWEN38_RAGON_HIP_IMAGE,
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
CONTAINER_ENV = ("VLLM_NO_USAGE_STATS=1", "DO_NOT_TRACK=1")
FLAT = "--sessions 3 --batch 3 --no-kv-pages"
PAGED = "--sessions 10 --batch 8 --kv-pages --kv-pool-mb 32768"
STRIX_COMMAND = SPARK_COMMAND.replace("--vision on", "--vision off")


def _command(monkeypatch, platform, engine=ENGINE_RAGON, docker_image=None, **env):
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
    monkeypatch.setattr(AdapterServing, "launch_adapters", lambda *_a, **_k: [])
    monkeypatch.setattr(ModelGate, "telemetry_volumes", list)
    return VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=engine, docker_image=docker_image, gate=True
    )


def _start(monkeypatch, platform, engine=ENGINE_RAGON, **env):
    """The container's variables and the server's words of that start."""
    cmd = _command(monkeypatch, platform, engine, **env)
    image = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, engine)["docker_image"]
    at = cmd.index(image)
    return tuple(cmd[i + 1] for i in range(at) if cmd[i] == "-e"), cmd[at + 1 :]


def test_a_dgx_spark_starts_flat_with_three_sessions_and_engine_grammar_defaults(monkeypatch):
    # A previous launch's operator override must not become the next launch's default.
    _start(monkeypatch, PLATFORM_GB10, RAGON_STRUCTURED="1")
    assert _start(monkeypatch, PLATFORM_GB10) == (CONTAINER_ENV, SPARK_COMMAND.split())


def test_the_spark_grammar_default_matches_the_pinned_engine(monkeypatch):
    env, _ = _start(monkeypatch, PLATFORM_GB10)
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    # These are the reviewed pin/default pairs. Git hashes have no chronological ordering.
    expected = {
        "242c6dde6bea2b5109533d5bc8df8a0d813cb55c": ("RAGON_STRUCTURED=0",),
        "56c8d07cd8a24f55fe6be603b587198612ec76ac": (),
        "43373cc6e86300c4b76f1c0810bfbc8b953993a0": (),
        "236c0e54ae417720cdeb8b427aadd07c364a9e79": (),
    }
    assert (
        tuple(e for e in env if e.partition("=")[0] == "RAGON_STRUCTURED")
        == expected[recipe["engine_commit"]]
    )


@pytest.mark.parametrize("paging", ["0", "1", "yes", ""])
def test_the_spark_paging_switch_leaves_grammar_selection_to_the_engine(monkeypatch, paging):
    env = {"DREAMFERENCE_RAGON_PAGING": paging}
    command = SPARK_COMMAND.replace(FLAT, PAGED) if paging == "1" else SPARK_COMMAND
    assert _start(monkeypatch, PLATFORM_GB10, **env) == (CONTAINER_ENV, command.split())


@pytest.mark.parametrize("value", ["0", "1", "yes", ""])
@pytest.mark.parametrize("paging", ["0", "1"])
def test_the_spark_passes_the_operators_grammar_value_for_one_launch(monkeypatch, value, paging):
    command = SPARK_COMMAND.replace(FLAT, PAGED) if paging == "1" else SPARK_COMMAND
    env = {"DREAMFERENCE_RAGON_PAGING": paging, "RAGON_STRUCTURED": value}
    assert _start(monkeypatch, PLATFORM_GB10, **env) == (
        (*CONTAINER_ENV, f"RAGON_STRUCTURED={value}"),
        command.split(),
    )


@pytest.mark.parametrize(("around", "want"), [(None, "1"), ("0", "0"), ("yes", "yes")])
def test_the_spark_uses_the_recipes_grammar_value_unless_the_operator_sets_one(
    monkeypatch, around, want
):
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


# The image pinned before engine 56c8d07c: its engine holds every request that offers tools to a
# grammar unless told not to. The other one stands for any image a user names.
PREVIOUS_IMAGE = (
    "ghcr.io/dreamference/ragon-serve@sha256:"
    "e5eec3326dff22f04a86467b62b7726fcb93e9369c9455a7378c30a7edc25a41"
)
ANOTHER_IMAGE = "ghcr.io/example/ragon-serve:local"


def _grammar_words(monkeypatch, platform, image, **env):
    """The grammar variables a start with `--docker-image` puts into the container."""
    cmd = _command(monkeypatch, platform, docker_image=image, **env)
    before = cmd[: cmd.index(image)]
    return [w for w in before if w.startswith("RAGON_STRUCTURED=")]


@pytest.mark.parametrize("image", [PREVIOUS_IMAGE, ANOTHER_IMAGE])
@pytest.mark.parametrize(
    ("own", "around", "want"),
    [(None, None, "0"), ("1", None, "1"), (None, "1", "1"), ("1", "0", "0"), (None, "", "")],
)
def test_the_spark_starts_an_image_of_another_engine_without_grammars(
    monkeypatch, image, own, around, want
):
    if own is not None:
        recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
        recipe["env"] = {**recipe.get("env", {}), "RAGON_STRUCTURED": own}
        monkeypatch.setattr(
            "dreamference.hardware.get_model_launch_overrides", lambda *a, **k: dict(recipe)
        )
    env = {} if around is None else {"RAGON_STRUCTURED": around}
    assert _grammar_words(monkeypatch, PLATFORM_GB10, image, **env) == [f"RAGON_STRUCTURED={want}"]


def test_the_pinned_image_named_by_hand_starts_on_a_spark_as_without_the_option(monkeypatch):
    pinned = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)["docker_image"]
    assert _grammar_words(monkeypatch, PLATFORM_GB10, pinned) == []
    assert _command(monkeypatch, PLATFORM_GB10, docker_image=pinned) == _command(
        monkeypatch, PLATFORM_GB10
    )


@pytest.mark.parametrize("image", [PREVIOUS_IMAGE, ANOTHER_IMAGE])
def test_a_strix_halo_gets_no_grammar_variable_for_a_named_image(monkeypatch, image):
    assert _grammar_words(monkeypatch, PLATFORM_STRIX_HALO_LINUX, image) == []


@pytest.mark.parametrize("source", ["help", "compatibility note"])
def test_spark_start_guidance_keeps_the_paging_switch_and_explicit_grammars(
    monkeypatch, capsys, source
):
    if source == "help":
        with pytest.raises(SystemExit) as result:
            DreamferenceCLIController.build_parser().parse_args(["server", "start", "--help"])
        assert result.value.code == 0
        text = capsys.readouterr().out
    else:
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
        text = HardwareManager.check_model_compatibility(DEFAULT_MODEL_ALIAS)[1]
    words = " ".join(text.split())
    assert "three sessions" in words and "DREAMFERENCE_RAGON_PAGING=1" in words
    assert "RAGON_STRUCTURED=0" in words
    for stale in ("not enforced", "without grammars", "no grammars"):
        assert stale not in words.lower()


@pytest.mark.skipif(
    sys.platform == "win32", reason="a Linux docker command with Linux volume paths"
)
@pytest.mark.parametrize("structured", [None, "", "0", "1"])
def test_strix_keeps_its_paged_command_byte_for_byte(monkeypatch, tmp_path, structured):
    # Hold the box-dependent inputs fixed. The release pin supplies the image.
    monkeypatch.setattr("os.cpu_count", lambda: 10)
    monkeypatch.setattr(
        HardwareManager,
        "detect_gb10_hardware",
        lambda: SimpleNamespace(total_unified_memory_gb=128.0),
    )
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: 110.0)
    monkeypatch.setattr("dreamference.config.container_restart.STATE", tmp_path)
    monkeypatch.setenv("HF_HOME", str(tmp_path))
    monkeypatch.setenv("HF_HUB_CACHE", str(tmp_path / "hub"))
    env = {} if structured is None else {"RAGON_STRUCTURED": structured}
    command = _command(monkeypatch, PLATFORM_STRIX_HALO_LINUX, **env)
    prefix = (
        "docker run --log-driver json-file --log-opt max-size=20m --log-opt max-file=5 "
        "--log-opt compress=true --ulimit core=0 --label ragon.component=engine --ipc=host "
        "--network host --restart unless-stopped --name dreamference-vllm-8000 "
        "--device /dev/kfd --device /dev/dri --group-add video --group-add render "
        "--security-opt seccomp=unconfined --ipc=host --ulimit memlock=-1 --cpus=7.0 "
        "--memory=88g --memory-swap=88g --oom-score-adj=800"
    )
    assert command == [
        *prefix.split(),
        "-v",
        f"{tmp_path}:/root/.cache/huggingface",
        "-v",
        f"{Path.home()}/.cache/dreamference:/root/.cache/dreamference",
        "-e",
        "VLLM_NO_USAGE_STATS=1",
        "-e",
        "DO_NOT_TRACK=1",
        QWEN38_RAGON_HIP_IMAGE,
        *STRIX_COMMAND.replace(FLAT, PAGED).split(),
    ]


def test_strix_paging_off_keeps_four_flat_sessions(monkeypatch):
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: 110.0)
    _, server = _start(monkeypatch, PLATFORM_STRIX_HALO_LINUX, DREAMFERENCE_RAGON_PAGING="0")
    assert server == STRIX_COMMAND.replace(FLAT, "--sessions 4 --batch 4 --no-kv-pages").split()


@pytest.mark.parametrize("value", ["", "0", "1"])
def test_sglang_ignores_the_spark_grammar_switch(monkeypatch, value):
    assert _command(monkeypatch, PLATFORM_GB10, ENGINE_SGLANG, RAGON_STRUCTURED=value) == _command(
        monkeypatch, PLATFORM_GB10, ENGINE_SGLANG
    )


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
