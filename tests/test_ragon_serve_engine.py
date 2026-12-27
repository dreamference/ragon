"""ragon-engine's ragon-serve beside SGLang for the default model.

ragon-engine specs/DREAMFERENCE_RAGON_ENGINE_INTEGRATION.md §12: the registry names the engine, the
launch builder emits only what follows the image, and the container comes from the same `docker run`
prefix as every engine, so host safety does not depend on the engine. Nothing here runs Docker or
reaches a model server: the commands are built and compared, and start_server's steps are stubbed.
"""

import re
from pathlib import Path

import pytest

from dreamference.config.dreamference_config import DreamferenceConfig
from dreamference.hardware import (
    ModelMatrixRegistry,
    get_model_launch_overrides,
    model_key_for_served_id,
)
from dreamference.hardware.hardware_telemetry import HardwareTelemetry
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    ENGINE_SGLANG,
    QWEN38_RAGON_ENGINE_COMMIT,
    QWEN38_RAGON_FLAT_BATCH,
    QWEN38_RAGON_FLAT_CONTEXT,
    QWEN38_RAGON_FLAT_SESSIONS,
    QWEN38_RAGON_IMAGE,
    QWEN38_RAGON_KV_POOL_MB,
    QWEN38_RAGON_SESSIONS,
    QWEN38_SGLANG_IMAGE,
    QWEN38_SPARSE_HEAD_ASSET,
    qwen38_ragon_layout,
)
from dreamference.vllm_server.ragon_serve_launch_builder import (
    RAGON_SERVE_PROGRAM,
    RagonServeLaunchBuilder,
)
from dreamference.vllm_server.sglang_launch_builder import SGLangLaunchBuilder
from dreamference.vllm_server.vllm_server_manager import (
    RAGON_SERVE_HOST_RESERVE_GB,
    VLLMServerManager,
)

SERVED_ID = "RadixArk/Qwen3.8-27B-NVFP4"
DOCKERFILE = Path(__file__).resolve().parent.parent / "docker" / "ragon-serve" / "Dockerfile"
REAL_IS_DOCKER_AVAILABLE = VLLMServerManager.is_docker_available


@pytest.fixture(autouse=True)
def _docker_stand_in(monkeypatch: pytest.MonkeyPatch) -> None:
    """Stand in for Docker on every host: nothing in this module talks to a Docker daemon."""
    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)


def split_at_image(cmd: list[str], image: str) -> tuple[list[str], list[str]]:
    """The docker prefix before the image, and the server's command after it."""
    at = cmd.index(image)
    return cmd[:at], cmd[at + 1 :]


def flag(args: list[str], name: str) -> str:
    """The value after `name`."""
    return args[args.index(name) + 1]


def test_ragon_serve_is_the_default_and_sglang_is_the_fallback():
    # The owner's decisions: ragon-serve is the default in 0.9.0 with four
    # sessions at the full context; LoRA stays on SGLang.
    assert ModelMatrixRegistry.engines(DEFAULT_MODEL_ALIAS) == [ENGINE_RAGON, ENGINE_SGLANG]
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS)
    assert recipe["engine"] == ENGINE_RAGON and recipe["docker_image"] == QWEN38_RAGON_IMAGE
    assert "lora" not in recipe
    # Naming the default's own engine is the default recipe.
    assert get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON) == recipe
    sglang = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_SGLANG)
    assert sglang["engine"] == ENGINE_SGLANG and sglang["docker_image"] == QWEN38_SGLANG_IMAGE
    assert sglang["chat_template_patches"] and sglang["runtime_patches"] and sglang["lora"]
    with pytest.raises(ValueError, match="engines: ragon, sglang"):
        get_model_launch_overrides(DEFAULT_MODEL_ALIAS, "vllm")


def test_the_image_is_pinned_by_digest_and_the_engine_commit_is_a_full_hash():
    # Another agent fetches files by this field (only for engines at or after a commit), so it
    # must be the full hash an ancestry check takes.
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert recipe["engine_commit"] == QWEN38_RAGON_ENGINE_COMMIT
    # The pinned engine has the page pool and the sparse head; paging on, fair pairing off.
    assert recipe["engine_features"] == [
        "kv-pages",
        "sparse-head",
        "paging-switch",
        "fair-pairing",
        "lora-adapters",
        "telemetry",
    ]
    # A DGX Spark starts flat, three sessions; the paged layout stays for PAGING=1.
    assert recipe["kv_pages"] is False and "structured_output" not in recipe
    assert (recipe["flat_sessions"], recipe["flat_batch"]) == (3, 3)
    assert (recipe["sessions"], recipe["batch"]) == (10, 8)
    assert re.fullmatch(r"[0-9a-f]{40}", QWEN38_RAGON_ENGINE_COMMIT)
    assert re.fullmatch(
        r"ghcr\.io/dreamference/ragon-serve@sha256:[0-9a-f]{64}", QWEN38_RAGON_IMAGE
    )
    assert recipe["docker_image"] == QWEN38_RAGON_IMAGE


def test_both_engines_serve_the_same_checkpoint_and_context():
    ragon = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    sglang = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_SGLANG)
    assert ragon["revision"] == sglang["revision"]
    assert sglang["max_model_len"] == 262144
    # Flat or paged, a session has the flat context (four flat sessions share three full contexts'
    # positions). The pool is the one the recipe was gated with: 8,192 pages of 64 (4 MiB each).
    assert ragon["max_model_len"] == QWEN38_RAGON_FLAT_CONTEXT
    assert QWEN38_RAGON_FLAT_CONTEXT * 4 == 262144 * 3 and QWEN38_RAGON_FLAT_CONTEXT % 2048 == 0
    assert QWEN38_RAGON_KV_POOL_MB // 4 == 8192 and ragon["kv_pool_mb"] == QWEN38_RAGON_KV_POOL_MB
    assert ragon["speculative_config"]["num_speculative_tokens"] == 12
    # The same memory envelope: the container cap does not change with the engine.
    assert ragon["gpu_memory_utilization"] == sglang["gpu_memory_utilization"]
    assert ragon["container_headroom_gb"] == sglang["container_headroom_gb"]


def test_ragon_serve_runs_inside_the_same_guarded_container_with_the_nights_flags():
    cmd = VLLMServerManager().build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON)
    prefix, server = split_at_image(cmd, QWEN38_RAGON_IMAGE)
    sglang_prefix, _ = split_at_image(
        VLLMServerManager().build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=ENGINE_SGLANG),
        QWEN38_SGLANG_IMAGE,
    )

    # The engine-independent part is the same: name, cgroup cap, CPU limit, OOM score, mounts.
    shared = [
        a
        for a in sglang_prefix
        if not a.startswith(("HF_HUB_OFFLINE", "TORCHINDUCTOR", "HF_TOKEN", "SGLANG_"))
    ]
    assert all(a in prefix for a in shared if not a.endswith(":ro") and "sglang-patches" not in a)
    assert prefix[:2] == ["docker", "run"] and flag(prefix, "--name") == "dreamference-vllm-8000"
    assert "--oom-score-adj=800" in prefix and "--gpus" in prefix
    assert "--entrypoint" not in prefix

    # The engine A/B launch (scripts/engine_ab_remote.sh), on Ragon's pinned files.
    assert server[0] == RAGON_SERVE_PROGRAM
    assert flag(server, "--model").endswith(
        "models--RadixArk--Qwen3.8-27B-NVFP4/snapshots/52d1adc5f38aa5ebf099c29ed7025ba34cfbb854"
    )
    assert flag(server, "--served-model-name") == SERVED_ID
    assert flag(server, "--max-context") == str(QWEN38_RAGON_FLAT_CONTEXT)
    assert flag(server, "--draft-block") == "12"
    assert "--graphs" in server and "--pdl" in server
    # Flags ragon-serve does not have exit it with status 2 (`unknown argument`).
    for absent in (
        "--chat-template",
        "--api-key",
        "--sleep-on-idle",
        "--mem-fraction-static",
        "--tool-call-parser",
        "--revision",
        "--trust-remote-code",
    ):
        assert absent not in server


def test_behind_the_gate_ragon_serve_listens_on_loopback_and_the_gate_runs_in_its_image():
    from dreamference.vllm_server.model_gate import ModelGate

    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, gate=True, engine=ENGINE_RAGON
    )
    _, server = split_at_image(cmd, QWEN38_RAGON_IMAGE)
    assert flag(server, "--host") == "127.0.0.1"
    assert flag(server, "--port") == str(ModelGate.engine_port(8000))
    # The gate runs `python3` in the engine's image, which is why the image carries python3.
    gate = ModelGate.run_command(8000, QWEN38_RAGON_IMAGE)
    assert gate[gate.index(QWEN38_RAGON_IMAGE) - 1] == "python3"
    assert re.search(r"^\s+python3 \\$", DOCKERFILE.read_text(encoding="utf-8"), re.M)

    open_cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, gate=False, engine=ENGINE_RAGON
    )
    _, open_server = split_at_image(open_cmd, QWEN38_RAGON_IMAGE)
    assert flag(open_server, "--host") == "0.0.0.0" and flag(open_server, "--port") == "8000"


