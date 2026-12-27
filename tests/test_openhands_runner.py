"""Unit tests for dreamference.runner.openhands_runner (all I/O mocked)."""

from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest

from dreamference.runner import openhands_runner as mod
from dreamference.runner.openhands_runner import OpenHandsRunner

CONFIG = SimpleNamespace(vllm_host="http://node-a.example.invalid:8000", model="m")


@pytest.fixture
def env(monkeypatch, tmp_path):
    """Patches every collaborator; returns the mocks."""
    monkeypatch.chdir(tmp_path)
    mocks = SimpleNamespace(
        manager=MagicMock(),
        waiter=MagicMock(),
        installer=MagicMock(),
        sub=MagicMock(),
    )
    mocks.manager.return_value.check_health.return_value = True
    mocks.installer.is_docker_available.return_value = True
    mocks.waiter.served_model.return_value = "served-model"
    mocks.sub.call.return_value = 0
    monkeypatch.setattr(mod, "VLLMServerManager", mocks.manager)
    monkeypatch.setattr(mod, "VLLMReadinessWaiter", mocks.waiter)
    monkeypatch.setattr(mod, "OpenHandsInstaller", mocks.installer)
    monkeypatch.setattr(mod, "subprocess", mocks.sub)
    mocks.cwd = tmp_path
    return mocks


def test_init_uses_given_config_and_host(env):
    runner = OpenHandsRunner(CONFIG)
    assert runner.config is CONFIG
    env.manager.assert_called_once_with(host=CONFIG.vllm_host)


def test_init_defaults_config():
    with (
        patch.object(mod, "DreamferenceConfig") as cfg,
        patch.object(mod, "VLLMServerManager"),
    ):
        assert OpenHandsRunner().config is cfg.return_value


def test_refuse_prints_and_returns_one(capsys):
    assert OpenHandsRunner._refuse("bad", "fix") == 1
    out = capsys.readouterr().out
    assert "bad" in out and "fix" in out


def test_colon_in_cwd_is_refused(env, monkeypatch, capsys):
    monkeypatch.setattr(mod.Path, "cwd", classmethod(lambda cls: Path("/a:b")))
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert "':'" in capsys.readouterr().out
    env.sub.call.assert_not_called()


def test_vllm_never_ready_returns_one(env):
    env.manager.return_value.check_health.return_value = False
    env.waiter.return_value.wait_for_vllm.return_value = False
    assert OpenHandsRunner(CONFIG).run_session() == 1
    env.installer.is_docker_available.assert_not_called()


def test_vllm_becomes_ready_continues(env):
    env.manager.return_value.check_health.return_value = False
    env.waiter.return_value.wait_for_vllm.return_value = True
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value="u"):
        assert OpenHandsRunner(CONFIG).run_session() == 0


def test_docker_unavailable_is_refused(env, capsys):
    env.installer.is_docker_available.return_value = False
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert "Docker daemon" in capsys.readouterr().out
    env.installer.pull_image_if_missing.assert_not_called()


def test_launch_builds_command(env):
    url = "http://bridge.example.invalid:8000"
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value=url):
        assert OpenHandsRunner(CONFIG).run_session() == 0
    env.installer.pull_image_if_missing.assert_called_once()
    env.sub.run.assert_called_once()
    cmd = env.sub.call.call_args.args[0]
    assert cmd[:3] == ["docker", "run", "--rm"]
    assert "LLM_MODEL=openai/served-model" in cmd
    assert f"LLM_BASE_URL={url}" in cmd
    assert f"{env.cwd}:/opt/workspace_base" in cmd
    assert f"127.0.0.1:{mod.OPENHANDS_HOST_PORT}:3000" in cmd
    # After the image, the command that switches its statistics off (test_container_telemetry_opt_out).
    assert cmd[cmd.index(mod.OPENHANDS_IMAGE) + 1 :][:3] == ["sh", "-c", mod.START_SCRIPT]


def test_oserror_on_launch_returns_one(env, capsys):
    env.sub.call.side_effect = OSError("no docker")
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value="u"):
        assert OpenHandsRunner(CONFIG).run_session() == 1
    assert "no docker" in capsys.readouterr().out


def test_exit_code_is_propagated(env):
    env.sub.call.return_value = 7
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value="u"):
        assert OpenHandsRunner(CONFIG).run_session() == 7


@pytest.fixture
def docker_sessions(env, monkeypatch):
    """Model Docker's exclusive name and its container-local storage."""
    containers = {}
    name = "dreamference-openhands"

    def run(cmd, **kwargs):
        if cmd[1] == "ps":
            filters = {cmd[i + 1] for i, arg in enumerate(cmd) if arg == "--filter"}
            assert filters == {f"name=^/{name}$", "status=exited", "status=dead"}
            assert "--no-trunc" in cmd
            return SimpleNamespace(
                returncode=0,
                stdout="".join(
                    f"{cid}\n"
                    for cid, item in containers.items()
                    if item.state in {"exited", "dead"}
                ),
            )
        assert cmd[1] == "rm"
        for cid, item in list(containers.items()):
            if cmd[-1] in (name, cid) and (
                item.state != "running" or "-f" in cmd or "--force" in cmd
            ):
                del containers[cid]
                return SimpleNamespace(returncode=0)
        return SimpleNamespace(returncode=1)

    def launch(cmd):
        assert cmd[:2] == ["docker", "run"] and cmd[cmd.index("--name") + 1] == name
        if containers:
            return 125
        containers["new-id"] = SimpleNamespace(state="running", marker=None)
        return 0

    env.sub.run.side_effect = run
    env.sub.call.side_effect = launch
    monkeypatch.setattr(
        "dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", lambda host: "u"
    )
    return containers


@pytest.mark.parametrize("state", ["running", "created"])
def test_second_launch_preserves_active_container(env, docker_sessions, state):
    # A simultaneous docker run can have reserved its name before it starts.
    first = SimpleNamespace(state=state, marker=b"first workspace data")
    docker_sessions["first-id"] = first
    rc = OpenHandsRunner(CONFIG).run_session()
    assert docker_sessions.get("first-id") is first
    assert first.marker == b"first workspace data"
    assert rc != 0


def test_launch_replaces_exited_container(env, docker_sessions):
    docker_sessions["stale-id"] = SimpleNamespace(state="exited", marker=None)
    assert OpenHandsRunner(CONFIG).run_session() == 0
    assert list(docker_sessions) == ["new-id"]


def test_stale_cleanup_racing_with_another_launch(env, docker_sessions):
    docker_sessions["stale-id"] = SimpleNamespace(state="exited", marker=None)
    other = SimpleNamespace(state="created", marker=b"competing workspace data")
    docker_run = env.sub.run.side_effect

    def replace_before_remove(cmd, **kwargs):
        if cmd[1] == "rm":
            del docker_sessions["stale-id"]
            docker_sessions["competing-id"] = other
        return docker_run(cmd, **kwargs)

    env.sub.run.side_effect = replace_before_remove
    assert OpenHandsRunner(CONFIG).run_session() != 0
    assert docker_sessions == {"competing-id": other}
