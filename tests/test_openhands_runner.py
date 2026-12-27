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


class _Daemon:
    """A Docker daemon's containers by name, behind the subprocess calls the runner makes."""

    DEVNULL = mod.subprocess.DEVNULL
    TimeoutExpired = mod.subprocess.TimeoutExpired

    def __init__(self):
        self.containers = {}
        self.launches = 0
        self.while_open = lambda: None
        self.before_removal = lambda: None

    def add(self, status):
        self.launches += 1
        box = {"id": f"id{self.launches}", "status": status, "files": set()}
        self.containers[NAME] = box
        return box

    def _find(self, word):
        found = [n for n, box in self.containers.items() if word in (n, box["id"])]
        return found[0] if found else None

    def run(self, argv, **_kwargs):
        verb = [word for word in argv[1:] if word != "container"][0]
        if verb == "rm":
            self.before_removal()
        name = self._find(argv[-1])
        if name is None:
            return SimpleNamespace(returncode=1, stdout="", stderr="No such container")
        box = self.containers[name]
        if verb == "inspect":
            said = f"{box['id']} {box['status']}\n"
            return SimpleNamespace(returncode=0, stdout=said, stderr="")
        assert verb == "rm", argv
        # Docker removes these without -f; any other state is an error that changes nothing.
        if "-f" not in argv and box["status"] not in ("created", "exited", "dead"):
            return SimpleNamespace(returncode=1, stdout="", stderr="container is running")
        del self.containers[name]
        return SimpleNamespace(returncode=0, stdout="", stderr="")

    def call(self, argv, **_kwargs):
        assert argv[:3] == ["docker", "run", "--rm"]
        name = argv[argv.index("--name") + 1]
        if name in self.containers:
            return 125  # "Conflict. The container name is already in use"
        box = self.add("running")
        self.while_open()
        if self.containers.get(name) is not box:
            return 137  # killed under its user
        del self.containers[name]
        return 0


NAME = "dreamference-openhands"


@pytest.fixture
def daemon(env, monkeypatch):
    """The runner's Docker calls answered by one stateful daemon; its waits pass at once."""
    fake = _Daemon()
    monkeypatch.setattr(mod, "subprocess", fake)
    clock = SimpleNamespace(now=0.0)
    clock.monotonic = lambda: clock.now
    clock.sleep = lambda seconds: setattr(clock, "now", clock.now + seconds)
    monkeypatch.setattr(mod, "time", clock, raising=False)
    fake.clock = clock
    monkeypatch.setattr(
        "dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", lambda _host: "u"
    )
    return fake


@pytest.mark.xfail(strict=True, reason="bug #4824: the second launch removes the live container")
def test_second_launch_preserves_active_container(daemon, monkeypatch, tmp_path, capsys):
    seen = {}

    def second_workspace():
        daemon.while_open = lambda: None
        first = daemon.containers[NAME]
        first["files"].add("marker")
        other = tmp_path / "b"
        other.mkdir()
        monkeypatch.chdir(other)
        seen["second"] = OpenHandsRunner(CONFIG).run_session()
        seen["kept"] = daemon.containers.get(NAME) is first and "marker" in first["files"]

    daemon.while_open = second_workspace
    first_exit = OpenHandsRunner(CONFIG).run_session()
    assert seen == {"second": 1, "kept": True}
    assert first_exit == 0
    assert daemon.launches == 1
    assert "already running" in capsys.readouterr().out


@pytest.mark.xfail(strict=True, reason="bug #4824: a launch removes a container in any state")
@pytest.mark.parametrize("status", ["running", "paused", "restarting"])
def test_an_active_container_in_any_state_is_kept(daemon, status):
    box = daemon.add(status)
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert daemon.containers == {NAME: box}


@pytest.mark.parametrize("status", ["exited", "dead", "created"])
def test_a_stale_container_is_replaced(daemon, status):
    daemon.add(status)
    assert OpenHandsRunner(CONFIG).run_session() == 0
    assert daemon.launches == 2
    assert daemon.containers == {}


@pytest.mark.xfail(strict=True, reason="bug #4824: a launch removes one that is still starting")
def test_a_container_another_launch_is_starting_is_kept(daemon):
    box = daemon.add("created")
    wait = daemon.clock.sleep

    def starts_meanwhile(seconds):
        wait(seconds)
        box["status"] = "running"

    daemon.clock.sleep = starts_meanwhile
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert daemon.containers == {NAME: box}


@pytest.mark.xfail(strict=True, reason="bug #4824: the removal goes by name and is forced")
def test_a_session_that_takes_the_name_before_the_removal_is_kept(daemon):
    daemon.add("exited")
    newer = []

    def other_launch_wins():
        if not newer:
            newer.append(daemon.add("running"))

    daemon.before_removal = other_launch_wins
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert daemon.containers == {NAME: newer[0]}


@pytest.mark.xfail(strict=True, reason="bug #4824: the loser of two launches is told nothing")
def test_the_loser_of_two_simultaneous_launches_removes_nothing(daemon, monkeypatch, capsys):
    winner = []
    launch = daemon.call

    def other_launch_wins(argv, **kwargs):
        winner.append(daemon.add("running"))
        return launch(argv, **kwargs)

    monkeypatch.setattr(daemon, "call", other_launch_wins)
    assert OpenHandsRunner(CONFIG).run_session() == 1
    assert daemon.containers == {NAME: winner[0]}
    assert "already running" in capsys.readouterr().out