def test_an_api_key_is_refused_on_ragon_serve_and_names_the_fallback():
    # The default engine refuses one too; SGLang takes it.
    for engine in (ENGINE_RAGON, None):
        with pytest.raises(RuntimeError, match="--engine sglang"):
            VLLMServerManager().build_launch_command(
                model=DEFAULT_MODEL_ALIAS, api_key="secret", engine=engine
            )
    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, api_key="secret", engine=ENGINE_SGLANG
    )
    assert "secret" in cmd


def test_the_served_id_names_the_default_entry():
    assert model_key_for_served_id(SERVED_ID) == DEFAULT_MODEL_ALIAS
    assert model_key_for_served_id(SERVED_ID, DEFAULT_MODEL_ALIAS) == DEFAULT_MODEL_ALIAS


def test_sglang_serves_adapters_and_an_older_ragon_serve_none(monkeypatch):
    from dreamference.vllm_server.adapter_serving import AdapterServing

    # Adapters are verified against the checkpoint whichever engine serves it.
    assert ModelMatrixRegistry.get_lora_recipe(DEFAULT_MODEL_ALIAS) is not None
    assert ModelMatrixRegistry.get_lora_recipe(DEFAULT_MODEL_ALIAS, ENGINE_RAGON) is None
    assert ModelMatrixRegistry.get_lora_recipe(DEFAULT_MODEL_ALIAS, ENGINE_SGLANG) is not None

    listing = AdapterServing.list_path(8000)
    listing.parent.mkdir(parents=True, exist_ok=True)
    listing.write_text('{"adapters": {"x": {}}}', encoding="utf-8")
    monkeypatch.setattr(
        AdapterServing, "launch_adapters", classmethod(lambda cls, key: [{"name": "x"}])
    )
    monkeypatch.setattr(AdapterServing, "ragon_serves", classmethod(lambda cls, recipe: False))
    answer = AdapterServing.prepare(
        DEFAULT_MODEL_ALIAS, QWEN38_RAGON_IMAGE, True, ENGINE_RAGON, port=8000
    )
    assert (answer.adapters, answer.library, answer.refused) == ((), None, False)
    AdapterServing.confirm(answer, 8000)
    assert not listing.exists()


def test_server_args_of_finds_ragon_serves_own_arguments():
    cmd = VLLMServerManager().build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON)
    args = RagonServeLaunchBuilder.server_args_of(cmd)
    assert args is not None and args[0] == "--model"
    sglang = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=ENGINE_SGLANG
    )
    assert RagonServeLaunchBuilder.server_args_of(sglang) is None


def test_the_engine_is_a_config_key_through_the_usual_tiers(tmp_path, monkeypatch):
    path = tmp_path / "config.toml"
    monkeypatch.delenv("DREAMFERENCE_SERVER_ENGINE", raising=False)
    assert DreamferenceConfig(config_file=str(path)).server_engine is None

    monkeypatch.setenv("DREAMFERENCE_SERVER_ENGINE", "SGLang")
    assert DreamferenceConfig(config_file=str(path)).server_engine == "sglang"
    monkeypatch.setenv("DREAMFERENCE_SERVER_ENGINE", "sglnag")  # a typo falls through
    assert DreamferenceConfig(config_file=str(path)).server_engine is None
    monkeypatch.delenv("DREAMFERENCE_SERVER_ENGINE")

    path.write_text('server_engine = "sglang"\n', encoding="utf-8")
    assert DreamferenceConfig(config_file=str(path)).server_engine == "sglang"
    assert DreamferenceConfig(config_file=str(path), server_engine="ragon").server_engine == "ragon"


def test_a_default_engine_is_not_written_back_to_the_config(tmp_path, monkeypatch):
    monkeypatch.delenv("DREAMFERENCE_SERVER_ENGINE", raising=False)
    path = tmp_path / "config.toml"
    DreamferenceConfig(config_file=str(path)).save_config(path)
    assert "server_engine" not in (path.read_text(encoding="utf-8") if path.exists() else "")
    DreamferenceConfig(config_file=str(path), server_engine="sglang").save_config(path)
    assert 'server_engine = "sglang"' in path.read_text(encoding="utf-8")


def test_server_start_names_the_engine_and_refuses_one_the_model_lacks(capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli

    assert Cli._server_engine(DEFAULT_MODEL_ALIAS, None, from_flag=False) is None
    assert "Engine: ragon-serve (ragon-engine); also: --engine sglang" in capsys.readouterr().out
    assert Cli._server_engine(DEFAULT_MODEL_ALIAS, "sglang", from_flag=True) == "sglang"
    assert "Engine: SGLang" in capsys.readouterr().out
    with pytest.raises(SystemExit) as stop:
        Cli._server_engine("qwen3.8-27b-minima-nvfp4-dflash2", "ragon", from_flag=True)
    assert stop.value.code == 2
    assert "cannot be served with ragon" in capsys.readouterr().out


def test_a_failed_check_on_ragon_serve_names_the_sglang_fallback_and_switches_nothing(capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli

    Cli._suggest_engine_fallback(DEFAULT_MODEL_ALIAS, "ragon", "the tool-call check")
    out = capsys.readouterr().out
    assert "ragon-serve failed the tool-call check" in out
    assert "ragon-admin server start --engine sglang" in out
    # ragon-serve as the default gets the same suggestion.
    Cli._suggest_engine_fallback(DEFAULT_MODEL_ALIAS, None, "to start")
    assert "ragon-serve failed to start" in capsys.readouterr().out
    # On SGLang, or a model without ragon-serve, nothing is suggested.
    Cli._suggest_engine_fallback(DEFAULT_MODEL_ALIAS, "sglang", "to start")
    Cli._suggest_engine_fallback("qwen3.8-27b-minima-nvfp4-dflash2", None, "to start")
    assert capsys.readouterr().out == ""


def test_the_drift_check_compares_ragon_serve_with_its_own_recipe():
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli

    running = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, gate=True, engine=ENGINE_RAGON
    )
    assert Cli._detect_recipe_drift(DEFAULT_MODEL_ALIAS, 8000, running) == {
        "Recipe Match": "Running flags match the registry recipe"
    }
    # SGLang, the default, is compared with its own recipe, not reported as all drift.
    sglang = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, gate=True, engine=ENGINE_SGLANG
    )
    assert Cli._detect_recipe_drift(DEFAULT_MODEL_ALIAS, 8000, sglang) == {
        "Recipe Match": "Running flags match the registry recipe"
    }
    drifted = [a if a != str(QWEN38_RAGON_FLAT_CONTEXT) else "65536" for a in running]
    rows = Cli._detect_recipe_drift(DEFAULT_MODEL_ALIAS, 8000, drifted)
    assert "  drift --max-context" in rows


def test_the_drift_check_reads_a_flag_given_as_one_token_with_its_value():
    # A server launched by hand with `--max-context=262144` was reported as two drifts: no
    # `--max-context`, and an unknown flag `--max-context=262144`.
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli

    running = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, gate=True, engine=ENGINE_RAGON
    )
    at = running.index("--max-context")
    joined = [*running[:at], f"--max-context={running[at + 1]}", *running[at + 2 :]]
    assert Cli._detect_recipe_drift(DEFAULT_MODEL_ALIAS, 8000, joined) == {
        "Recipe Match": "Running flags match the registry recipe"
    }


def _stub_start(monkeypatch, mgr, calls):
    """Stubs every step of start_server that would touch the machine."""
    from dreamference.node.node_job import NodeJob

    monkeypatch.setattr(NodeJob, "node_airgap_level", classmethod(lambda cls: "off"))
    monkeypatch.setattr(mgr, "is_docker_available", lambda: True)
    monkeypatch.setattr(
        mgr, "ensure_docker_image", lambda image: calls.setdefault("image", image) and True
    )
    monkeypatch.setattr(mgr, "check_host_safety", lambda: None)
    monkeypatch.setattr(mgr, "_evict_model_page_cache", lambda model: 0.0)
    monkeypatch.setattr(
        mgr,
        "ragon_serve_plan",
        lambda *a, **k: calls.get(
            "plan",
            {"sessions": 3, "batch": 3, "max_context": 262144, "planned_bytes": 82_400_000_000},
        ),
    )
    monkeypatch.setattr(
        mgr, "_reset_stale_compile_cache", lambda *a, **k: calls.setdefault("reset", True)
    )
    monkeypatch.setattr("dreamference.hardware.download_model", lambda *a, **k: True)
    monkeypatch.setattr(
        "dreamference.hardware.hardware_manager.HardwareManager.detect_gb10_hardware",
        classmethod(
            lambda cls: HardwareTelemetry(
                is_gb10=True,
                gpu_name="NVIDIA GB10",
                driver_version="0",
                arch="aarch64",
                total_unified_memory_gb=121.0,
                available_memory_gb=110.0,
                used_memory_gb=11.0,
                vram_gb=0.0,
            )
        ),
    )
    monkeypatch.setattr(
        mgr,
        "build_launch_command",
        lambda **kwargs: calls.setdefault("engine", kwargs.get("engine")) and None,
    )
    monkeypatch.setattr(
        "dreamference.vllm_server.chat_template_patcher.ChatTemplatePatcher.prepare",
        classmethod(
            lambda cls, *a: calls.setdefault("template", True) and Path("/nonexistent/t.jinja")
        ),
    )
    monkeypatch.setattr(
        "dreamference.vllm_server.sglang_runtime_patcher.SGLangRuntimePatcher.prepare",
        classmethod(lambda cls, image, patches: calls.setdefault("runtime_patch", True) and None),
    )


