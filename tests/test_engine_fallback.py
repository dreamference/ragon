"""`server start` hands over to SGLang once when the default engine (ragon-serve) cannot start.

Only the default engine does: a flag, `DREAMFERENCE_SERVER_ENGINE` or `server_engine` in the config
is a choice, and a failure of a chosen engine is the error. The SGLang launch carries the identity
of the attempt it may replace. Nothing here runs Docker or a model server.
"""

import subprocess

import pytest

from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware.model_matrix_registry import ENGINE_RAGON, ENGINE_SGLANG
from dreamference.vllm_server import DiffusionServerManager, VLLMServerManager
from dreamference.vllm_server.launch_origin import LaunchOrigin
from dreamference.vllm_server.port_transition import PortTransition


class _Monitor:
    """A model-loading monitor that never became ready; `fatal` says why, when it did not."""

    server_ready = False

    def __init__(self, fatal=None):
        self.fatal = fatal

    def start(self):
        pass

    def stop(self):
        pass


class _Harness:
    """Stubs the manager's launch, stop and remove, and records the order of what happened."""

    def __init__(self, monkeypatch, first_failure):
        self.events = []
        self.engines = []
        self.first_failure = first_failure
        self.origins = []
        monkeypatch.setattr(DreamferenceCLIController, "_ensure_node_sidecars", lambda *args: None)
        monkeypatch.setattr(
            controller,
            "create_model_loading_monitor",
            lambda *a, **k: _Monitor("model load failed" if first_failure == "fatal" else None),
        )

        def launch(manager, **kwargs):
            self.origins.append(manager.fallback_origin)
            self._start(**kwargs)

        monkeypatch.setattr(VLLMServerManager, "start_server", launch)
        monkeypatch.setattr(
            DiffusionServerManager, "remove_leftover", classmethod(lambda cls, port=8001: None)
        )
        monkeypatch.setattr(
            VLLMServerManager, "stop_server", lambda s, port=8000: self.events.append("stop")
        )
        monkeypatch.setattr(
            VLLMServerManager, "remove_server", lambda s, port=8000: self.events.append("remove")
        )

    def _start(self, **kwargs):
        self.engines.append(kwargs.get("engine"))
        self.events.append(f"start:{kwargs.get('engine')}")
        if len(self.engines) == 1:
            if self.first_failure == "pull":
                raise RuntimeError("Docker image 'x' is missing locally and could not be obtained.")
            return  # "fatal" and "stopped": the monitor says the load did not succeed
        raise SystemExit(0)  # the second launch is the one under test; it ends the test here


def _start(argv):
    with pytest.raises(SystemExit) as raised:
        DreamferenceCLIController.run_cli(["server", "start", *argv])
    return raised.value.code


@pytest.mark.parametrize("failure", ["pull", "fatal", "stopped"])
def test_a_default_engine_that_cannot_start_is_replaced_by_sglang_with_one_warning(
    monkeypatch, capsys, failure
):
    harness = _Harness(monkeypatch, failure)
    assert _start([]) == 0
    assert harness.engines[1] == ENGINE_SGLANG
    assert harness.engines[0] in (None, ENGINE_RAGON)
    first, fallback = harness.origins
    assert first is None and fallback is not None
    assert ("stop" in harness.events) == (failure == "fatal")
    assert "remove" not in harness.events
    out = capsys.readouterr().out
    warnings = [line for line in out.splitlines() if "serving with SGLang instead" in line]
    assert len(warnings) == 1 and warnings[0].startswith("⚠️")
    assert "--engine ragon" in warnings[0] and "--engine sglang" in warnings[0]
    assert "server_engine" in warnings[0]


@pytest.mark.parametrize("exit_code", ["143", "137"])
def test_fatal_default_engine_is_stopped_before_fallback_preflight(monkeypatch, exit_code):
    """137 too: `docker stop` sends SIGKILL to an engine that does not leave on SIGTERM."""
    _Harness(monkeypatch, "fatal")
    running = True

    def stop(manager, port=8000, *, container_id=None):
        nonlocal running
        assert container_id == "current"
        running = False
        return True

    def start(manager, *, engine, **kwargs):
        if engine == ENGINE_SGLANG:
            assert not running, "the failed engine still holds memory during preflight"
            raise RuntimeError("fallback preflight refused")
        manager.launched_container_id = "current"

    real_run = subprocess.run

    def docker(command, *args, **kwargs):
        if command[:2] != ["docker", "inspect"]:
            return real_run(command, *args, **kwargs)
        state = "current false 0 true" if running else f"current false {exit_code} false"
        return subprocess.CompletedProcess(command, 0, stdout=state)

    monkeypatch.setattr(VLLMServerManager, "stop_server", stop)
    monkeypatch.setattr(VLLMServerManager, "start_server", start)
    monkeypatch.setattr(subprocess, "run", docker)
    with pytest.raises(RuntimeError, match="fallback preflight refused"):
        DreamferenceCLIController.run_cli(["server", "start"])
    assert not running


