"""`ragon-admin server start` once the model answers, and the `server` commands around it.

The failure exits are tested in test_cli_entry_points.py; these cover what a start that succeeds,
or is interrupted, leaves behind: the node's advertised state, the NVFP4 canary's verdict and
the warm-up warning. Nothing here reaches Docker, a model server or the network.
"""

import shutil
import subprocess
import sys
from types import SimpleNamespace

import pytest

from dreamference.chat.api_sidecars import ApiSidecars
from dreamference.chat.google_service import GoogleService
from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.chat.speech_sidecar import SpeechSidecar
from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware.hardware_manager import HardwareManager
from dreamference.hardware.hardware_telemetry import HardwareTelemetry
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.node import NodeAdvertiser
from dreamference.vllm_server import DiffusionServerManager, VLLMServerManager
from dreamference.vllm_server.adapter_start import AdapterStart


class Monitor:
    """A loading monitor that reports ready after `polls` status reads."""

    def __init__(self, polls=0):
        self.polls = polls
        self.fatal = None
        self.stopped = False

    @property
    def server_ready(self):
        return self.polls <= 0

    def get_status(self):
        self.polls -= 1
        return {"stages_reached": ["weights"], "elapsed_seconds": 12.0}

    def print_progress(self):
        pass

    def start(self):
        pass

    def stop(self):
        self.stopped = True


class Process:
    def __init__(self, wait_times_out=False):
        self.wait_times_out = wait_times_out
        self.terminated = self.killed = False

    def poll(self):
        return None

    def terminate(self):
        self.terminated = True

    def wait(self, timeout=None):
        if self.wait_times_out:
            raise subprocess.TimeoutExpired("docker", timeout)
        return 0

    def kill(self):
        self.killed = True


class Response:
    def __init__(self, status_code, text=""):
        self.status_code = status_code
        self._text = text

    def json(self):
        return {"choices": [{"text": self._text}]}


@pytest.fixture
def start(monkeypatch):
    """Stubs every outside effect of `server start`; returns what the start did."""
    if sys.platform == "win32":
        from dreamference.advisor.windows_service_manager import WindowsServiceManager

        monkeypatch.setattr(WindowsServiceManager, "exists", lambda self: False)
    seen = {"node": [], "fallback": [], "posts": [], "monitor": Monitor(), "warm_up": 1.5}
    for sidecar in (GoogleService, SpeechSidecar, ImageSearchSidecar):
        monkeypatch.setattr(sidecar, "ensure_on_node", classmethod(lambda cls, *a, **k: None))
    for event in ("on_server_starting", "on_server_ready", "on_server_stopped"):
        monkeypatch.setattr(
            NodeAdvertiser,
            event,
            classmethod(lambda cls, *a, _e=event, **k: seen["node"].append(_e)),
        )
    monkeypatch.setattr(controller, "create_model_loading_monitor", lambda *a, **k: seen["monitor"])
    monkeypatch.setattr(VLLMServerManager, "start_server", lambda self, **_: None)
    monkeypatch.setattr(VLLMServerManager, "warm_up", lambda self: seen["warm_up"])
    monkeypatch.setattr(
        DiffusionServerManager, "remove_leftover", classmethod(lambda cls, port=8001: None)
    )
    monkeypatch.setattr(
        DreamferenceCLIController, "_run_tool_call_canary", classmethod(lambda cls, *a, **k: True)
    )
    monkeypatch.setattr(
        DreamferenceCLIController,
        "_suggest_engine_fallback",
        classmethod(lambda cls, model, engine, what: seen["fallback"].append(what)),
    )
    monkeypatch.setattr("dreamference.hardware.resolve_model_hf_repo", lambda alias: "served/model")

    def post(url, json=None, timeout=None):
        seen["posts"].append(url)
        reply = seen.get("reply", Response(200, "Hello there"))
        if isinstance(reply, Exception):
            raise reply
        return reply

    monkeypatch.setattr("requests.post", post)
    monkeypatch.setattr(controller.time, "sleep", lambda s: None)
    return seen