def test_start_server_on_ragon_serve_pulls_its_image_and_prepares_nothing_of_sglangs(monkeypatch):
    mgr = VLLMServerManager()
    calls: dict = {}
    _stub_start(monkeypatch, mgr, calls)
    # The launch itself is stubbed out (no command to run); what happened before it is the point.
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["image"] == QWEN38_RAGON_IMAGE
    assert "template" not in calls and "runtime_patch" not in calls and "reset" not in calls


def test_the_pre_load_check_follows_the_engines_plan_not_the_recipes_arena(monkeypatch, capsys):
    # 110 GB available: the recipe's 0.50 arena (~60 GB) plus the load peak would pass, the engine's
    # 100 GB plan plus the peak does not.
    mgr = VLLMServerManager()
    calls: dict = {
        "plan": {"sessions": 4, "batch": 4, "max_context": 262144, "planned_bytes": 109_000_000_000}
    }
    _stub_start(monkeypatch, mgr, calls)
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    out = capsys.readouterr().out
    assert "Not enough memory to start ragon-serve." in out
    assert "4 sessions x 262,144 tokens" in out


def test_the_pre_load_check_admits_a_plan_that_fits(monkeypatch):
    mgr = VLLMServerManager()
    calls: dict = {}  # the stub's 3 x 262,144 plan, 82.4 GB
    _stub_start(monkeypatch, mgr, calls)
    with pytest.raises(TypeError):  # the launch itself is stubbed out
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["engine"] == ENGINE_RAGON


def test_without_a_plan_the_check_falls_back_to_the_recipes_arena(monkeypatch, capsys):
    mgr = VLLMServerManager()
    calls: dict = {}
    _stub_start(monkeypatch, mgr, calls)
    monkeypatch.setattr(mgr, "ragon_serve_plan", lambda *a, **k: None)
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert "gave no plan" in capsys.readouterr().out


def test_ragon_serve_plan_runs_plan_only_in_the_image_and_reads_its_json_line(monkeypatch):
    import subprocess

    seen: list = []

    def run(cmd, **kw):
        seen.append(cmd)
        return subprocess.CompletedProcess(
            cmd,
            0,
            stdout='noise\n{"sessions":3,"batch":3,"max_context":262144,"planned_bytes":82400000000}\n',
            stderr="",
        )

    monkeypatch.setattr("dreamference.vllm_server.vllm_server_manager.subprocess.run", run)
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    plan = VLLMServerManager.ragon_serve_plan(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe)
    assert plan == {
        "sessions": 3,
        "batch": 3,
        "max_context": 262144,
        "planned_bytes": 82_400_000_000,
    }
    cmd = seen[0]
    assert (
        cmd[-1] == "--plan-only"
        and "--rm" in cmd
        and cmd[cmd.index("--gpus") + 1] == "all"  # libcuda comes from the container toolkit
        and cmd[cmd.index(QWEN38_RAGON_IMAGE) + 1] == "--model"
    )
    assert "--max-context" in cmd
    # The plan is asked of the launch the server will get: a paged engine ("kv-pages" in the pinned
    # recipe's features) is asked with the recipe's sessions, the pool and image input on, so
    # the tower's scratch and cache are in the plan; an engine before the pool with none of them, so a
    # pin without the feature changes both.
    paged = "kv-pages" in (recipe.get("engine_features") or [])
    pooled = paged and bool(recipe.get("kv_pages"))
    assert ("--sessions" in cmd) == paged and ("--batch" in cmd) == paged
    assert ("--kv-pages" in cmd) == pooled
    assert ("--vision" in cmd and cmd[cmd.index("--vision") + 1] == "on") == paged


def _plan_only_stdout(monkeypatch, stdout: str) -> dict | None:
    """Runs ragon_serve_plan against a stubbed `docker run` that prints `stdout`."""
    import subprocess

    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.subprocess.run",
        lambda cmd, **kw: subprocess.CompletedProcess(cmd, 0, stdout=stdout, stderr=""),
    )
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    return VLLMServerManager.ragon_serve_plan(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe)


def test_ragon_serve_plan_returns_a_paged_engines_line_whole(monkeypatch):
    # ragon-engine P4d (BATCHING §5.6) adds the pool to the line; the four keys the check reads are
    # unchanged, and the rest is kept for whoever reports the plan.
    import json

    p4d = {
        "kv_pages": True,
        "sessions": 4,
        "batch": 4,
        "max_context": 262144,
        "planned_bytes": 94_000_000_000,
        "kv_pool_bytes": 66_000_000_000,
        "kv_pool_pages": 15_800,
        "host_reserve_bytes": 16_000_000_000,
    }
    assert _plan_only_stdout(monkeypatch, f"loading\n{json.dumps(p4d)}\n") == p4d


def test_ragon_serve_plan_is_none_when_the_line_lacks_a_key_the_check_reads(monkeypatch):
    line = '{"kv_pages":true,"sessions":4,"batch":4,"max_context":262144,"kv_pool_bytes":1}\n'
    assert _plan_only_stdout(monkeypatch, line) is None
    # A key present but not an integer is as good as missing.
    line = '{"sessions":4,"batch":4,"max_context":262144,"planned_bytes":"94 GB"}\n'
    assert _plan_only_stdout(monkeypatch, line) is None


# ragon-serve keeps 16,384 MiB of the host's MemAvailable for the host (ragon-engine BATCHING §5.6, the
# default --host-reserve-mb), so the plan it reports is about MemAvailable - that reserve. The pre-load
# check adds the reserve, the load peak and the side services to the plan: a plan that leaves 16 GB of
# headroom beyond the reserve starts only when the peak and the side services together stay under it.
ENGINE_HEADROOM_GB = 16.0


@pytest.mark.parametrize(
    ("transient_gb", "side_gb", "starts"),
    [(8.0, 2.0, True), (12.0, 3.9, True), (14.0, 4.0, False), (16.5, 0.0, False)],
)
def test_the_pre_load_check_counts_the_engines_host_reserve(
    monkeypatch, capsys, transient_gb, side_gb, starts
):
    mgr = VLLMServerManager()
    available_gb = 110.0  # _stub_start's telemetry
    planned_gb = available_gb - RAGON_SERVE_HOST_RESERVE_GB - ENGINE_HEADROOM_GB
    calls: dict = {
        "plan": {
            "sessions": 4,
            "batch": 4,
            "max_context": 262144,
            "planned_bytes": int(planned_gb * 1e9),
        }
    }
    _stub_start(monkeypatch, mgr, calls)
    monkeypatch.setattr(mgr, "load_transient_gb", lambda model, weights_gb: (transient_gb, "test"))
    monkeypatch.setattr(
        mgr,
        "side_service_allowance",
        lambda: [("the forge, ragon-forge", side_gb)] if side_gb else [],
    )
    assert (transient_gb + side_gb < ENGINE_HEADROOM_GB) == starts
    if starts:
        with pytest.raises(TypeError):  # past the check; the launch itself is stubbed out
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
        assert calls["engine"] == ENGINE_RAGON
        assert "Not enough memory" not in capsys.readouterr().out
    else:
        with pytest.raises(SystemExit):
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
        out = capsys.readouterr().out
        assert "Not enough memory to start ragon-serve." in out
        assert f"Plan:        {planned_gb:.2f} GB" in out
        assert (
            f"Required:    {planned_gb + RAGON_SERVE_HOST_RESERVE_GB + transient_gb + side_gb:.2f} GB"
            in out
        )
        assert ("the forge, ragon-forge" in out) == bool(side_gb)


def test_ragon_serve_plan_is_none_when_the_engine_refuses_or_the_image_lacks_the_flag(monkeypatch):
    import subprocess

    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.subprocess.run",
        lambda cmd, **kw: subprocess.CompletedProcess(cmd, 3, stdout="", stderr="refused to start"),
    )
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert (
        VLLMServerManager.ragon_serve_plan(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe) is None
    )


