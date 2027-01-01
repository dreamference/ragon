"""`server start` outcomes in the CLI controller: ready, canary results, fatal, stopped, Ctrl-C."""

import contextlib
import itertools
import json
import subprocess
import sys
import threading
from unittest.mock import MagicMock

import pytest
import requests

from dreamference.cli import dreamference_cli_controller as ctl
from dreamference.hardware import resolve_model_hf_repo
from dreamference.hardware.hardware_manager import HardwareManager
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.node import NodeAdvertiser
from dreamference.vllm_server import VLLMServerManager
from dreamference.vllm_server.chat_template_patcher import ChatTemplatePatcher

C = ctl.DreamferenceCLIController
DRAFTED_MODEL = "qwen3.8-flash-next-nvfp4-mtp"


def _own_thread_sleeps(slept):
    """A `time.sleep` stand-in that records only this test's own sleeps.

    `time.sleep` is patched on the module, so two other callers would otherwise land in the
    test's list: a background thread another test left behind, and `subprocess`, whose
    `wait(timeout=...)` backs off through `time.sleep` (0.001 s doubling to 0.05 s) for as long
    as a child process runs.
    """
    owner = threading.get_ident()

    def sleep(seconds):
        caller = sys._getframe(1).f_globals.get("__name__")
        if threading.get_ident() == owner and caller != "subprocess":
            slept.append(seconds)

    return sleep


class _Monitor:
    server_ready = False
    fatal = None

    def __init__(self, ready=False, fatal=None):
        self.server_ready, self.fatal = ready, fatal

    def start(self):
        pass

    def stop(self):
        pass

    def get_status(self):
        return {"stages_reached": [], "elapsed_seconds": 1.5}

    def print_progress(self):
        pass


_MODEL = "qwen3.8-27b-nvfp4-dflash2"


@pytest.fixture(autouse=True)
def _no_advisor_service(monkeypatch):
    """These tests start a normal server on a machine without an Advisor service."""
    if sys.platform == "win32":
        from dreamference.advisor.windows_service_manager import WindowsServiceManager

        monkeypatch.setattr(WindowsServiceManager, "exists", lambda self: False)


@pytest.fixture(autouse=True)
def _no_model_list(monkeypatch):
    """No server runs behind these starts, so none lists the context it holds."""
    monkeypatch.setattr(VLLMServerManager, "served_context", lambda self: None, raising=False)


def _start(
    monkeypatch, monitor, *, start_server=None, warm=1.0, post=None, extra=("--model", _MODEL)
):
    monkeypatch.setattr(ctl, "create_model_loading_monitor", lambda *a, **k: monitor)
    monkeypatch.setattr(VLLMServerManager, "start_server", start_server or (lambda self, **k: None))
    monkeypatch.setattr(VLLMServerManager, "warm_up", lambda self: warm)
    from dreamference.vllm_server import DiffusionServerManager

    monkeypatch.setattr(
        DiffusionServerManager, "remove_leftover", classmethod(lambda cls, port=8001: None)
    )
    stopped = []
    monkeypatch.setattr(VLLMServerManager, "stop_server", lambda self, port=None: stopped.append(1))
    monkeypatch.setattr(NodeAdvertiser, "on_server_ready", classmethod(lambda cls: None))
    monkeypatch.setattr(NodeAdvertiser, "on_server_stopped", classmethod(lambda cls: None))
    monkeypatch.setattr(C, "_run_tool_call_canary", classmethod(lambda cls, *a: None))
    suggested = []
    monkeypatch.setattr(
        C, "_suggest_engine_fallback", classmethod(lambda cls, *a: suggested.append(a))
    )
    monkeypatch.setattr(
        requests,
        "post",
        post
        or (lambda *a, **k: MagicMock(status_code=200, json=lambda: {"choices": [{"text": "hi"}]})),
    )
    argv = ["server", "start", *extra]
    with contextlib.suppress(SystemExit):
        C.run_cli(argv)
    return None, stopped, suggested


def _resp(status, text=None):
    return MagicMock(status_code=status, json=lambda: {"choices": [{"text": text}]})