REAL_WARM_UP = VLLMServerManager.warm_up
REAL_START_SERVER = VLLMServerManager.start_server
NVFP4 = ["server", "start", "--no-diffusion", "--model", "qwen3.8-27b-nvfp4-dflash2"]


@pytest.mark.parametrize("gated", [False, True])
def test_authenticated_start_reports_ready(start, monkeypatch, capsys, gated):
    from dreamference.node.node_settings import NodeSettings
    from dreamference.node.service_key import ServiceKey
    from dreamference.vllm_server.model_gate import ModelGate

    credentials = {False: "fixture-engine-key", True: "fixture-node-key"}
    credential = credentials[gated]
    expected = f"Bearer {credential}"
    authenticated = []

    class ModelList:
        def __init__(self, status_code):
            self.status_code = status_code

        def json(self):
            return {"data": [{"id": "served/model"}]}

    def get(url, headers=None, **options):
        assert url == "http://localhost:8000/v1/models"
        assert options["proxies"] == {"http": "", "https": "", "all": ""}
        assert options["allow_redirects"] is False
        return ModelList(200 if (headers or {}).get("Authorization") == expected else 401)

    def post(url, json, headers=None, **options):
        assert url.startswith("http://localhost:8000/v1/")
        assert options["proxies"] == {"http": "", "https": "", "all": ""}
        assert options["allow_redirects"] is False
        authenticated.append((url.rsplit("/", 1)[-1], json["max_tokens"]))
        status = 200 if (headers or {}).get("Authorization") == expected else 401
        return Response(status, "Hello")

    def launch(manager, **kwargs):
        manager._take_public_port(["docker", "run"], kwargs, None, gated)
        start["monitor"].polls = int(not manager.check_health())

    monkeypatch.setattr(ModelGate, "start", lambda *args: gated)
    monkeypatch.setattr(ModelGate, "write_served", lambda *args: None)
    monkeypatch.setattr(ModelGate, "remove", lambda *args: None)
    monkeypatch.setattr(ModelGate, "stop_web", lambda: None)
    monkeypatch.setattr(NodeSettings, "auth_enforce", lambda: gated)
    monkeypatch.setattr(ServiceKey, "read", lambda: credentials[True])
    monkeypatch.setattr(VLLMServerManager, "start_server", launch)
    monkeypatch.setattr(VLLMServerManager, "warm_up", REAL_WARM_UP)
    monkeypatch.setattr("requests.get", get)
    monkeypatch.setattr("requests.post", post)

    args = NVFP4 if gated else [*NVFP4, "--engine", "sglang", "--no-gate", "--api-key", credential]
    DreamferenceCLIController.run_cli(args)

    assert start["node"][-1] == "on_server_ready"
    assert authenticated == [("completions", 1), ("completions", 128), ("completions", 10)]
    output = capsys.readouterr().out
    assert "Canary Passed" in output and "Warm-up done" in output


def test_stop_during_default_load_suppresses_fallback(start, monkeypatch, capsys):
    launches = []
    stopped = False

    def stop(self, port):
        nonlocal stopped
        stopped = True
        return True

    def poll():
        if not stopped:
            DreamferenceCLIController.run_cli(["server", "stop"])
        return 0

    def launch(self, *, engine, **_):
        launches.append(engine)
        if len(launches) == 1:
            self.process = SimpleNamespace(poll=poll)

    start["monitor"] = Monitor(polls=1)
    monkeypatch.setattr(VLLMServerManager, "start_server", launch)
    monkeypatch.setattr(VLLMServerManager, "stop_server", stop)
    monkeypatch.setattr(VLLMServerManager, "remove_server", lambda self, **_: None)
    monkeypatch.setattr(ApiSidecars, "stop_on_node", classmethod(lambda cls: []))
    try:
        DreamferenceCLIController.run_cli(NVFP4)
    except SystemExit as exc:
        assert exc.code in (0, 1)

    assert stopped
    assert len(launches) == 1, (
        f"server stop triggered another engine launch: {launches}; {capsys.readouterr().out}"
    )