def test_start_server_on_sglang_prepares_its_patches(monkeypatch):
    mgr = VLLMServerManager()
    calls: dict = {}
    _stub_start(monkeypatch, mgr, calls)
    # The launch itself is stubbed out (no command to run); what happened before it is the point.
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_SGLANG)
    assert calls["image"] == QWEN38_SGLANG_IMAGE
    assert calls.get("template") and calls.get("runtime_patch") and "reset" not in calls
    assert calls["engine"] == ENGINE_SGLANG


def test_the_image_records_the_engine_commit_in_its_labels():
    text = DOCKERFILE.read_text(encoding="utf-8")
    assert 'org.opencontainers.image.revision="${ENGINE_COMMIT}"' in text
    assert 'ai.dreamference.ragon-engine.commit="${ENGINE_COMMIT}"' in text
    # The base is pinned by digest, as every image Ragon runs.
    assert re.search(r"^ARG CUDA_BASE=nvidia/cuda@sha256:[0-9a-f]{64}$", text, re.M)


def test_the_image_recipe_builds_the_grammar_library_from_a_neutral_xgrammar():
    """Structured output needs RAGON_GRAMMAR; the CMake default is OFF and its XGrammar under $HOME."""
    script = (DOCKERFILE.parent.parent.parent / "scripts" / "build_ragon_serve_image.sh").read_text(
        encoding="utf-8"
    )
    configure = re.search(r'^\s+cmake -S "\$WORK/src".*?(?<!\\)\n', script, re.M | re.S)
    assert configure, "the engine's configure line is gone"
    assert "-DRAGON_GRAMMAR=ON" in configure.group(0)
    assert '-DRAGON_XGRAMMAR_PREFIX="$XGRAMMAR"' in configure.group(0)
    # The prebuilt sits under DEPS (a neutral path, refused under /home/), never the CMake default.
    assert re.search(r"^\s+XGRAMMAR=\$DEPS/xgrammar$", script, re.M)
    assert 'grep -q -e /home/ -e "$HOME"' in script
    # A given BINARY must be a grammar build too: its startup line is compiled in only with it.
    assert 'grep -q -a -F "structured output on:" "$BINARY"' in script


def test_the_hip_image_keeps_the_gb10_images_contract():
    """ragon-serve-hip: same labels, launch and gate contract as the GB10 image, base pinned by digest."""
    hip = (DOCKERFILE.parent.parent / "ragon-serve-hip" / "Dockerfile").read_text(encoding="utf-8")
    assert re.search(r"^ARG UBUNTU_BASE=ubuntu@sha256:[0-9a-f]{64}$", hip, re.M)
    for line in (
        'org.opencontainers.image.revision="${ENGINE_COMMIT}"',
        'ai.dreamference.ragon-engine.commit="${ENGINE_COMMIT}"',
        'ai.dreamference.ragon-serve.sha256="${BINARY_SHA256}"',
        'CMD ["ragon-serve"]',
    ):
        assert line in hip and line in DOCKERFILE.read_text(encoding="utf-8")
    assert "ENTRYPOINT" not in hip
    assert re.search(
        r"^\s+python3 \\$", hip, re.M
    )  # the model gate's proxy runs in the engine's image
    assert "ENV LD_LIBRARY_PATH=/opt/rocm/lib" in hip


def test_the_hip_recipe_maps_the_build_paths_away_and_sets_no_runpath():
    script = (DOCKERFILE.parent.parent.parent / "scripts" / "build_ragon_serve_image.sh").read_text(
        encoding="utf-8"
    )
    configure = re.search(
        r'^\s+PATH=\$ROCM/bin:\$PATH cmake -S "\$WORK/src".*?(?<!\\)\n', script, re.M | re.S
    )
    assert configure, "the HIP configure line is gone"
    for flag_ in (
        "-DRAGON_BACKEND=hip",
        "-DCMAKE_HIP_ARCHITECTURES=gfx1151",
        "-DCMAKE_SKIP_RPATH=ON",
        '-DCMAKE_HIP_FLAGS="$MAPS"',
        '-DCMAKE_CXX_FLAGS="$MAPS"',
        # Structured output on AMD too: the same grammar library and neutral XGrammar as the GB10 image.
        "-DRAGON_GRAMMAR=ON",
        '-DRAGON_XGRAMMAR_PREFIX="$XGRAMMAR"',
    ):
        assert flag_ in configure.group(0)
    assert 'MAPS="-ffile-prefix-map=$WORK/src=/build -ffile-prefix-map=$ROCM=/opt/rocm"' in script
    assert "IMAGE=${IMAGE:-ghcr.io/dreamference/ragon-serve-hip}" in script


def test_the_drafter_is_one_pinned_constant_away_from_the_scalesearch_one():
    from dreamference.hardware.model_matrix_registry import (
        QWEN38_RAGON_DRAFTER,
        QWEN38_RTN_DRAFTER,
        QWEN38_SCALESEARCH_DRAFTER,
    )

    drafter = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)["speculative_config"]
    assert drafter["model"] == QWEN38_RAGON_DRAFTER["model"]
    assert drafter["revision"] == QWEN38_RAGON_DRAFTER["revision"]
    # Whatever ragon-serve runs is pinned (by commit on the Hub, by SHA-256 as release assets) and
    # sized by a matrix entry.
    source = ModelMatrixRegistry.get_release_source(drafter["model"])
    assert re.fullmatch(r"[0-9a-f]{40}", drafter["revision"]) or (
        source is not None and source["revision"] == drafter["revision"]
    )
    assert ModelMatrixRegistry.get_spec(drafter["model"]) is not None
    assert QWEN38_RAGON_DRAFTER in (QWEN38_RTN_DRAFTER, QWEN38_SCALESEARCH_DRAFTER)
    # Ragon serves the ScaleSearch drafter on both engines.
    assert QWEN38_RAGON_DRAFTER == QWEN38_SCALESEARCH_DRAFTER
    _, server = split_at_image(
        VLLMServerManager().build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON),
        QWEN38_RAGON_IMAGE,
    )
    repo = QWEN38_RAGON_DRAFTER["model"].replace("/", "--")
    assert flag(server, "--draft").endswith(f"models--{repo}/snapshots/{drafter['revision']}")


def test_the_image_digest_is_a_real_pin_not_the_placeholder():
    # The registry holds a placeholder digest until the image is pushed to GHCR; a node's
    # `server start --engine ragon` cannot pull it, so this stays red until the pushed digest is pinned.
    digest = QWEN38_RAGON_IMAGE.rsplit(":", 1)[1]
    assert len(set(digest)) > 1, "pin the digest GHCR gave the push in QWEN38_RAGON_IMAGE"


def test_the_tool_call_checks_hints_name_ragon_serves_own_parsing():
    from dreamference.vllm_server.tool_call_canary import ToolCallCanary

    ragon = ToolCallCanary.parsers(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert "ragon-serve's built-in qwen3_coder" in ragon["tool"]
    assert "compiled into ragon-serve" in ragon["template"]
    # The default engine is ragon-serve; SGLang's hint names its parser flag.
    assert ToolCallCanary.parsers(DEFAULT_MODEL_ALIAS) == ragon
    sglang = ToolCallCanary.parsers(DEFAULT_MODEL_ALIAS, ENGINE_SGLANG)
    assert sglang["tool"] == "--tool-call-parser qwen3_coder"


# --- Four paged sessions, the default switch and the pin plumbing -------------------------


def test_image_input_is_on_on_a_paged_engine_and_untouched_on_an_older_one():
    # Ragon reads images on ragon-serve: `--vision on`, parsed since
    # ragon-engine 689690c, an ancestor of the page pool, so only a "kv-pages" engine is given it, and
    # given it explicitly, so neither the start nor its plan depends on the engine's default.
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert recipe["vision"] is True
    older = {**recipe, "engine_features": []}
    flat = RagonServeLaunchBuilder.server_args("RadixArk/Qwen3.8-27B-NVFP4", older, 8000, 262144)
    assert "--vision" not in flat
    # The pin has the flag, with the pool off (a DGX Spark's default) or on (below).
    pinned = RagonServeLaunchBuilder.server_args("RadixArk/Qwen3.8-27B-NVFP4", recipe, 8000, 262144)
    assert flag(pinned, "--vision") == "on" and "--no-kv-pages" in pinned
    back = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", _flat_recipe(), 8000, 262144
    )
    assert flag(back, "--vision") == "on" and "--kv-pages" not in back
    paged = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", _paged_recipe(), 8000, 262144
    )
    assert flag(paged, "--vision") == "on" and "--kv-pages" in paged
    assert RagonServeLaunchBuilder.facts("img", {}, paged)["Image input"] == "On"
    assert "Image input" not in RagonServeLaunchBuilder.facts("img", {}, flat)
    # The text-only state is one key away: `--vision off`, and status names SGLang for images.
    off = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", _paged_recipe(vision=False), 8000, 262144
    )
    assert flag(off, "--vision") == "off"
    assert RagonServeLaunchBuilder.facts("img", {}, off)["Image input"].startswith("Off")
    # A recipe without the key leaves the engine's default.
    recipe_without = {k: v for k, v in _paged_recipe().items() if k != "vision"}
    assert "--vision" not in RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", recipe_without, 8000, 262144
    )
    # SGLang's recipe has no such key and its launch reads images.
    assert "vision" not in get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_SGLANG)