def test_dreamference_cli_controller_after_server_ready_reports_a_ready_diffusion_sidecar(
    monkeypatch, capsys
):
    """The ready path reports a diffusion sidecar that answers /health as 'ok'."""
    import time as time_mod

    from dreamference.hardware import ModelMatrixRegistry
    from dreamference.vllm_server import DiffusionServerManager

    sidecar = MagicMock()
    sidecar.check_health.return_value = True
    sidecar.get_load_state.return_value = "ok"
    sidecar.host = "http://localhost:8001"
    monkeypatch.setattr(
        requests,
        "get",
        lambda *a, **k: MagicMock(status_code=200, json=lambda: {"status": "ok"}),
    )
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(
        DiffusionServerManager,
        "start_server",
        lambda self, **k: True,
    )
    ticks = itertools.count(1.0, 1.0)
    monkeypatch.setattr(time_mod, "time", lambda: next(ticks))
    slept = []
    monkeypatch.setattr(time_mod, "sleep", _own_thread_sleeps(slept))

    _start(monkeypatch, _Monitor(ready=True))

    out = capsys.readouterr().out
    assert "Diffusion model ready at http://localhost:8001/v1" in out
    assert not slept


def test_ready_server_runs_a_passing_canary(monkeypatch, capsys):
    _start(monkeypatch, _Monitor(ready=True))
    assert "Canary Passed" in capsys.readouterr().out


def test_ready_server_with_failed_warm_up_and_corrupt_canary(monkeypatch, capsys):
    _, _, suggested = _start(
        monkeypatch, _Monitor(ready=True), warm=None, post=lambda *a, **k: _resp(200, "!!!")
    )
    out = capsys.readouterr().out
    assert "Warm-up request failed" in out and "Output corrupted" in out and suggested


def test_canary_skipped_on_http_error_and_on_exception(monkeypatch, capsys):
    _, _, suggested = _start(monkeypatch, _Monitor(ready=True), post=lambda *a, **k: _resp(500))
    assert "skipped" in capsys.readouterr().out and suggested

    def boom(*a, **k):
        raise requests.ConnectionError("down")

    _, _, suggested = _start(monkeypatch, _Monitor(ready=True), post=boom)
    assert "failed to execute" in capsys.readouterr().out and suggested


def test_fatal_monitor_stops_the_server(monkeypatch, capsys):
    monkeypatch.setattr(C, "_exit_unless_fall_back", classmethod(lambda cls, *a: None))
    _, stopped, _ = _start(
        monkeypatch, _Monitor(fatal="out of memory"), extra=("--model", _MODEL, "--engine", "ragon")
    )
    assert stopped and "out of memory" in capsys.readouterr().out


def test_stopped_container_is_reported(monkeypatch, capsys):
    monkeypatch.setattr(C, "_exit_unless_fall_back", classmethod(lambda cls, *a: None))
    _start(monkeypatch, _Monitor())
    assert "stopped before it answered" in capsys.readouterr().out


def test_fallback_after_fatal_hands_over_to_sglang(monkeypatch):
    handed = []
    monkeypatch.setattr(C, "_exit_unless_fall_back", classmethod(lambda cls, *a: "why"))
    monkeypatch.setattr(
        C, "_fall_back_to_sglang", classmethod(lambda cls, *a, origin: handed.append(origin))
    )
    _start(monkeypatch, _Monitor())
    assert len(handed) == 1


def test_runtime_error_before_the_container_goes_through_fall_back(monkeypatch):
    def refuse(self, **k):
        raise RuntimeError("no docker")

    seen = []
    monkeypatch.setattr(C, "_raise_unless_fall_back", classmethod(lambda cls, *a: seen.append(a)))
    _start(monkeypatch, _Monitor(), start_server=refuse)
    assert seen


def test_ctrl_c_terminates_the_process(monkeypatch, capsys):
    import subprocess

    def interrupt(self, **k):
        self.process = MagicMock()
        self.process.wait.side_effect = subprocess.TimeoutExpired("d", 5)
        raise KeyboardInterrupt

    _start(monkeypatch, _Monitor(), start_server=interrupt)
    assert "Shutting down" in capsys.readouterr().out