def test_an_out_of_memory_kill_cancels_the_fallback_also_after_our_stop(monkeypatch):
    manager = VLLMServerManager()
    origin = LaunchOrigin("current", "a", stopped_for_fallback=True)
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda command, **_: subprocess.CompletedProcess(command, 0, stdout="a true 137 false"),
    )
    with pytest.raises(SystemExit, match="killed or ran out of memory"):
        manager._require_fallback_origin(8000, "current", origin)


def test_overtaken_fallback_does_not_publish_loading(monkeypatch):
    from dreamference.node import NodeAdvertiser
    from dreamference.node.node_service_file import NodeServiceFile

    NodeServiceFile.service_path.write_text(NodeServiceFile.render(8000, "a" * 32, "1"))
    harness = _Harness(monkeypatch, "pull")
    prepare = DreamferenceCLIController._prepare_model_load
    states = []
    starting = NodeAdvertiser.on_server_starting

    def record(model, port):
        states.append("loading")
        starting(model, port)

    def overtaken(manager, *args):
        if manager.fallback_origin is not None:
            DreamferenceCLIController.run_cli(["server", "stop"])
            states.append("stopped")
        return prepare(manager, *args)

    monkeypatch.setattr(NodeAdvertiser, "on_server_starting", record)
    monkeypatch.setattr(DreamferenceCLIController, "_prepare_model_load", staticmethod(overtaken))
    with pytest.raises(SystemExit) as raised:
        DreamferenceCLIController.run_cli(["server", "start"])
    assert states == ["loading", "stopped"]
    assert NodeServiceFile.read()["state"] == "stopped"
    assert len(harness.engines) == 1
    assert "stopped or replaced" in str(raised.value)


@pytest.mark.parametrize("docker_state", ["current false 137 false", "current true 1 false"])
def test_memory_guard_exit_cancels_fallback_before_staging(monkeypatch, capsys, docker_state):
    _Harness(monkeypatch, "stopped")
    launches = []

    def start(manager, *, engine, **kwargs):
        launches.append(engine)
        manager.launched_container_id = "current"
        if engine == ENGINE_SGLANG:
            pytest.fail("memory-guard exit reached SGLang preflight")

    real_run = subprocess.run

    def docker(command, *args, **kwargs):
        if command[:2] != ["docker", "inspect"]:
            return real_run(command, *args, **kwargs)
        return subprocess.CompletedProcess(command, 0, stdout=docker_state)

    monkeypatch.setattr(VLLMServerManager, "start_server", start)
    monkeypatch.setattr(subprocess, "run", docker)
    with pytest.raises(SystemExit, match="killed or ran out of memory"):
        DreamferenceCLIController.run_cli(["server", "start"])
    assert len(launches) == 1
    assert "serving with SGLang instead" not in capsys.readouterr().out


def test_docker_stop_refusal_keeps_current_launch_generation(monkeypatch):
    with PortTransition.locked(8000) as transition:
        generation = transition.advance()
    monkeypatch.setattr(VLLMServerManager, "stop_server", lambda self, port: False)
    with pytest.raises(SystemExit) as raised:
        DreamferenceCLIController.run_cli(["server", "stop"])
    assert raised.value.code == 1
    with PortTransition.locked(8000) as transition:
        assert transition.generation() == generation


def test_failed_image_preflights_preserve_the_old_server(monkeypatch):
    harness = _Harness(monkeypatch, "pull")
    serving = {"engine": True, "gate": True}

    def unavailable(manager, **kwargs):
        harness.engines.append(kwargs["engine"])
        raise RuntimeError("Docker image is missing locally and could not be obtained.")

    def stop(manager, port=8000):
        serving["engine"] = False

    def remove(manager, port=8000):
        serving["gate"] = False

    monkeypatch.setattr(VLLMServerManager, "start_server", unavailable)
    monkeypatch.setattr(VLLMServerManager, "stop_server", stop)
    monkeypatch.setattr(VLLMServerManager, "remove_server", remove)

    with pytest.raises(RuntimeError, match="image is missing locally"):
        DreamferenceCLIController.run_cli(["server", "start"])

    assert len(harness.engines) == 2 and harness.engines[1] == ENGINE_SGLANG
    assert serving == {"engine": True, "gate": True}