def test_server_start_names_sglang_for_images_only_while_ragon_serve_reads_none(
    capsys, monkeypatch
):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli

    Cli._server_engine(DEFAULT_MODEL_ALIAS, None, from_flag=False)
    assert "reads no images" not in capsys.readouterr().out
    real = ModelMatrixRegistry.get_launch_overrides

    def without_vision(model, engine=None):
        overrides = real(model, engine)
        return {**overrides, "vision": False} if engine == ENGINE_RAGON else overrides

    monkeypatch.setattr(ModelMatrixRegistry, "get_launch_overrides", staticmethod(without_vision))
    Cli._server_engine(DEFAULT_MODEL_ALIAS, None, from_flag=False)
    assert "ragon-serve reads no images; --engine sglang" in capsys.readouterr().out
    Cli._server_engine(DEFAULT_MODEL_ALIAS, ENGINE_SGLANG, from_flag=True)
    assert "reads no images" not in capsys.readouterr().out


def _paged_recipe(**changes):
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    recipe["engine_features"] = ["kv-pages"]
    recipe["kv_pages"] = True  # the pool on
    return {**recipe, **changes}


def _flat_recipe(**changes):
    """The recipe with THE PAGED SWITCH off: 0.9.9's flat launch, four sessions."""
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    recipe |= {"flat_sessions": QWEN38_RAGON_FLAT_SESSIONS, "flat_batch": QWEN38_RAGON_FLAT_BATCH}
    return {**recipe, **qwen38_ragon_layout(False), **changes}


def test_paging_on_asks_for_ten_paged_sessions_but_an_engine_without_the_pool_does_not_get_them(
    monkeypatch,
):
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "1")
    # At an older pin (no "kv-pages"): the engine's own sessions, no flag it may not parse.
    older = {**_flat_recipe(), "engine_features": []}
    flat = RagonServeLaunchBuilder.server_args("RadixArk/Qwen3.8-27B-NVFP4", older, 8000, 262144)
    assert not {"--sessions", "--batch", "--kv-pages", "--kv-pool-mb"} & set(flat)
    # At the pin (paged engine, the recipe's paged-10): ten sessions, batch 8, at the flat context,
    # in a pool of the flat recipe's positions.
    on = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, gate=True, engine=ENGINE_RAGON
    )
    assert (flag(on, "--sessions"), flag(on, "--batch")) == ("10", "8")
    assert flag(on, "--max-context") == str(QWEN38_RAGON_FLAT_CONTEXT) and "--kv-pages" in on
    assert flag(on, "--kv-pool-mb") == str(QWEN38_RAGON_KV_POOL_MB) == "32768"
    assert "--no-kv-pages" not in on and "--vision" in on
    assert on.index("--kv-pages") < on.index("--graphs")
    # The way back (QWEN38_RAGON_KV_PAGES False): four flat slots, `--no-kv-pages`, no pool size,
    # the rest of the launch unchanged.
    monkeypatch.delenv("DREAMFERENCE_RAGON_PAGING")
    back = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", _flat_recipe(), 8000, QWEN38_RAGON_FLAT_CONTEXT
    )
    assert flag(back, "--sessions") == flag(back, "--batch") == "4"
    assert "--no-kv-pages" in back and not {"--kv-pages", "--kv-pool-mb"} & set(back)
    _, server = split_at_image(on, QWEN38_RAGON_IMAGE)
    paged_only = {"--sessions", "--batch", "--kv-pages", "--kv-pool-mb", "--no-kv-pages"}
    assert {a for a in server if a.startswith("--")} - paged_only == {
        a for a in back if a.startswith("--")
    } - paged_only


def test_paging_and_fair_pairing_are_off_on_a_dgx_spark_and_both_switchable_per_launch(
    monkeypatch,
):
    default = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert default["kv_pages"] is False and default["fair_pairing"] is False
    recipe = _flat_recipe()
    monkeypatch.delenv("DREAMFERENCE_RAGON_PAGING", raising=False)
    monkeypatch.delenv("DREAMFERENCE_RAGON_FAIR_PAIRING", raising=False)
    features = ["kv-pages", "paging-switch", "fair-pairing"]

    def args(**changes):
        return RagonServeLaunchBuilder.server_args(
            "RadixArk/Qwen3.8-27B-NVFP4",
            {**recipe, "engine_features": features, **changes},
            8000,
            262144,
        )

    off = args()
    # Flat and unfair, said explicitly; the sessions are the recipe's, flat or paged.
    assert "--no-kv-pages" in off and "--kv-pages" not in off and "--sessions" in off
    assert flag(off, "--fair-pairing") == "0"
    # The recipe turns either on; the environment of a night arm turns it back, or on, per launch.
    on = args(kv_pages=True, fair_pairing=True)
    assert "--kv-pages" in on and "--no-kv-pages" not in on and flag(on, "--sessions") == "4"
    assert flag(on, "--fair-pairing") == "1"
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "1")
    monkeypatch.setenv("DREAMFERENCE_RAGON_FAIR_PAIRING", "1")
    armed = args()
    assert "--kv-pages" in armed and flag(armed, "--fair-pairing") == "1"
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "0")
    monkeypatch.setenv("DREAMFERENCE_RAGON_FAIR_PAIRING", "0")
    assert "--no-kv-pages" in args(kv_pages=True, fair_pairing=True)
    assert flag(args(kv_pages=True, fair_pairing=True), "--fair-pairing") == "0"
    # A value that is not 0 or 1 is ignored; an engine without the features gets neither flag.
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "yes")
    assert "--kv-pages" in args(kv_pages=True)
    old = args(engine_features=["kv-pages"], kv_pages=False)
    assert not {"--no-kv-pages", "--fair-pairing", "--kv-pages"} & set(old)


def test_paging_off_per_launch_gives_the_default_recipe_its_flat_layout_without_the_pool(
    monkeypatch,
):
    """DREAMFERENCE_RAGON_PAGING=0 is a launch the engine takes, and on a DGX Spark the default's."""
    monkeypatch.delenv("DREAMFERENCE_RAGON_PAGING", raising=False)
    shipped = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON
    )
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "0")
    default = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert "kv_pool_mb" in default
    for gate in (False, True):
        cmd = VLLMServerManager().build_launch_command(
            model=DEFAULT_MODEL_ALIAS, gate=gate, engine=ENGINE_RAGON
        )
        _, server = split_at_image(cmd, QWEN38_RAGON_IMAGE)
        # The engine refuses `--kv-pool-mb` beside `--no-kv-pages` (main.cpp at the pin), and ten
        # flat sessions at the flat context do not fit: a DGX Spark's three, batch three.
        assert "--no-kv-pages" in server and not {"--kv-pages", "--kv-pool-mb"} & set(server)
        assert (flag(server, "--sessions"), flag(server, "--batch")) == ("3", "3")
        assert gate or cmd == shipped
        # Exactly the way back's launch (QWEN38_RAGON_KV_PAGES = False) with the Spark's count.
        back = RagonServeLaunchBuilder.server_args(
            "RadixArk/Qwen3.8-27B-NVFP4",
            _flat_recipe(sessions=3, batch=3),
            int(flag(server, "--port")),
            QWEN38_RAGON_FLAT_CONTEXT,
            host=flag(server, "--host"),
        )
        assert server == back
    # A session cut below the flat count still applies to the flat layout.
    cut = VLLMServerManager.with_ragon_sessions(default, 2)
    args = RagonServeLaunchBuilder.server_args("RadixArk/Qwen3.8-27B-NVFP4", cut, 8000, 196608)
    assert (flag(args, "--sessions"), flag(args, "--batch")) == ("2", "2")
    # PAGING=1 keeps the paged layout and its pool; an engine without the page pool gets neither.
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "1")
    on = RagonServeLaunchBuilder.server_args("RadixArk/Qwen3.8-27B-NVFP4", default, 8000, 196608)
    assert (
        flag(on, "--kv-pool-mb") == str(QWEN38_RAGON_KV_POOL_MB) and flag(on, "--sessions") == "10"
    )
    older = {**default, "engine_features": []}
    old = RagonServeLaunchBuilder.server_args("RadixArk/Qwen3.8-27B-NVFP4", older, 8000, 196608)
    assert not {"--kv-pool-mb", "--kv-pages", "--sessions"} & set(old)