def test_dreamference_cli_controller_start_diffusion_sidecar_nulls_the_manager_on_failure(
    monkeypatch, capsys
):
    """A failing or raising diffusion start_server leaves no manager for the health poll."""
    import time as time_mod

    from dreamference.hardware import ModelMatrixRegistry
    from dreamference.vllm_server import DiffusionServerManager

    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    ticks = itertools.count(1.0, 1.0)
    monkeypatch.setattr(time_mod, "time", lambda: next(ticks))
    slept = []
    monkeypatch.setattr(time_mod, "sleep", _own_thread_sleeps(slept))

    # A False return (the docker failure the manager already reported) drops the handle,
    # so the ready path polls nothing: no sidecar line, no sleeping.
    monkeypatch.setattr(DiffusionServerManager, "start_server", lambda self, **k: False)
    _start(monkeypatch, _Monitor(ready=True))
    out = capsys.readouterr().out
    assert "Diffusion model ready" not in out and not slept

    # An exception while starting is caught, named, and the handle is dropped the same way.
    monkeypatch.setattr(
        DiffusionServerManager, "remove_leftover", classmethod(lambda cls, port=8001: None)
    )

    def start_sidecar_error(self, **k):
        raise RuntimeError("no docker")

    monkeypatch.setattr(DiffusionServerManager, "start_server", start_sidecar_error)
    _start(monkeypatch, _Monitor(ready=True))
    out = capsys.readouterr().out
    assert "Diffusion sidecar failed to start: no docker" in out and not slept


def test_dreamference_cli_controller_report_diffusion_state_polls_until_healthy(
    monkeypatch, capsys
):
    """The poll loop sleeps while /health answers non-200, then reports a ready sidecar."""
    import time as time_mod

    from dreamference.hardware import ModelMatrixRegistry
    from dreamference.vllm_server import DiffusionServerManager

    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(DiffusionServerManager, "start_server", lambda self, **k: True)

    sidecar_hits = []

    def sidecar_get(url, *a, **k):
        if url.endswith("/health"):
            sidecar_hits.append(1)
            if len(sidecar_hits) == 1:
                return MagicMock(status_code=503, json=dict)
            return MagicMock(status_code=200, json=lambda: {"status": "ok"})
        return MagicMock(status_code=200, json=lambda: {"data": [{"id": "m"}]})

    monkeypatch.setattr(requests, "get", sidecar_get)
    ticks = itertools.count(1.0, 1.0)
    monkeypatch.setattr(time_mod, "time", lambda: next(ticks))
    slept = []
    monkeypatch.setattr(time_mod, "sleep", _own_thread_sleeps(slept))

    _start(monkeypatch, _Monitor(ready=True))

    out = capsys.readouterr().out
    assert "Diffusion model ready at http://localhost:8001/v1" in out
    assert sidecar_hits == [1, 1, 1]
    assert slept == [2]


def test_dreamference_cli_controller_report_diffusion_state_reports_load_failure(
    monkeypatch, capsys
):
    """A /health 'error' payload reports the failed load and the sidecar's container name."""
    import time as time_mod

    from dreamference.hardware import ModelMatrixRegistry
    from dreamference.vllm_server import DiffusionServerManager

    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(DiffusionServerManager, "start_server", lambda self, **k: True)

    def sidecar_get(url, *a, **k):
        if url.endswith("/health"):
            return MagicMock(status_code=200, json=lambda: {"status": "error", "error": "crashed"})
        return MagicMock(status_code=200, json=lambda: {"data": [{"id": "m"}]})

    monkeypatch.setattr(requests, "get", sidecar_get)
    ticks = itertools.count(1.0, 1.0)
    monkeypatch.setattr(time_mod, "time", lambda: next(ticks))
    slept = []
    monkeypatch.setattr(time_mod, "sleep", _own_thread_sleeps(slept))

    _start(monkeypatch, _Monitor(ready=True))

    out = capsys.readouterr().out
    assert "failed to load: crashed" in out
    assert "dreamference-diffusion-8001" in out
    assert not slept