@pytest.mark.parametrize("during", ["sidecar setup", "download"])
def test_stop_before_the_launch_starts_no_engine(start, monkeypatch, during):
    """A stop during the sidecar setup or the download must not be followed by the launch."""
    launches = []

    def stop_once(*_, **__):
        DreamferenceCLIController.run_cli(["server", "stop"])

    roomy = HardwareTelemetry(
        is_gb10=True,
        gpu_name="NVIDIA GB10",
        driver_version="0",
        arch="aarch64",
        total_unified_memory_gb=128.0,
        available_memory_gb=128.0,
        used_memory_gb=0.0,
        vram_gb=0.0,
    )
    monkeypatch.setattr(HardwareManager, "detect_gb10_hardware", classmethod(lambda cls: roomy))
    monkeypatch.setattr(VLLMServerManager, "start_server", REAL_START_SERVER)
    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: True)
    monkeypatch.setattr(VLLMServerManager, "ensure_docker_image", lambda self, *a: True)
    monkeypatch.setattr(VLLMServerManager, "check_host_safety", classmethod(lambda cls: None))
    monkeypatch.setattr(VLLMServerManager, "_evict_model_page_cache", lambda self, model: 0.0)
    monkeypatch.setattr(
        VLLMServerManager, "build_launch_command", lambda self, **_: ["docker", "run", "image"]
    )
    monkeypatch.setattr(VLLMServerManager, "_launch", lambda self, *a: launches.append(a))
    monkeypatch.setattr(
        VLLMServerManager, "ragon_serve_plan", classmethod(lambda cls, *a, **k: None)
    )
    monkeypatch.setattr(VLLMServerManager, "stop_server", lambda self, port=8000, **_: True)
    monkeypatch.setattr(ApiSidecars, "stop_on_node", classmethod(lambda cls: []))
    monkeypatch.setattr(
        "dreamference.hardware.download_model",
        stop_once if during == "download" else lambda *a, **k: None,
    )
    if during == "sidecar setup":
        monkeypatch.setattr(DreamferenceCLIController, "_ensure_node_sidecars", stop_once)

    with pytest.raises(SystemExit, match="stopped or replaced"):
        DreamferenceCLIController.run_cli(NVFP4)

    assert launches == []
    assert start["node"][-1] == "on_server_stopped"


def test_a_ready_server_is_advertised_ready_and_never_stopped(start, monkeypatch, capsys):
    # The status loop runs until the monitor sees the server answer; the advertiser then says
    # `ready`, and the finally block must not take that back with `stopped`.
    def running(self, **_):
        self.process = Process()

    start["monitor"] = Monitor(polls=2)
    monkeypatch.setattr(VLLMServerManager, "start_server", running)
    DreamferenceCLIController.run_cli(NVFP4)
    assert start["node"] == ["on_server_starting", "on_server_ready"]
    assert start["monitor"].stopped
    out = capsys.readouterr().out
    assert "Server Ready!" in out and "Warm-up done in 1.5s" in out
    assert start["fallback"] == []


def test_a_failed_warm_up_is_a_warning_not_a_failure(start, capsys):
    start["warm_up"] = None
    DreamferenceCLIController.run_cli(NVFP4)
    out = capsys.readouterr().out
    assert "Warm-up request failed" in out and "Server Ready!" in out
    assert start["node"][-1] == "on_server_ready"


@pytest.mark.parametrize(
    "reply, suggested",
    [
        (Response(200, "Hello there"), False),
        (Response(200, "! ! !!"), True),
        (Response(503), True),
        (OSError("connection refused"), True),
    ],
    ids=["healthy", "all-bangs", "http-error", "unreachable"],
)
def test_the_nvfp4_canary_suggests_another_engine_unless_the_output_is_healthy(
    start, reply, suggested
):
    # On SM12x the wrong kernel backend emits only '!' rather than failing; that output, an error
    # reply or no reply at all each send the user to the fallback engine.
    start["reply"] = reply
    DreamferenceCLIController.run_cli(NVFP4)
    assert start["posts"] == ["http://localhost:8000/v1/completions"]
    assert start["fallback"] == (["the NVFP4 canary"] if suggested else [])