# ragon-serve's plan at QWEN38_RAGON_ENGINE_COMMIT (src/serve/admission.hpp session_bytes and
# plan_kv_pool, main.cpp's prefix KV store), ported for the shipped recipe's numbers: weights and
# scratch with the vision tower 32.4 GB; each session's fixed part 0.5 GB, plus flat 64 KiB of KV a
# position; paged, a pool of 4 MiB pages of 64 positions (one spare) with 54 KiB of bookkeeping each,
# and the 4,096 MiB prefix store.
_PLAN_WEIGHTS_SCRATCH = 32.4e9
_PLAN_SESSION_FIXED = 0.5e9
_PLAN_KV_PER_TOKEN = 65536
_PLAN_PAGE = 64 * _PLAN_KV_PER_TOKEN
_PLAN_PAGE_OVERHEAD = 54 * 1024
_PLAN_STORE = 4096 * 2**20


def _engine_plan(recipe: dict) -> dict:
    """The pin's plan for the argv the launch builder makes of `recipe`."""
    args = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", recipe, 8000, recipe["max_model_len"]
    )
    n, ctx = int(flag(args, "--sessions")), int(flag(args, "--max-context"))
    planned = _PLAN_WEIGHTS_SCRATCH + n * _PLAN_SESSION_FIXED
    if "--kv-pages" in args:
        pages = min(int(flag(args, "--kv-pool-mb")) * 2**20 // _PLAN_PAGE, n * -(-ctx // 64))
        planned += (pages + 1) * _PLAN_PAGE + pages * _PLAN_PAGE_OVERHEAD + _PLAN_STORE
    else:
        planned += n * _PLAN_KV_PER_TOKEN * ctx
    return {
        "sessions": n,
        "batch": int(flag(args, "--batch")),
        "max_context": ctx,
        "planned_bytes": int(planned),
    }


def test_the_paged_ten_start_passes_the_pre_load_check_of_a_128_gb_box_with_all_ten(
    monkeypatch, capsys
):
    """The ten paged sessions plan less than 0.9.9's flat four, so a box that started 0.9.9 starts them."""
    monkeypatch.delenv("DREAMFERENCE_RAGON_PAGING", raising=False)
    flat_gb = _engine_plan(_flat_recipe())["planned_bytes"] / 1e9
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "1")
    default = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    paged_gb = _engine_plan(default)["planned_bytes"] / 1e9
    assert round(flat_gb, 1) == 85.9  # the registry's measured flat plan: the port matches the pin
    assert 76.0 < paged_gb < 77.0 and paged_gb < flat_gb
    # The pool of flat's positions (49,152 MiB) would not: its plan is ~93.9 GB.
    assert _engine_plan({**default, "kv_pool_mb": 49152})["planned_bytes"] / 1e9 > 93.0
    # Through start_server's own check (plan + 16 GiB reserve + 4 GB load transient), at the
    # MemAvailable of 128 GB boxes before a load: all ten start, nothing is cut.
    for available_gb in (107.0, 109.3, 112.0):
        mgr, _ = _cut_setup(monkeypatch, available_gb)
        asked: list = []

        def plan(image, model, r, asked=asked):
            asked.append(r)
            return _engine_plan(r)

        monkeypatch.setattr(mgr, "ragon_serve_plan", plan)
        with pytest.raises(TypeError):
            mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
        assert [r["sessions"] for r in asked] == [10]
        out = capsys.readouterr().out
        assert "Only" not in out and "Not enough memory" not in out


def test_the_paged_launch_uses_only_flags_ragon_serve_parses():
    # ragon-engine main's parser (src/serve/main.cpp) beside the shipped commit's.
    known = {
        "--model",
        "--host",
        "--port",
        "--served-model-name",
        "--max-context",
        "--draft",
        "--draft-block",
        "--graphs",
        "--pdl",
        "--sessions",
        "--batch",
        "--kv-pages",
        "--kv-pool-mb",
        "--vision",
        "--sparse-head-dir",
        "--plan-only",
    }
    args = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", _paged_recipe(), 8000, 262144
    )
    assert {a for a in args if a.startswith("--")} <= known


def test_server_status_reports_sessions_and_paging():
    args = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", _paged_recipe(), 8000, 262144
    )
    facts = RagonServeLaunchBuilder.facts("img", {}, args)
    assert facts["Sessions"] == "10 (batch 8)" and facts["KV cache"] == "Paged"
    flat = RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", _flat_recipe(), 8000, 262144
    )
    flat_facts = RagonServeLaunchBuilder.facts("img", {}, flat)
    assert flat_facts["Sessions"] == "4 (batch 4)" and flat_facts["KV cache"] == "Flat"
    assert flat_facts["Fair pairing"] == "Off"


def test_the_plan_only_check_follows_the_same_arguments_as_the_launch(monkeypatch):
    seen = {}

    def fake_run(cmd, **kwargs):
        seen["cmd"] = cmd

        class Done:
            returncode = 0
            stdout = '{"sessions": 10, "batch": 8, "max_context": 196608, "planned_bytes": 1}\n'

        return Done()

    import subprocess

    monkeypatch.setattr(subprocess, "run", fake_run)
    plan = VLLMServerManager.ragon_serve_plan(
        QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, _paged_recipe()
    )
    assert plan and plan["sessions"] == 10
    cmd = seen["cmd"]
    assert cmd[-1] == "--plan-only" and "--kv-pages" in cmd and flag(cmd, "--sessions") == "10"
    assert flag(cmd, "--kv-pool-mb") == str(QWEN38_RAGON_KV_POOL_MB)
    assert flag(cmd, "--vision") == "on"


def test_flipping_the_default_engine_is_one_constant_and_keeps_sglang_as_the_fallback():
    from dreamference.hardware.model_matrix_registry import (
        QWEN38_DEFAULT_ENGINE,
        QWEN38_RAGON_RECIPE,
        QWEN38_SGLANG_RECIPE,
        split_engine_recipes,
    )

    # The switch position: ragon-serve.
    assert QWEN38_DEFAULT_ENGINE == ENGINE_RAGON
    recipes = {ENGINE_SGLANG: dict(QWEN38_SGLANG_RECIPE), ENGINE_RAGON: QWEN38_RAGON_RECIPE}
    default, others = split_engine_recipes(ENGINE_RAGON, recipes)
    assert default is QWEN38_RAGON_RECIPE and list(others) == [ENGINE_SGLANG]
    default, others = split_engine_recipes(ENGINE_SGLANG, recipes)
    assert default["engine"] == ENGINE_SGLANG and list(others) == [ENGINE_RAGON]


def test_with_ragon_serve_as_the_default_sglang_is_still_one_flag_away(monkeypatch):
    # The matrix as it would read after the switch: the same two recipes, the roles swapped.
    from dreamference.hardware import model_matrix_registry as registry

    default, others = registry.split_engine_recipes(
        ENGINE_RAGON,
        {
            ENGINE_SGLANG: {**registry.QWEN38_SGLANG_RECIPE, "lora": registry.QWEN38_LORA_RECIPE},
            ENGINE_RAGON: registry.QWEN38_RAGON_RECIPE,
        },
    )
    spec = registry.ModelMatrixRegistry.MATRIX[DEFAULT_MODEL_ALIAS]
    swapped = type(spec)(**{**spec.__dict__, "launch_overrides": default, "engine_recipes": others})
    monkeypatch.setitem(registry.ModelMatrixRegistry.MATRIX, DEFAULT_MODEL_ALIAS, swapped)

    assert ModelMatrixRegistry.engines(DEFAULT_MODEL_ALIAS) == [ENGINE_RAGON, ENGINE_SGLANG]
    assert get_model_launch_overrides(DEFAULT_MODEL_ALIAS)["engine"] == ENGINE_RAGON
    assert (
        get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_SGLANG)["docker_image"]
        == QWEN38_SGLANG_IMAGE
    )
    cmd = VLLMServerManager().build_launch_command(model=DEFAULT_MODEL_ALIAS)
    assert QWEN38_RAGON_IMAGE in cmd
    rollback = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=ENGINE_SGLANG
    )
    assert QWEN38_SGLANG_IMAGE in rollback and QWEN38_RAGON_IMAGE not in rollback