def test_dreamference_cli_controller_report_diffusion_state_reports_still_loading(
    monkeypatch, capsys
):
    """A 'loading' /health payload reports the sidecar as still loading in the background."""
    import time as time_mod

    from dreamference.hardware import ModelMatrixRegistry
    from dreamference.vllm_server import DiffusionServerManager

    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(DiffusionServerManager, "start_server", lambda self, **k: True)

    def sidecar_get(url, *a, **k):
        if url.endswith("/health"):
            return MagicMock(status_code=200, json=lambda: {"status": "loading"})
        return MagicMock(status_code=200, json=lambda: {"data": [{"id": "m"}]})

    monkeypatch.setattr(requests, "get", sidecar_get)
    ticks = itertools.count(1.0, 1.0)
    monkeypatch.setattr(time_mod, "time", lambda: next(ticks))
    slept = []
    monkeypatch.setattr(time_mod, "sleep", _own_thread_sleeps(slept))

    _start(monkeypatch, _Monitor(ready=True))

    out = capsys.readouterr().out
    assert "still loading in background (state: loading)" in out
    assert not slept


def _launched(monkeypatch, *extra, model="qwen2.5-coder-32b"):
    """`server start` through the real `VLLMServerManager.start_server`, up to Docker.

    The stand-ins are the machine (GB10, host safety, memory), the Hub download and Docker itself,
    which records what it is given. Without a `model` the command names none.

    Returns:
        tuple[list[str], dict]: The engine's `docker run` command and the environment it got.
    """
    from dreamference.hardware.hardware_telemetry import HardwareTelemetry
    from dreamference.vllm_server import psi_watchdog

    runs = []

    def run(cmd, *args, **kwargs):
        runs.append((list(cmd), dict(kwargs.get("env") or {})))
        return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

    machine = HardwareTelemetry(
        is_gb10=True,
        gpu_name="NVIDIA GB10",
        driver_version="0",
        arch="aarch64",
        total_unified_memory_gb=128.0,
        available_memory_gb=128.0,
        used_memory_gb=0.0,
        vram_gb=0.0,
    )
    monkeypatch.setattr(subprocess, "run", run)
    monkeypatch.setattr(subprocess, "Popen", lambda *a, **k: MagicMock(stdout=None, pid=1234))
    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)
    monkeypatch.setattr(VLLMServerManager, "ensure_docker_image", lambda self, img=None: True)
    monkeypatch.setattr(VLLMServerManager, "check_host_safety", classmethod(lambda cls: None))
    monkeypatch.setattr(VLLMServerManager, "_stop_index_scopes", lambda self: None)
    monkeypatch.setattr(VLLMServerManager, "_evict_model_page_cache", lambda self, m: 0.0)
    monkeypatch.setattr(HardwareManager, "detect_gb10_hardware", classmethod(lambda cls: machine))
    monkeypatch.setattr(
        ModelDownloader, "is_model_complete", classmethod(lambda cls, *a, **k: True)
    )
    # Read from the checkpoint the stand-in download did not fetch.
    monkeypatch.setattr(ChatTemplatePatcher, "prepare", classmethod(lambda cls, *a: "template"))
    monkeypatch.setattr("dreamference.hardware.download_model", lambda *a, **k: None)
    monkeypatch.setattr("dreamference.hardware.download_recipe_companions", lambda *a, **k: None)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: None)

    argv = [*(["--model", model] if model else []), "--no-gate", *extra]
    start = VLLMServerManager.start_server
    _start(monkeypatch, _Monitor(ready=True), start_server=start, extra=argv)
    launches = [r for r in runs if r[0][:3] == ["docker", "run", "-d"]]
    assert len(launches) == 1, runs
    return launches[0]


def _value(cmd, flag):
    return cmd[cmd.index(flag) + 1] if flag in cmd else None


def test_server_start_max_context_is_the_length_the_engine_is_given(monkeypatch):
    cmd, _ = _launched(monkeypatch, "--max-context", "12000")
    assert _value(cmd, "--max-model-len") == "12000"


def test_server_start_no_draft_launches_the_engine_without_the_recipes_drafter(monkeypatch):
    cmd, _ = _launched(monkeypatch, "--no-draft", model=DRAFTED_MODEL)
    assert "--speculative-config" not in cmd