def test_an_engine_chosen_with_the_flag_gets_the_error_and_no_fallback(monkeypatch, capsys):
    harness = _Harness(monkeypatch, "pull")
    with pytest.raises(RuntimeError, match="could not be obtained"):
        DreamferenceCLIController.run_cli(["server", "start", "--engine", "ragon"])
    assert harness.engines == [ENGINE_RAGON] and "remove" not in harness.events
    assert "serving with SGLang instead" not in capsys.readouterr().out


def test_an_engine_chosen_in_the_config_or_environment_gets_no_fallback(monkeypatch, capsys):
    monkeypatch.setenv("DREAMFERENCE_SERVER_ENGINE", "ragon")
    harness = _Harness(monkeypatch, "pull")
    with pytest.raises(RuntimeError):
        DreamferenceCLIController.run_cli(["server", "start"])
    assert harness.engines == [ENGINE_RAGON]
    assert "serving with SGLang instead" not in capsys.readouterr().out


def test_an_explicit_engine_whose_load_fails_exits_without_a_fallback(monkeypatch, capsys):
    harness = _Harness(monkeypatch, "fatal")
    assert _start(["--engine", "ragon"]) == 1
    assert harness.engines == [ENGINE_RAGON]
    assert "serving with SGLang instead" not in capsys.readouterr().out


def test_sglang_chosen_explicitly_is_never_retried(monkeypatch):
    harness = _Harness(monkeypatch, "pull")
    with pytest.raises(RuntimeError):
        DreamferenceCLIController.run_cli(["server", "start", "--engine", "sglang"])
    assert harness.engines == [ENGINE_SGLANG]


def test_the_fallback_is_tried_once(monkeypatch):
    monkeypatch.setattr(
        controller, "create_model_loading_monitor", lambda *a, **k: _Monitor("model load failed")
    )
    monkeypatch.setattr(
        DiffusionServerManager, "remove_leftover", classmethod(lambda cls, port=8001: None)
    )
    engines = []

    def always_fails(manager, **kwargs):
        engines.append(kwargs.get("engine"))

    monkeypatch.setattr(VLLMServerManager, "start_server", always_fails)
    monkeypatch.setattr(VLLMServerManager, "stop_server", lambda s, port=8000: None)
    monkeypatch.setattr(VLLMServerManager, "remove_server", lambda s, port=8000: None)
    assert _start([]) == 1
    assert len(engines) == 2 and engines[1] == ENGINE_SGLANG


def test_the_unattended_callers_name_the_engine_so_the_fallback_never_applies():
    from pathlib import Path

    script = Path(__file__).resolve().parents[1] / "scripts" / "night_local_arm.sh"
    if script.is_file():  # a release install has no scripts/
        text = script.read_text(encoding="utf-8")
        assert "server start --engine" in text
        assert "server start\n" not in text and 'server start"' not in text
    # The rule itself: an explicit choice is never replaced.
    assert (
        DreamferenceCLIController._may_fall_back("qwen3.8-27b-nvfp4-dflash2", None, True) is False
    )
    assert (
        DreamferenceCLIController._may_fall_back("qwen3.8-27b-nvfp4-dflash2", ENGINE_SGLANG, False)
        is False
    )


@pytest.mark.parametrize(
    ("generation", "docker_state", "fatal_log", "refusal"),
    [
        ("other", None, False, "stopped or replaced"),
        ("current", "b false 1 false", False, "removed or replaced"),
        ("current", "a true 1 false", False, "killed or ran out of memory"),
        ("current", "a false 137 false", False, "killed or ran out of memory"),
        ("current", "a false 0 true", False, "still running"),
        ("current", "a false 0 true", True, None),
        ("current", "a false 1 false", False, None),
    ],
)
def test_fallback_rechecks_the_failed_launch_before_replacing_it(
    monkeypatch, generation, docker_state, fatal_log, refusal
):
    manager = VLLMServerManager()
    manager.fallback_origin = LaunchOrigin("current", "a", fatal_log)

    def inspect(command, **_):
        assert docker_state is not None, "a stopped launch must not reach Docker"
        assert command[:2] == ["docker", "inspect"]
        return subprocess.CompletedProcess(command, 0, stdout=docker_state)

    monkeypatch.setattr(subprocess, "run", inspect)
    if refusal is None:
        manager._require_fallback_origin(8000, generation)
    else:
        with pytest.raises(SystemExit, match=refusal):
            manager._require_fallback_origin(8000, generation)