def test_the_pin_script_moves_the_three_constants_and_refuses_bad_input():
    import importlib.util

    path = Path(__file__).resolve().parent.parent / "scripts" / "pin_ragon_serve_image.py"
    spec = importlib.util.spec_from_file_location("pin_ragon_serve_image", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    text = module.REGISTRY.read_text(encoding="utf-8")
    commit, digest = "a" * 40, "sha256:" + "b" * 64
    new = module.repin(text, commit, digest, ["kv-pages"])
    assert f'QWEN38_RAGON_ENGINE_COMMIT: Final[str] = "{commit}"' in new
    assert f"ragon-serve@{digest}" in new
    assert 'QWEN38_RAGON_ENGINE_FEATURES: Final[tuple[str, ...]] = ("kv-pages",)' in new
    # Only the features tuple changes shape (ruff wraps it over lines; the script writes it on one).
    assert new.count("\n") == text.count("\n") - text.split("QWEN38_RAGON_ENGINE_FEATURES")[
        1
    ].split(")", 1)[0].count("\n")
    assert (
        'QWEN38_RAGON_ENGINE_FEATURES: Final[tuple[str, ...]] = ("kv-pages", "sparse-head")'
        in module.repin(text, commit, digest, ["kv-pages", "sparse-head"])
    )
    for bad in (("abc", digest, []), (commit, "sha256:12", []), (commit, digest, ["nope"])):
        with pytest.raises(ValueError):
            module.repin(text, *bad)


def test_server_status_names_the_engine_commit_drafter_and_step_graphs():
    from dreamference.vllm_server.ragon_serve_launch_builder import (
        RAGON_ENGINE_COMMIT_LABEL,
        STEP_GRAPHS_FLAG,
    )

    recipe = {"speculative_config": {"model": "example/drafter", "revision": "d" * 40}}
    args = RagonServeLaunchBuilder.server_args("example/target", recipe, 8000, None)
    facts = RagonServeLaunchBuilder.facts("img", {RAGON_ENGINE_COMMIT_LABEL: "c" * 40}, args)
    assert facts["Engine"] == f"ragon-serve (ragon-engine {'c' * 12})"
    assert facts["Speculative"] == "DFlash2, block default, via models--example--drafter"
    assert facts["Step graphs"] == "Off"
    assert (
        RagonServeLaunchBuilder.facts("img", {}, [*args, STEP_GRAPHS_FLAG])["Step graphs"] == "On"
    )
    # A flag left without its value, last on the line, reads as unset rather than failing.
    assert RagonServeLaunchBuilder.facts("img", {}, ["--draft"])["Speculative"] == "Disabled"


def test_the_ragon_engine_is_named_in_any_case():
    assert RagonServeLaunchBuilder.is_ragon({"engine": "Ragon"})
    assert not RagonServeLaunchBuilder.is_ragon({"engine": "sglang"})


def _plan_from(monkeypatch, returncode, stdout):
    import subprocess

    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.subprocess.run",
        lambda cmd, **kw: subprocess.CompletedProcess(cmd, returncode, stdout=stdout, stderr=""),
    )
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    return VLLMServerManager.ragon_serve_plan(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe)


def test_a_ragon_serve_plan_missing_a_figure_is_no_plan(monkeypatch):
    assert _plan_from(monkeypatch, 0, '{"sessions":3}\n') is None
    assert (
        _plan_from(
            monkeypatch, 0, '{"sessions":3,"batch":3,"max_context":"262144","planned_bytes":1}\n'
        )
        is None
    )


def test_the_last_plan_ragon_serve_prints_is_the_one_taken(monkeypatch):
    early = '{"sessions":1,"batch":1,"max_context":4096,"planned_bytes":1}'
    final = '{"sessions":3,"batch":3,"max_context":262144,"planned_bytes":82400000000}'
    assert _plan_from(monkeypatch, 0, f"{early}\nnoise\n{final}\n")["sessions"] == 3


def test_a_plan_from_a_ragon_serve_that_failed_is_not_taken(monkeypatch):
    plan = '{"sessions":3,"batch":3,"max_context":262144,"planned_bytes":82400000000}'
    assert _plan_from(monkeypatch, 1, f"{plan}\n") is None


def _cut_setup(monkeypatch, available_gb, recipe_sessions=None, base_gb=0.0):
    """_stub_start with paging on, `available_gb` free and a plan of base_gb plus an even share a session.

    81.2 GB for the registry's QWEN38_RAGON_SESSIONS (10 paged; 4 flat).
    """
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "1")
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

    mgr = VLLMServerManager()
    calls: dict = {}
    _stub_start(monkeypatch, mgr, calls)
    monkeypatch.setattr(mgr, "load_transient_gb", lambda model, weights_gb: (4.0, "test"))
    monkeypatch.setattr(mgr, "side_service_allowance", list)
    monkeypatch.setattr(
        "dreamference.hardware.hardware_manager.HardwareManager.detect_gb10_hardware",
        classmethod(
            lambda cls: HardwareTelemetry(
                is_gb10=True,
                gpu_name="NVIDIA GB10",
                driver_version="0",
                arch="aarch64",
                total_unified_memory_gb=121.0,
                available_memory_gb=available_gb,
                used_memory_gb=0.0,
                vram_gb=0.0,
            )
        ),
    )
    asked: list = []

    def plan(image, model, recipe):
        asked.append(recipe["sessions"])
        return {
            "sessions": recipe["sessions"],
            "batch": recipe["batch"],
            "max_context": 196608,
            "planned_bytes": int(
                base_gb * 1e9 + recipe["sessions"] * (81.2 - base_gb) / QWEN38_RAGON_SESSIONS * 1e9
            ),
        }

    monkeypatch.setattr(mgr, "ragon_serve_plan", plan)
    if recipe_sessions is not None:
        real = ModelMatrixRegistry.get_launch_overrides
        monkeypatch.setattr(
            ModelMatrixRegistry,
            "get_launch_overrides",
            classmethod(lambda cls, m, e=None: {**real(m, e), "sessions": recipe_sessions}),
        )
    calls["asked"] = asked
    return mgr, calls


def test_the_registrys_sessions_that_fit_start_unchanged_and_without_a_warning(monkeypatch, capsys):
    mgr, calls = _cut_setup(monkeypatch, 110.0)  # 81.2 + 17.2 + 4 = 102.4
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["asked"] == [QWEN38_RAGON_SESSIONS] == [10]
    assert "Only" not in capsys.readouterr().out


def test_short_memory_cuts_the_sessions_and_says_so(monkeypatch, capsys):
    mgr, calls = _cut_setup(monkeypatch, 85.0)  # 7 of 10 sessions: 56.8 + 17.2 + 4 = 78.0
    seen: dict = {}
    real = VLLMServerManager.build_launch_command
    monkeypatch.setattr(
        mgr,
        "build_launch_command",
        lambda **kw: seen.update(kw) or (_ for _ in ()).throw(TypeError("stop")),
    )
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["asked"] == [10, 9, 8, 7]
    assert seen["ragon_sessions"] == 7
    assert (
        "⚠️  Only 7 of 10 sessions fit in the memory available (85.0 GB)" in capsys.readouterr().out
    )
    from dreamference.hardware.model_matrix_registry import ENGINE_RAGON as RAGON

    monkeypatch.setattr(mgr, "is_docker_available", lambda: True)
    cmd = real(mgr, model=DEFAULT_MODEL_ALIAS, engine=RAGON, ragon_sessions=3)
    assert cmd[cmd.index("--sessions") + 1] == "3" and cmd[cmd.index("--batch") + 1] == "3"
    assert "--host-reserve-mb" not in cmd
    full = real(mgr, model=DEFAULT_MODEL_ALIAS, engine=RAGON)
    assert full[full.index("--sessions") + 1] == "10" and "--host-reserve-mb" not in full


def test_one_session_that_does_not_fit_still_aborts(monkeypatch, capsys):
    # A plan that is mostly weights: one session is still 61.6 GB, plus 17.2 + 4 for the reserve and the peak.
    mgr, calls = _cut_setup(monkeypatch, 60.0, base_gb=55.0)
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["asked"] == list(range(QWEN38_RAGON_SESSIONS, 0, -1))
    assert "Not enough memory to start ragon-serve." in capsys.readouterr().out


def test_vllm_server_manager_abort_falls_back_to_static_process_note(monkeypatch, capsys):
    """If `ps` blows up, _abort still reports the abort and exits with a static note."""
    mgr, _calls = _cut_setup(monkeypatch, 60.0, base_gb=55.0)

    def _boom(*a, **kw):
        raise OSError("ps exploded")

    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.subprocess.check_output", _boom
    )
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    out = capsys.readouterr().out
    assert "Could not retrieve process list." in out
    assert "Not enough memory to start ragon-serve." in out


def test_sessions_set_by_the_recipe_are_refused_not_cut(monkeypatch, capsys):
    mgr, calls = _cut_setup(monkeypatch, 40.0, recipe_sessions=3)  # 3 sessions need 45.6 GB
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["asked"] == [3]
    assert "Only" not in capsys.readouterr().out


@pytest.mark.parametrize("available_gb", [110.0, 85.0, 70.0])
def test_the_plan_only_call_and_the_launch_ask_the_engine_for_the_same_sessions(
    monkeypatch, available_gb
):
    """What --plan-only was asked is what the launch asks: sessions, batch and context agree, cut or not."""
    mgr, calls = _cut_setup(monkeypatch, available_gb)
    planned: list = []
    real_plan = mgr.ragon_serve_plan

    def plan(image, model, recipe):
        planned.append(
            RagonServeLaunchBuilder.server_args("repo", recipe, 8000, recipe.get("max_model_len"))
        )
        return real_plan(image, model, recipe)

    monkeypatch.setattr(mgr, "ragon_serve_plan", plan)
    seen: dict = {}
    monkeypatch.setattr(mgr, "is_docker_available", lambda: True)
    real_build = VLLMServerManager.build_launch_command
    monkeypatch.setattr(
        mgr,
        "build_launch_command",
        lambda **kw: (
            seen.setdefault("cmd", real_build(mgr, **kw))
            and (_ for _ in ()).throw(TypeError("stop"))
        ),
    )
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)

    def asked(args):
        return {f: args[args.index(f) + 1] for f in ("--sessions", "--batch", "--max-context")}

    assert asked(planned[-1]) == asked(seen["cmd"])
    assert asked(seen["cmd"])["--sessions"] == str(planned_sessions := calls["asked"][-1])
    assert planned_sessions == int(asked(planned[-1])["--sessions"])