def test_server_start_launches_the_recipes_drafter_without_no_draft(monkeypatch):
    cmd, _ = _launched(monkeypatch, model=DRAFTED_MODEL)
    assert _value(cmd, "--speculative-config")


def test_server_start_quantization_is_the_one_the_engine_is_given(monkeypatch):
    cmd, _ = _launched(monkeypatch, "--quantization", "int8")
    assert _value(cmd, "--quantization") == "int8"


@pytest.fixture
def launched_after_init(monkeypatch, tmp_path):
    """Starts with no flag for either model, on the file `ragon-admin init` writes for the two.

    That `init` puts both flags into the file is
    tests/test_cli_entry_points.py::test_init_keeps_every_option_it_was_given.
    """
    from dreamference.config.config_generator import generate_default_init_config

    saved = {"model": "qwen2.5-coder-32b", "draft_model": "qwen2.5-coder-1.5b"}
    config = generate_default_init_config(tmp_path / "saved.toml", saved, False)
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(config))
    for name in ("DREAMFERENCE_MODEL", "DREAMFERENCE_DRAFT_MODEL"):
        monkeypatch.delenv(name, raising=False)
    return lambda *extra: _launched(monkeypatch, *extra, model=None)[0]


def test_server_start_serves_the_model_that_init_saved(launched_after_init):
    cmd = launched_after_init("--no-draft")
    assert cmd[cmd.index("serve") + 1] == resolve_model_hf_repo("qwen2.5-coder-32b")
    assert "--speculative-config" not in cmd


def test_server_start_gives_the_engine_the_drafter_that_init_saved(launched_after_init):
    speculative = json.loads(_value(launched_after_init(), "--speculative-config") or "{}")
    assert speculative.get("model") == resolve_model_hf_repo("qwen2.5-coder-1.5b")


def test_the_saved_drafter_is_not_given_to_another_model(launched_after_init, capsys):
    cmd = launched_after_init("--model", DRAFTED_MODEL)
    assert "qwen2.5-coder-1.5b" not in (_value(cmd, "--speculative-config") or "").lower()
    assert "qwen2.5-coder-1.5b" in capsys.readouterr().out


SAVED_MODEL, SAVED_DRAFTER = "qwen2.5-coder-32b", "qwen2.5-coder-1.5b"
OTHER_DRAFTER = "example/another-drafter"


def _launched_drafter(cmd):
    return json.loads(_value(cmd, "--speculative-config") or "{}").get("model")


@pytest.mark.parametrize(
    ("env_model", "env_drafter", "flag_model", "drafter"),
    [
        # The file's pair alone, and beside a model from the environment.
        (None, None, None, SAVED_DRAFTER),
        (None, None, DRAFTED_MODEL, None),
        (SAVED_MODEL, None, None, SAVED_DRAFTER),
        (DRAFTED_MODEL, None, None, None),
        (DRAFTED_MODEL, None, SAVED_MODEL, SAVED_DRAFTER),
        (DRAFTED_MODEL, None, DRAFTED_MODEL, None),
        # The environment's drafter is for the model in force there: its own, else the file's.
        (None, OTHER_DRAFTER, None, OTHER_DRAFTER),
        (None, OTHER_DRAFTER, DRAFTED_MODEL, None),
        (SAVED_MODEL, OTHER_DRAFTER, None, OTHER_DRAFTER),
        (SAVED_MODEL, OTHER_DRAFTER, DRAFTED_MODEL, None),
        # Two pairs: the started model gets its own.
        (DRAFTED_MODEL, OTHER_DRAFTER, SAVED_MODEL, SAVED_DRAFTER),
        (DRAFTED_MODEL, OTHER_DRAFTER, None, OTHER_DRAFTER),
        # An empty drafter in the environment is "none" for the model in force there.
        (None, "", None, None),
    ],
)
def test_a_configured_drafter_starts_only_with_the_model_of_its_own_source(
    launched_after_init, monkeypatch, env_model, env_drafter, flag_model, drafter
):
    for name, value in (
        ("DREAMFERENCE_MODEL", env_model),
        ("DREAMFERENCE_DRAFT_MODEL", env_drafter),
    ):
        if value is not None:
            monkeypatch.setenv(name, value)

    cmd = launched_after_init(*(["--model", flag_model] if flag_model else []))

    started = flag_model or env_model or SAVED_MODEL
    assert cmd[cmd.index("serve") + 1] == resolve_model_hf_repo(started)
    configured = {resolve_model_hf_repo(name) for name in (SAVED_DRAFTER, OTHER_DRAFTER)}
    given = _launched_drafter(cmd)
    # A model that gets no configured drafter keeps its recipe's own.
    assert (given if given in configured else None) == (drafter and resolve_model_hf_repo(drafter))