def test_a_model_that_is_not_nvfp4_skips_the_canary(start, monkeypatch):
    monkeypatch.setattr(
        DreamferenceCLIController, "_server_engine", classmethod(lambda cls, *a, **k: None)
    )
    monkeypatch.setattr(
        DreamferenceCLIController,
        "_engine_for_adapters",
        classmethod(lambda cls, model, engine, **k: engine),
    )
    monkeypatch.setattr("dreamference.hardware.get_model_launch_overrides", lambda *a, **k: {})
    DreamferenceCLIController.run_cli(
        ["server", "start", "--no-diffusion", "--model", "some/int4-model"]
    )
    assert start["posts"] == [] and start["fallback"] == []
    assert start["node"][-1] == "on_server_ready"


@pytest.mark.parametrize("wait_times_out", [False, True])
def test_ctrl_c_during_the_load_stops_the_container_and_the_advertised_loading(
    start, monkeypatch, capsys, wait_times_out
):
    # The container is terminated, killed when it does not go within five seconds, and the
    # node stops saying `loading` so clients do not wait for a model that is not coming.
    process = Process(wait_times_out)

    def interrupted(self, **_):
        self.process = process
        raise KeyboardInterrupt

    start["monitor"] = Monitor(polls=99)
    monkeypatch.setattr(VLLMServerManager, "start_server", interrupted)
    DreamferenceCLIController.run_cli(NVFP4)
    assert process.terminated and process.killed == wait_times_out
    assert start["node"] == ["on_server_starting", "on_server_stopped"]
    assert "Shutting down server" in capsys.readouterr().out


def test_a_detached_load_interrupt_stops_the_new_container(start, monkeypatch):
    process = Process()
    process.stdout = None
    container_id = "a" * 64
    stopped = []

    def docker(command, **_):
        if command[:2] == ["docker", "stop"] and command[2] != "dreamference-gate-8000":
            stopped.append(command[2])
        return subprocess.CompletedProcess(command, 0, stdout=container_id + "\n")

    def follow(command, **_):
        assert command == ["docker", "logs", "-f", container_id]
        return process

    def launch(manager, **kwargs):
        manager._launch(["docker", "run", "fixture"], kwargs, None, False, True, AdapterStart())

    def interrupt(_):
        raise KeyboardInterrupt

    start["monitor"] = Monitor(polls=99)
    monkeypatch.setattr(subprocess, "run", docker)
    monkeypatch.setattr(subprocess, "Popen", follow)
    monkeypatch.setattr(VLLMServerManager, "start_server", launch)
    monkeypatch.setattr(VLLMServerManager, "_replace_old_engine", lambda *args: False)
    monkeypatch.setattr(VLLMServerManager, "_take_public_port", lambda self, cmd, *args: cmd)
    monkeypatch.setattr(controller.time, "sleep", interrupt)

    DreamferenceCLIController.run_cli(NVFP4)

    assert process.terminated
    assert start["node"][-1] == "on_server_stopped"
    assert stopped == [container_id]


def test_ctrl_c_before_the_container_ran_still_clears_loading(start, monkeypatch):
    def interrupted(self, **_):
        raise KeyboardInterrupt

    start["monitor"] = Monitor(polls=99)
    monkeypatch.setattr(VLLMServerManager, "start_server", interrupted)
    DreamferenceCLIController.run_cli(NVFP4)
    assert start["node"] == ["on_server_starting", "on_server_stopped"]


@pytest.mark.parametrize("step", ["_ensure_node_sidecars", "_start_diffusion_sidecar"])
def test_ctrl_c_while_a_sidecar_is_set_up_clears_loading_and_loads_no_model(
    start, monkeypatch, step
):
    # Setting a sidecar up can take long (a download), and nothing has been launched yet.
    def interrupted(cls, *_):
        raise KeyboardInterrupt

    launched = []
    monkeypatch.setattr(DreamferenceCLIController, step, classmethod(interrupted))
    monkeypatch.setattr(VLLMServerManager, "start_server", lambda self, **_: launched.append(1))
    with pytest.raises(KeyboardInterrupt):  # main() says goodbye
        DreamferenceCLIController.run_cli(NVFP4)
    assert start["node"] == ["on_server_starting", "on_server_stopped"]
    assert launched == []