def test_vllm_server_manager_fit_ragon_sessions_cuts_to_the_largest_that_fits(monkeypatch, capsys):
    # The loop walks down from the registry's count, asks the engine for its own plan each time and
    # stops at the first count that fits, saying so; with no subprocess, socket or clock, every plan
    # comes from the stub and the warning is the only output the cut may leave behind.
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "1")
    mgr = VLLMServerManager()
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)

    def plan(image, model, cut):
        assert image == QWEN38_RAGON_IMAGE and model == DEFAULT_MODEL_ALIAS
        assert cut["batch"] == min(cut["sessions"], recipe["batch"])
        return {
            "sessions": cut["sessions"],
            "batch": cut["batch"],
            "max_context": 262144,
            # 13 GB a session plus 2 GB of scratch: 3 sessions (43) fit in 50, 4 (46) would not.
            "planned_bytes": 13_000_000_000 * cut["sessions"] + 2_000_000_000,
        }

    monkeypatch.setattr(mgr, "ragon_serve_plan", plan)
    assert (
        mgr.fit_ragon_sessions(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe, 50.0, 12.0, 262_144)
        == 2
    )
    assert "Only 2 of 10 sessions fit in the memory available (50.0 GB)" in capsys.readouterr().out
    # No plan at all (an image older than --plan-only): not even one fits, the cut is refused.
    monkeypatch.setattr(mgr, "ragon_serve_plan", lambda *a, **k: None)
    assert (
        mgr.fit_ragon_sessions(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe, 50.0, 12.0, 262_144)
        is None
    )
    # Not even one session fits: the loop runs out without a warning.
    monkeypatch.setattr(
        mgr,
        "ragon_serve_plan",
        lambda *a, **k: {
            "sessions": 1,
            "batch": 1,
            "max_context": 4096,
            "planned_bytes": 60_000_000_000,
        },
    )
    assert (
        mgr.fit_ragon_sessions(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe, 50.0, 12.0, 262_144)
        is None
    )
    assert capsys.readouterr().out == ""


def test_every_ragon_serve_launch_passes_the_sparse_head_when_the_recipe_lists_the_feature():
    # Without --sparse-head-dir the engine serves "drafter head: full", 1-2 ms a step slower.

    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert "sparse-head" in recipe["engine_features"]
    expected = SGLangLaunchBuilder.snapshot_path(
        QWEN38_SPARSE_HEAD_ASSET["repo"], QWEN38_SPARSE_HEAD_ASSET["revision"]
    )
    for loopback in (True, False):
        args = RagonServeLaunchBuilder.server_args(
            "RadixArk/Qwen3.8-27B-NVFP4",
            recipe,
            8000,
            262144,
            host="127.0.0.1" if loopback else "0.0.0.0",
        )
        assert flag(args, "--sparse-head-dir") == expected
    older = {**recipe, "engine_features": []}
    assert "--sparse-head-dir" not in RagonServeLaunchBuilder.server_args(
        "RadixArk/Qwen3.8-27B-NVFP4", older, 8000, 262144
    )


def test_tool_call_canary_parsers_fall_back_to_the_generic_server_flags():
    from unittest import mock

    from dreamference.vllm_server.tool_call_canary import ToolCallCanary

    # No registry entry at all (None, or a served id the registry does not know).
    generic = {
        "tool": "the server's --tool-call-parser",
        "reasoning": "the server's --reasoning-parser",
        "template": "",
    }
    assert ToolCallCanary.parsers(None) == generic
    assert ToolCallCanary.parsers("a-served-id-the-registry-does-not-know") == generic
    # The registry lookup can also come back empty, None or raise; each loses only the names.
    for result, failure in ((None, None), ({}, None), (None, RuntimeError("no entry"))):
        with mock.patch(
            "dreamference.hardware.get_model_launch_overrides",
            return_value=result,
            side_effect=failure,
        ):
            assert ToolCallCanary.parsers("some-model-key") == generic


def _plan_start(monkeypatch, returncode, stdout="", stderr=""):
    """Starts the default model with `docker run --plan-only` stubbed; returns (manager, calls)."""
    import subprocess

    mgr = VLLMServerManager()
    calls: dict = {}
    _stub_start(monkeypatch, mgr, calls)
    monkeypatch.delattr(mgr, "ragon_serve_plan")  # the real one, over the stubbed subprocess
    seen: list = []

    def fake_run(cmd, **kw):
        seen.append(cmd)
        return subprocess.CompletedProcess(cmd, returncode, stdout=stdout, stderr=stderr)

    monkeypatch.setattr("dreamference.vllm_server.vllm_server_manager.subprocess.run", fake_run)
    return mgr, calls, seen


def test_plan_only_exit_3_stops_the_start_with_the_engines_reason(monkeypatch, capsys):
    reason = "This machine has 32 GiB of memory ... Use a machine with more memory."
    mgr, calls, _ = _plan_start(monkeypatch, 3, stderr=f"refused to start\n{reason}\n")
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    out = capsys.readouterr().out
    assert reason in out
    assert "gave no plan" not in out
    assert "engine" not in calls  # nothing was launched


def test_plan_only_exit_0_gives_the_plan_and_no_refusal(monkeypatch):
    line = '{"sessions": 4, "batch": 4, "max_context": 65536, "planned_bytes": 1000000000}'
    mgr, _, _ = _plan_start(monkeypatch, 0, stdout=line + "\n")
    recipe = get_model_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    VLLMServerManager.plan_refusal = []
    plan = mgr.ragon_serve_plan(QWEN38_RAGON_IMAGE, DEFAULT_MODEL_ALIAS, recipe)
    assert plan is not None and plan["sessions"] == 4
    assert VLLMServerManager.plan_refusal == []


def test_plan_only_other_failure_falls_back_and_logs_the_stderr_tail(monkeypatch, capsys):
    mgr, _, _ = _plan_start(monkeypatch, 1, stderr="boom happened")
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    out = capsys.readouterr().out
    assert "gave no plan" in out and "boom happened" in out


@pytest.mark.parametrize("docker_present", [False, True])
def test_launch_commands_build_when_the_machine_has_no_docker(
    monkeypatch: pytest.MonkeyPatch, docker_present: bool
) -> None:
    """All ten command-building cases succeed without a Docker binary or running daemon."""
    import shutil
    import subprocess

    real_which = shutil.which
    real_run = subprocess.run

    def fake_docker_which(cmd: str, *args, **kwargs):
        if cmd == "docker":
            return "/usr/bin/docker" if docker_present else None
        return real_which(cmd, *args, **kwargs)

    def fake_docker_run(cmd, *args, **kwargs):
        if isinstance(cmd, list) and cmd and cmd[0] == "docker":
            if not docker_present:
                raise FileNotFoundError("docker is not installed")
            return subprocess.CompletedProcess(
                cmd, 1, stdout=b"", stderr=b"Cannot connect to the Docker daemon"
            )
        return real_run(cmd, *args, **kwargs)

    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.shutil.which", fake_docker_which
    )
    monkeypatch.setattr(
        "dreamference.vllm_server.vllm_server_manager.subprocess.run", fake_docker_run
    )
    assert REAL_IS_DOCKER_AVAILABLE(VLLMServerManager()) is False

    for case in (
        test_ragon_serve_runs_inside_the_same_guarded_container_with_the_nights_flags,
        test_behind_the_gate_ragon_serve_listens_on_loopback_and_the_gate_runs_in_its_image,
        test_an_api_key_is_refused_on_ragon_serve_and_names_the_fallback,
        test_server_args_of_finds_ragon_serves_own_arguments,
        test_the_drift_check_compares_ragon_serve_with_its_own_recipe,
        test_the_drift_check_reads_a_flag_given_as_one_token_with_its_value,
        test_the_drafter_is_one_pinned_constant_away_from_the_scalesearch_one,
    ):
        case()
    test_paging_on_asks_for_ten_paged_sessions_but_an_engine_without_the_pool_does_not_get_them(
        monkeypatch
    )
    test_paging_off_per_launch_gives_the_default_recipe_its_flat_layout_without_the_pool(
        monkeypatch
    )
    test_with_ragon_serve_as_the_default_sglang_is_still_one_flag_away(monkeypatch)