@pytest.mark.parametrize("flag_model", [None, DRAFTED_MODEL])
def test_the_environments_pair_needs_no_file(monkeypatch, tmp_path, flag_model):
    empty = tmp_path / "empty.toml"
    empty.touch()
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(empty))
    monkeypatch.setenv("DREAMFERENCE_MODEL", SAVED_MODEL)
    monkeypatch.setenv("DREAMFERENCE_DRAFT_MODEL", SAVED_DRAFTER)

    cmd, _ = _launched(monkeypatch, *(["--model", flag_model] if flag_model else []), model=None)

    given = _launched_drafter(cmd) == resolve_model_hf_repo(SAVED_DRAFTER)
    assert given is (flag_model is None)


def test_the_notice_names_the_model_the_saved_drafter_is_for(
    launched_after_init, monkeypatch, capsys
):
    monkeypatch.setenv("DREAMFERENCE_MODEL", DRAFTED_MODEL)
    launched_after_init()
    assert f"'{SAVED_DRAFTER}' is for {SAVED_MODEL};" in capsys.readouterr().out


@pytest.mark.parametrize("model", [SAVED_MODEL, _MODEL])
def test_only_an_sglang_start_asks_the_server_for_the_context_it_holds(monkeypatch, model):
    asked = []
    monkeypatch.setattr(VLLMServerManager, "served_context", lambda self: asked.append(self.host))
    _launched(monkeypatch, "--max-context", "12000", model=model)
    assert asked == []


def test_server_start_draft_model_is_the_drafter_the_engine_is_given(monkeypatch):
    cmd, _ = _launched(monkeypatch, "--draft-model", "qwen2.5-coder-1.5b")
    assert json.loads(_value(cmd, "--speculative-config"))["model"] == resolve_model_hf_repo(
        "qwen2.5-coder-1.5b"
    )


def test_server_start_num_speculative_tokens_is_the_depth_the_engine_is_given(monkeypatch):
    cmd, _ = _launched(
        monkeypatch, "--draft-model", "qwen2.5-coder-1.5b", "--num-speculative-tokens", "7"
    )
    assert json.loads(_value(cmd, "--speculative-config"))["num_speculative_tokens"] == 7


def test_server_start_hf_token_reaches_the_container_and_stays_off_its_command(monkeypatch):
    monkeypatch.delenv("HF_TOKEN", raising=False)
    monkeypatch.delenv("DREAMFERENCE_HF_TOKEN", raising=False)
    cmd, env = _launched(monkeypatch, "--hf-token", "hf_placeholder_for_the_test")
    assert "HF_TOKEN" in cmd
    assert env["HF_TOKEN"] == "hf_placeholder_for_the_test"
    assert not any("hf_placeholder_for_the_test" in word for word in cmd)


def test_server_start_attention_backend_is_the_one_the_engine_is_given(monkeypatch):
    cmd, _ = _launched(monkeypatch, "--attention-backend", "FLASH_ATTN")
    assert _value(cmd, "--attention-backend") == "FLASH_ATTN"


def test_server_start_kv_cache_dtype_is_the_one_the_engine_is_given(monkeypatch):
    cmd, _ = _launched(monkeypatch, "--kv-cache-dtype", "fp8_e5m2")
    assert _value(cmd, "--kv-cache-dtype") == "fp8_e5m2"


def test_server_start_api_key_is_the_one_the_engine_asks_for(monkeypatch):
    cmd, _ = _launched(monkeypatch, "--api-key", "placeholder-key")
    assert _value(cmd, "--api-key") == "placeholder-key"