@pytest.mark.parametrize("operation", ["start", "stop", "remove"])
def test_a_refused_replacement_preserves_the_serving_advertisement(
    monkeypatch, tmp_path, operation
):
    from dreamference.node.node_service_file import NodeServiceFile

    service = tmp_path / "ragon-node.service"
    service.write_text(NodeServiceFile.render(8000, "a" * 32, "1", "ready", main=True))
    monkeypatch.setattr(NodeServiceFile, "service_path", service)
    monkeypatch.setattr(DreamferenceCLIController, "_ensure_node_sidecars", lambda *args: None)
    monkeypatch.setattr(DreamferenceCLIController, "_end_node_sidecars", lambda **kwargs: None)
    monkeypatch.setattr(
        DiffusionServerManager, "remove_leftover", classmethod(lambda cls, *args: None)
    )

    def refuse(manager, **kwargs):
        raise RuntimeError("Engine image preflight refused")

    if operation == "start":
        monkeypatch.setattr(VLLMServerManager, "start_server", refuse)
        monkeypatch.setattr(controller, "create_model_loading_monitor", lambda *a, **k: Monitor(99))
        with pytest.raises(RuntimeError, match="Engine image preflight refused"):
            DreamferenceCLIController.run_cli([*NVFP4, "--engine", "sglang"])
    else:
        monkeypatch.setattr(VLLMServerManager, f"{operation}_server", lambda *a, **k: None)
        DreamferenceCLIController.run_cli(["server", operation, "--port", "8100"])

    advertised = NodeServiceFile.read()
    assert advertised is not None
    assert (advertised["state"], advertised["port"], advertised.get("main")) == (
        "ready",
        "8000",
        "1",
    )


def test_a_google_service_that_fails_on_a_node_never_blocks_the_model(start, monkeypatch, capsys):
    started = []
    monkeypatch.setattr(GoogleService, "ensure_on_node", classmethod(lambda cls, *a, **k: False))
    monkeypatch.setattr(
        GoogleService, "problem", "The Google service did not start.", raising=False
    )
    monkeypatch.setattr(
        VLLMServerManager, "start_server", lambda self, **k: started.append(k["model"])
    )
    DreamferenceCLIController.run_cli(NVFP4)
    assert started == ["qwen3.8-27b-nvfp4-dflash2"]
    assert "The Google service did not start." in capsys.readouterr().out


def test_server_remove_removes_the_container_and_the_diffusion_leftover(monkeypatch):
    calls = []
    monkeypatch.setattr(
        VLLMServerManager, "remove_server", lambda self, port=8000: calls.append(("remove", port))
    )
    monkeypatch.setattr(
        NodeAdvertiser,
        "on_server_stopped",
        classmethod(lambda cls, port=None: calls.append(("node",))),
    )
    monkeypatch.setattr(
        DiffusionServerManager,
        "remove_leftover",
        classmethod(lambda cls, port=8001: calls.append(("leftover", port))),
    )
    monkeypatch.setattr(
        controller.ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: False)
    )
    DreamferenceCLIController.run_cli(
        ["server", "remove", "--port", "8100", "--diffusion-port", "8101"]
    )
    assert calls == [("remove", 8100), ("node",), ("leftover", 8101)]


@pytest.mark.parametrize("argv", [["server", "logs"], ["logs"]])
def test_ctrl_c_while_tailing_logs_ends_quietly(monkeypatch, capsys, argv):
    def tail(self, port=8000):
        raise KeyboardInterrupt

    monkeypatch.setattr(VLLMServerManager, "show_request_logs", tail)
    DreamferenceCLIController.run_cli(argv)
    assert "Stopped tailing logs." in capsys.readouterr().out


# -- bug #2925: the diffusion sidecar's image is not here ---------------------------------


