"""Unit tests for dreamference.runner.openhands_runner (all I/O mocked)."""

import subprocess
import threading
from collections.abc import Callable
from dataclasses import dataclass, field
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


@dataclass
class _Container:
    container_id: str
    name: str
    status: str
    workspace: str = ""
    port: str = ""
    auto_remove: bool = False
    writable_layer: dict[str, str] = field(default_factory=dict)


def _flag_value(cmd: list[str], flag: str) -> str:
    if flag not in cmd:
        return ""
    idx = cmd.index(flag)
    return cmd[idx + 1] if idx + 1 < len(cmd) else ""


def _workspace_mount(cmd: list[str]) -> str:
    suffix = ":/opt/workspace_base"
    for idx, word in enumerate(cmd[:-1]):
        if word == "-v" and cmd[idx + 1].endswith(suffix):
            return cmd[idx + 1].removesuffix(suffix)
    return ""


class _FakeDocker:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.containers: dict[str, _Container] = {}
        self.commands: list[list[str]] = []
        self.created: list[_Container] = []
        self._next_id = 0
        self.on_start: Callable[[_Container], None] | None = None
        self.after_rm: Callable[[list[str], subprocess.CompletedProcess[str]], None] | None = None

    def seed(self, name: str, status: str, cid: str = "cid-seed") -> _Container:
        container = _Container(container_id=cid, name=name, status=status)
        with self.lock:
            self.containers[name] = container
        return container

    def _remove_one(
        self, cmd: list[str], name: str, force: bool
    ) -> subprocess.CompletedProcess[str]:
        with self.lock:
            target = self.containers.get(name)
            if target is None:
                err = f"Error response from daemon: No such container: {name}\n"
                return subprocess.CompletedProcess(cmd, 1, "", err)
            if force:
                self.containers.pop(name, None)
                target.writable_layer.clear()
                target.status = "removed"
                return subprocess.CompletedProcess(cmd, 0, f"{name}\n", "")
            if target.status == "removing":
                err = (
                    f"Error response from daemon: removal of container {name} "
                    "is already in progress\n"
                )
                return subprocess.CompletedProcess(cmd, 1, "", err)
            if target.status in {"running", "paused", "restarting"}:
                err = (
                    f'Error response from daemon: cannot remove container "/{name}": '
                    f"container is {target.status}: stop the container before removing\n"
                )
                return subprocess.CompletedProcess(cmd, 1, "", err)
            self.containers.pop(name, None)
            target.writable_layer.clear()
            target.status = "removed"
            return subprocess.CompletedProcess(cmd, 0, f"{name}\n", "")

    def _handle_rm(self, cmd: list[str]) -> subprocess.CompletedProcess[str]:
        force = "-f" in cmd[2:] or "--force" in cmd[2:]
        names = [arg for arg in cmd[2:] if not arg.startswith("-")]
        result = self._remove_one(cmd, names[0], force)
        if self.after_rm is not None:
            self.after_rm(cmd, result)
        return result

    def _finish_container(self, container: _Container) -> None:
        with self.lock:
            if self.containers.get(container.name) is not container:
                return
            if container.auto_remove:
                self.containers.pop(container.name, None)
                container.status = "removed"
            else:
                container.status = "exited"

    def _handle_run(self, cmd: list[str]) -> subprocess.CompletedProcess[str]:
        name = _flag_value(cmd, "--name")
        port = _flag_value(cmd, "-p")
        with self.lock:
            if name in self.containers:
                existing = self.containers[name]
                err = (
                    f'docker: Error response from daemon: Conflict. The container name "/{name}" '
                    f'is already in use by container "{existing.container_id}".\n'
                )
                return subprocess.CompletedProcess(cmd, 125, "", err)
            if port and any(
                c.status == "running" and c.port == port for c in self.containers.values()
            ):
                err = f"docker: Bind for {port} failed: port is already allocated.\n"
                return subprocess.CompletedProcess(cmd, 125, "", err)
            self._next_id += 1
            container = _Container(
                container_id=f"cid-{self._next_id}",
                name=name,
                status="running",
                workspace=_workspace_mount(cmd),
                port=port,
                auto_remove="--rm" in cmd,
            )
            self.containers[name] = container
            self.created.append(container)
        if self.on_start is not None:
            self.on_start(container)
        self._finish_container(container)
        return subprocess.CompletedProcess(cmd, 0, "", "")

    def run(self, cmd: list[str], **_kwargs) -> subprocess.CompletedProcess[str]:
        with self.lock:
            self.commands.append(list(cmd))
        if cmd[:2] == ["docker", "rm"]:
            return self._handle_rm(cmd)
        if cmd[:2] == ["docker", "run"]:
            return self._handle_run(cmd)
        raise AssertionError(f"Unexpected subprocess command: {cmd}")

    def call(self, cmd: list[str], **kwargs) -> int:
        return self.run(cmd, **kwargs).returncode


@pytest.fixture
def docker_env(env, monkeypatch):
    docker = _FakeDocker()
    monkeypatch.setattr(
        "dreamference.chat.docker_bridge.DockerBridge.container_vllm_url",
        lambda _host: "http://bridge.example.invalid:8000",
    )
    monkeypatch.setattr(
        mod,
        "subprocess",
        SimpleNamespace(DEVNULL=subprocess.DEVNULL, run=docker.run, call=docker.call),
    )
    return docker