def test_dreamference_cli_controller_start_diffusion_sidecar_uses_the_flagged_model(
    monkeypatch, capsys
):
    """`server start --diffusion-model` starts the sidecar with that model, not the configured one."""
    import time as time_mod

    from dreamference.hardware import ModelMatrixRegistry
    from dreamference.vllm_server import DiffusionServerManager

    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))

    sidecar_started = []

    def start_sidecar(self, **k):
        sidecar_started.append(k)
        return True

    monkeypatch.setattr(DiffusionServerManager, "start_server", start_sidecar)
    monkeypatch.setattr(
        requests,
        "get",
        lambda *a, **k: MagicMock(status_code=200, json=lambda: {"status": "ok"}),
    )
    ticks = itertools.count(1.0, 1.0)
    monkeypatch.setattr(time_mod, "time", lambda: next(ticks))
    slept = []
    monkeypatch.setattr(time_mod, "sleep", _own_thread_sleeps(slept))

    _start(
        monkeypatch,
        _Monitor(ready=True),
        extra=["--model", _MODEL, "--diffusion-model", "my-diffusion-checkpoint"],
    )

    assert sidecar_started
    assert sidecar_started[0]["model"] == "my-diffusion-checkpoint"
    assert "Diffusion model ready at http://localhost:8001/v1" in capsys.readouterr().out


def test_server_start_refuses_num_scheduler_steps_which_no_engine_takes(monkeypatch, capsys):
    launched = []
    monkeypatch.setattr(VLLMServerManager, "start_server", lambda self, **k: launched.append(k))
    argv = ["server", "start", "--model", "qwen3.8-27b-nvfp4-dflash2"]
    with pytest.raises(SystemExit) as refusal:
        C.run_cli([*argv, "--num-scheduler-steps", "3"])
    assert "no engine Ragon starts takes a scheduler-step count" in str(refusal.value.code)
    assert not launched


def test_server_start_says_a_config_line_for_scheduler_steps_is_ignored(monkeypatch, capsys):
    config = MagicMock(file_data={"num_scheduler_steps": 3})
    C._refuse_scheduler_steps(MagicMock(num_scheduler_steps=None), config)
    assert "num_scheduler_steps is ignored" in capsys.readouterr().out


@pytest.mark.skipif(sys.platform != "linux", reason="the units are systemd's")
@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6980: the bridges are not looked at"
)
def test_a_started_secondary_keeps_no_phone_bridge(monkeypatch, tmp_path, capsys):
    """BRIDGES_ON_PRIMARY 7.2: the user's units are stopped for good, Signal's is named."""
    from dreamference.node.node_browser import NodeBrowser

    home = tmp_path / "home"
    role = home / ".config/dreamference/node-advertise.json"
    role.parent.mkdir(parents=True)
    role.write_text('{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}')
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, **kwargs: []))
    monkeypatch.setattr(C, "_ensure_node_sidecars", classmethod(lambda cls, *args: None))
    run = subprocess.run
    asked = []

    def stand_in(argv, *args, **kwargs):
        if argv[0] not in {"systemctl", "docker", "tailscale"}:
            return run(argv, *args, **kwargs)
        asked.append(argv)
        if "list-units" in argv:
            return subprocess.CompletedProcess(
                argv, 0, "ragon-signal.service loaded active running", ""
            )
        if "is-enabled" in argv:
            return subprocess.CompletedProcess(argv, 0, "enabled", "")
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(subprocess, "run", stand_in)
    _start(monkeypatch, _Monitor(ready=True))

    said = capsys.readouterr().out
    if "Canary Passed" not in said:
        pytest.fail("the server did not start")
    for unit in ("ragon-chat.service", "ragon-matrix-proxy.socket"):
        assert ["systemctl", "--user", "disable", "--now", unit] in asked
    assert ["docker", "stop", "dreamference-matrix"] in asked
    assert "ragon signal stop" in said
    notice = home / ".local/share/dreamference/bridges-moved.txt"
    assert "ragon signal stop" in notice.read_text()