@pytest.fixture
def no_image(start, airgap_off, monkeypatch):
    """Diffusion switched on, and a Docker that has the sidecar's image only once it pulled it."""
    seen = {"order": [], "pull": None, "here": False}
    real_run, real_which = subprocess.run, shutil.which

    def run(argv, *args, **kwargs):
        if argv[0] != "docker":
            return real_run(argv, *args, **kwargs)
        returncode = 0
        # A sidecar that runs and has its port.
        says = {"inspect": "running 0\n", "logs": "[diffusion] serving m on :8001\n"}
        if argv[1] in says:
            return subprocess.CompletedProcess(argv, 0, stdout=says[argv[1]], stderr="")
        if argv[1:3] == ["image", "inspect"]:
            returncode = int(not seen["here"])
        else:
            seen["order"].append(argv[1])
        if argv[1] == "pull":
            seen["pull_kwargs"] = kwargs
            if seen["pull"] is not None:
                raise seen["pull"]
            seen["here"] = True
        return subprocess.CompletedProcess(argv, returncode, stdout="", stderr="")

    monkeypatch.setattr(subprocess, "run", run)
    monkeypatch.setattr(
        shutil,
        "which",
        lambda name, *a, **k: "/usr/bin/docker" if name == "docker" else real_which(name, *a, **k),
    )
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(DiffusionServerManager, "check_health", lambda self, timeout=2.0: True)
    monkeypatch.setattr(DiffusionServerManager, "get_load_state", lambda self, timeout=2.0: "ok")
    monkeypatch.setattr(
        VLLMServerManager, "start_server", lambda self, **_: seen["order"].append("main model")
    )
    return seen


WITH_DIFFUSION = ["server", "start", "--model", "qwen3.8-27b-nvfp4-dflash2"]


def test_the_main_model_does_not_wait_for_the_sidecars_image(start, no_image, capsys):
    DreamferenceCLIController.run_cli(WITH_DIFFUSION)
    # No `run` after the pull: beside a loaded model the sidecar would take memory that the
    # pre-flight has already counted as free.
    assert no_image["order"] == ["rm", "main model", "pull"]
    assert start["node"] == ["on_server_starting", "on_server_ready"]
    # Docker's own progress reaches the terminal.
    assert not {"stdout", "stderr", "capture_output"} & no_image["pull_kwargs"].keys()
    before, after = capsys.readouterr().out.split("Server Ready!")
    assert "lmsysorg/sglang@sha256:" in before and "--no-diffusion" in before
    assert "15 GB to download, 49 GB on disk" in before
    assert "15 GB to download, 49 GB on disk" in after
    # A second start alone is refused while the loaded model holds the memory.
    assert "`ragon-admin server stop && ragon-admin server start`" in after
    assert "Diffusion model ready" not in before + after


@pytest.mark.parametrize(
    "ends", [KeyboardInterrupt(), subprocess.CalledProcessError(1, "docker pull")]
)
def test_a_download_that_ends_early_leaves_the_main_model_serving(start, no_image, capsys, ends):
    no_image["pull"] = ends
    DreamferenceCLIController.run_cli(WITH_DIFFUSION)
    assert no_image["order"] == ["rm", "main model", "pull"]
    assert start["node"] == ["on_server_starting", "on_server_ready"]
    out = capsys.readouterr().out
    assert "the main model keeps serving" in out and "Shutting down" not in out


def test_ctrl_c_in_the_checks_of_a_ready_server_starts_no_download(start, no_image, monkeypatch):
    def interrupted(self):
        raise KeyboardInterrupt

    monkeypatch.setattr(VLLMServerManager, "warm_up", interrupted)
    DreamferenceCLIController.run_cli(WITH_DIFFUSION)
    assert no_image["order"] == ["rm", "main model"]


def test_a_main_model_that_does_not_start_brings_no_download(start, no_image):
    start["monitor"] = Monitor(polls=99)
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli([*WITH_DIFFUSION, "--engine", "ragon"])
    assert "main model" in no_image["order"] and "pull" not in no_image["order"]


def test_an_image_the_main_model_runs_in_too_is_fetched_first(start, no_image, capsys):
    # The main model needs it anyway, so the sidecar starts with this start, before the model.
    DreamferenceCLIController.run_cli([*WITH_DIFFUSION, "--engine", "sglang"])
    assert no_image["order"] == ["rm", "pull", "run", "main model"]
    assert "Diffusion model ready" in capsys.readouterr().out