def test_second_launch_preserves_active_container(docker_env, tmp_path, monkeypatch, capsys):
    ws_a = tmp_path / "workspace_a"
    ws_b = tmp_path / "workspace_b"
    ws_a.mkdir()
    ws_b.mkdir()
    first_ready = threading.Event()
    release_first = threading.Event()
    holders: dict[str, _Container] = {}
    first_rc: list[int] = []

    def on_start(container: _Container) -> None:
        if "first" not in holders:
            holders["first"] = container
            container.writable_layer["/root/container_only_marker"] = "keep-me"
            first_ready.set()
            release_first.wait(timeout=5.0)

    docker_env.on_start = on_start
    monkeypatch.chdir(ws_a)
    first_thread = threading.Thread(
        target=lambda: first_rc.append(OpenHandsRunner(CONFIG).run_session())
    )
    first_thread.start()
    try:
        assert first_ready.wait(timeout=5.0)
        first = holders["first"]
        first_id = first.container_id

        monkeypatch.chdir(ws_b)
        second_rc = OpenHandsRunner(CONFIG).run_session()

        active = docker_env.containers.get("dreamference-openhands")
        assert active is not None
        assert active.container_id == first_id
        assert active.status == "running"
        assert active.workspace == str(ws_a)
        assert first.writable_layer.get("/root/container_only_marker") == "keep-me"
        assert second_rc == 1
        assert "already running" in capsys.readouterr().out.lower()
    finally:
        release_first.set()
        first_thread.join(timeout=5.0)

    assert first_rc == [0]


@pytest.mark.parametrize("stale_status", ["exited", "dead", "created"])
def test_stale_stopped_container_is_removed_without_force(
    docker_env, tmp_path, monkeypatch, stale_status
):
    stale = docker_env.seed("dreamference-openhands", status=stale_status, cid="cid-stale")
    ws_b = tmp_path / "workspace_b"
    ws_b.mkdir()
    monkeypatch.chdir(ws_b)

    assert OpenHandsRunner(CONFIG).run_session() == 0

    rm_cmds = [cmd for cmd in docker_env.commands if cmd[:2] == ["docker", "rm"]]
    assert rm_cmds == [["docker", "rm", "dreamference-openhands"]]
    assert stale.status == "removed"
    assert len(docker_env.created) == 1
    assert docker_env.created[0].container_id != "cid-stale"
    assert docker_env.created[0].workspace == str(ws_b)


def test_two_simultaneous_launches_preserve_winner(docker_env, tmp_path, monkeypatch):
    ws_a = tmp_path / "workspace_a"
    ws_b = tmp_path / "workspace_b"
    ws_a.mkdir()
    ws_b.mkdir()
    local_cwd = threading.local()
    monkeypatch.setattr(
        mod.Path,
        "cwd",
        classmethod(lambda cls: getattr(local_cwd, "path", ws_a)),
    )
    rm_barrier = threading.Barrier(2)
    winner_ready = threading.Event()
    release_winner = threading.Event()
    results: list[int] = []
    results_lock = threading.Lock()

    docker_env.after_rm = lambda _cmd, _res: rm_barrier.wait(timeout=5.0)

    def on_start(container: _Container) -> None:
        container.writable_layer["/tmp/race_marker"] = "winner-data"
        winner_ready.set()
        release_winner.wait(timeout=5.0)

    docker_env.on_start = on_start

    def launch(workspace: Path) -> None:
        local_cwd.path = workspace
        rc = OpenHandsRunner(CONFIG).run_session()
        with results_lock:
            results.append(rc)

    thread_a = threading.Thread(target=launch, args=(ws_a,))
    thread_b = threading.Thread(target=launch, args=(ws_b,))
    thread_a.start()
    thread_b.start()
    try:
        assert winner_ready.wait(timeout=5.0)
        # Wait until the losing thread finishes its conflicting `docker run` attempt.
        for _ in range(100):
            with results_lock:
                done = len(results)
            if done == 1:
                break
            threading.Event().wait(0.02)
        assert len(docker_env.created) == 1
        winner = docker_env.created[0]
        active = docker_env.containers.get("dreamference-openhands")
        assert active is winner
        assert winner.status == "running"
        assert winner.writable_layer.get("/tmp/race_marker") == "winner-data"
    finally:
        release_winner.set()
        thread_a.join(timeout=5.0)
        thread_b.join(timeout=5.0)

    assert sorted(results) == [0, 125]


@pytest.mark.parametrize("active_status", ["paused", "restarting", "removing"])
def test_non_running_active_states_are_not_removed(
    docker_env, tmp_path, monkeypatch, active_status
):
    occupant = docker_env.seed("dreamference-openhands", status=active_status, cid="cid-occupant")
    occupant.writable_layer["/root/marker"] = "still-there"
    monkeypatch.chdir(tmp_path)

    assert OpenHandsRunner(CONFIG).run_session() == 1

    assert docker_env.created == []
    assert docker_env.containers.get("dreamference-openhands") is occupant
    assert occupant.writable_layer.get("/root/marker") == "still-there"


def test_oserror_on_stale_cleanup_returns_one(env, capsys):
    env.sub.run.side_effect = OSError("docker missing")
    with patch("dreamference.chat.docker_bridge.DockerBridge.container_vllm_url", return_value="u"):
        assert OpenHandsRunner(CONFIG).run_session() == 1
    assert "docker missing" in capsys.readouterr().out
    env.sub.call.assert_not_called()
