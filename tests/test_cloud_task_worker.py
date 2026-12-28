"""The worker of a Linux cloud task without root (tracker #1337), and its image.

Stand-ins for podman and docker; the real run is tests/test_cloud_task_real.py.
"""

import json
import os
import stat
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from dreamference.remote import cloud_job_consumer as consumer
from dreamference.remote import cloud_task_image as image
from dreamference.remote import cloud_task_worker as worker
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_rules import PLACEHOLDER
from dreamference.remote.cloud_task_sandbox import (
    MODEL_ENDPOINT,
    TASK_ENDPOINT,
    Sandbox,
)
from dreamference.remote.cloud_task_space import Space

pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="the worker runs on Linux"
)
TOKEN = "ragon-task-" + "a" * 43


def program(folder, name, script):
    path = folder / name
    path.write_text(f"#!/bin/sh\n{script}\n")
    path.chmod(0o755)
    return path


@pytest.fixture
def tools(tmp_path, monkeypatch):
    """A PATH with the stand-ins first."""
    folder = tmp_path / "bin"
    folder.mkdir()
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}/usr/bin{os.pathsep}/bin")
    return folder


@pytest.fixture
def space(tmp_path):
    root = tmp_path / "task"
    for name in ("work", "home"):
        (root / name).mkdir(parents=True)
    return Space("task_a", root, root / "work", root / "home", "ragon-task-task_a")


@pytest.fixture
def started(tools, tmp_path):
    """A worker on a stand-in podman that notes what it is asked."""
    program(tools, "podman", f'echo "$@" >> {tmp_path}/said')
    made = worker.TaskWorker(("127.0.0.1", 1), tmp_path)
    assert made.start() is True
    yield made
    made.stop("ragon-task-task_a")


# -- the sign-in ---------------------------------------------------------------------------------


def test_the_sign_in_is_a_placeholder_in_a_private_file_and_no_argument_has_the_token(
    space, started, monkeypatch
):
    monkeypatch.setenv("RAGON_NODE_TOKEN", "node-secret")
    given = {MODEL_ENDPOINT: TASK_ENDPOINT, "KEY": "node-secret"}
    sandbox = Sandbox("linux", given, worker=started)
    sandbox.prepare(space, TOKEN)
    path = space.home / ".ragon" / "auth.json"
    assert json.loads(path.read_text()) == {"OPENAI_API_KEY": PLACEHOLDER}
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    assert stat.S_IMODE(path.parent.stat().st_mode) == 0o700
    assert started.relay.token == TOKEN
    argv = sandbox.wrap(space, ["ragon", "exec", "-"])
    outside = [sandbox.runtime_environment(space), sandbox.environment(space)]
    assert TOKEN not in json.dumps([argv, outside])
    assert "node-secret" not in json.dumps([argv, outside])
    given = [a for a in argv if a.startswith("--env=")] + [argv[argv.index("--env") + 1]]
    assert given == [f"--env={MODEL_ENDPOINT}={TASK_ENDPOINT}", "HOME=/task"]
    with pytest.raises(FileExistsError):
        sandbox.prepare(space, TOKEN)  # never into a file or link that was there


@pytest.mark.parametrize("runtime", worker.RUNTIMES)
def test_a_container_gets_no_network_no_rights_and_the_tasks_own_folders(space, started, runtime):
    started.runtime = runtime
    argv = Sandbox("linux", worker=started).wrap(space, ["true"])
    started.runtime = "podman"  # the stand-in, for its end
    assert argv[:2] == [runtime, "run"] and argv[-1] == "true"
    volumes = [argv[i + 1] for i, a in enumerate(argv) if a in ("--volume", "-v", "--mount")]
    relay = started.relay_folder
    assert volumes == [
        f"{space.work}:/work", f"{space.home}:/task",
        f"{relay}:/relay:ro", f"{relay}/resolv.conf:/etc/resolv.conf:ro",
    ]  # fmt: skip
    assert [a for a in argv if a.startswith("--net")] == ["--network=none"]
    assert {
        "--pull=never", "--cap-drop=all", "--read-only", "--security-opt=no-new-privileges",
        "--memory=8g", "--memory-swap=8g", "--cpus=8", "--pids-limit=512",
        "--log-driver=none", f"--user={os.getuid()}:{os.getgid()}",
    } <= set(argv)  # fmt: skip
    assert ("--userns=keep-id" in argv) is (runtime == "podman")
    assert not {"--privileged", "--cap-add", "--device", "--pid=host", "--ipc=host"} & set(argv)


# -- the runtime ---------------------------------------------------------------------------------


def test_nothing_runs_without_a_worker_that_started(space, tmp_path):
    made = worker.TaskWorker(("127.0.0.1", 1), tmp_path)
    with pytest.raises(ValueError):
        made.sign_in(TOKEN)
    with pytest.raises(ValueError):
        Sandbox("linux", worker=made).wrap(space, ["true"])


@pytest.mark.parametrize(
    ("podman", "docker", "found"),
    [
        ("exit 0", "exit 0", "podman"),
        ("echo 'no user namespace' >&2; exit 125", "exit 0", "docker"),
        (None, "exit 0", "docker"),
        ("exit 125", "exit 1", None),
        (None, None, None),
    ],
)
def test_the_runtime_is_the_first_that_answers_this_user(tools, monkeypatch, podman, docker, found):
    monkeypatch.setenv("PATH", str(tools))
    for name, script in (("podman", podman), ("docker", docker)):
        if script is not None:
            program(tools, name, script)
    runtime, said = worker.find_runtime()
    assert runtime == found
    assert set(said) == (set() if found or podman is None else {"podman", "docker"})


def test_no_task_runs_as_root(tools, monkeypatch, tmp_path):
    """Docker would give the task the machine's root for its own user."""
    program(tools, "docker", "exit 0")
    monkeypatch.setattr(os, "getuid", lambda: 0)
    assert worker.find_runtime()[0] is None
    assert worker.TaskWorker(("127.0.0.1", 1), tmp_path).start() is False


def test_the_users_own_runtime_settings_and_environment_stay_out(tools, monkeypatch, tmp_path):
    """They could name another machine's docker, or pass a proxy's password into the container."""
    program(tools, "docker", f"env > {tmp_path}/env")
    monkeypatch.setenv("PATH", f"{tools}{os.pathsep}/usr/bin{os.pathsep}/bin")
    for name in ("DOCKER_HOST", "DOCKER_CONTEXT", "HTTPS_PROXY", "CONTAINER_HOST", "API_KEY"):
        monkeypatch.setenv(name, "node-secret")
    assert worker.ask(["docker", "ps"])[0] == 0
    said = (tmp_path / "env").read_text()
    assert "node-secret" not in said and "DOCKER_CONTEXT=default" in said
    assert "DOCKER_CONFIG=/nonexistent" in said and "CONTAINERS_CONF=/dev/null" in said


def test_the_way_out_is_a_private_socket_that_ends_with_the_worker(started, tmp_path):
    folder = started.relay_folder
    assert stat.S_IMODE(folder.stat().st_mode) == 0o700
    assert sorted(p.name for p in folder.iterdir()) == ["gate.sock", "resolv.conf"]
    assert (folder / "resolv.conf").read_text() == ""
    before = threading.active_count()
    started.stop("ragon-task-task_a")
    assert not folder.exists() and started.relay is None and threading.active_count() < before
    assert "rm --force --volumes ragon-task-task_a" in (tmp_path / "said").read_text()
    with pytest.raises(ValueError):
        started.container()


def test_a_long_jobs_folder_still_gets_its_socket(tools, tmp_path):
    program(tools, "podman", "exit 0")
    deep = tmp_path / ("d" * 120)
    deep.mkdir()
    made = worker.TaskWorker(("127.0.0.1", 1), deep)
    assert made.start() is True and (made.relay_folder / "gate.sock").is_socket()
    made.stop("x")
    assert not list(deep.iterdir())


@pytest.mark.skipif(
    not hasattr(os, "geteuid") or os.geteuid() == 0, reason="root opens every folder"
)
def test_folders_a_task_closed_are_removed_and_links_are_not_followed(tmp_path):
    outside = tmp_path / "outside"
    outside.mkdir(mode=0o500)
    isolation = Isolation(str(tmp_path / "jobs"), lambda _name: True, lambda _name: None)
    made = isolation.create("task_a")
    closed = made.work / "a" / "b"
    closed.mkdir(parents=True)
    (closed / "f").write_text("x")
    (made.work / "link").symlink_to(outside)
    for folder in (closed, closed.parent, made.work):
        folder.chmod(0)
    isolation.release(made)
    assert not made.root.exists() and stat.S_IMODE(outside.stat().st_mode) == 0o500


def test_a_step_that_runs_out_of_time_takes_its_children_with_it(tmp_path):
    pid = tmp_path / "pid"
    script = f"sleep 60 & echo $! > {pid}; wait"
    began = time.monotonic()
    result = consumer.subprocess_step(
        ["sh", "-c", script], cwd=str(tmp_path), env=dict(os.environ), stdin="", timeout=1.0
    )
    assert (result.code, result.err) == (1, "TimeoutExpired") and time.monotonic() - began < 20
    child = int(pid.read_text())
    for _ in range(100):
        state = subprocess.run(
            ["ps", "-o", "stat=", "-p", str(child)], capture_output=True, text=True, check=False
        ).stdout.strip()
        if not state or state.startswith("Z"):
            return
        time.sleep(0.05)
    raise AssertionError("the step's child still runs")


# -- other systems -------------------------------------------------------------------------------

# This suite again as macOS shows it: its name, and no /proc to bind a socket under.
AS_ON_MACOS = """
import http.server
import socket
import sys
import sysconfig
import urllib.request

import pytest

# Load the platform-specific modules before changing the platform seen by pytest.
sysconfig.get_config_vars()
bind = socket.socket.bind
def bind_without_proc(self, address):
    if str(address).startswith("/proc/"):
        raise FileNotFoundError(2, "No such file or directory")
    return bind(self, address)
socket.socket.bind = bind_without_proc
sys.platform = "darwin"
raise SystemExit(pytest.main(sys.argv[1:]))
"""


@pytest.mark.skipif(sys.platform != "linux", reason="it stands in for macOS on Linux")
@pytest.mark.parametrize("file", ["test_cloud_task_worker.py", "test_cloud_task_check.py"])
def test_linux_worker_suite_is_skipped_on_macos(file, tmp_path):
    tests = Path(__file__).parent
    args = ["-q", "-rs", "--basetemp", str(tmp_path / "macos"), str(tests / file)]
    run = subprocess.run(
        [sys.executable, "-c", AS_ON_MACOS, "-p", "no:cacheprovider", *args],
        cwd=tests.parent,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert run.returncode == 0, run.stdout[-3000:] + run.stderr[-1000:]
    assert "the worker runs on Linux" in run.stdout, run.stdout


# -- the image -----------------------------------------------------------------------------------


def test_the_build_takes_the_nodes_ragon_and_its_helper_and_nothing_else(tools, tmp_path):
    program(
        tools,
        "podman",
        f'[ "$1" = build ] || exit 0; printf "%s\\n" "$@" > {tmp_path}/said; '
        f'for c; do :; done; ls -R "$c" > {tmp_path}/context',
    )
    installed = tmp_path / "install"
    installed.mkdir()
    program(installed, "ragon", "exit 0")
    program(installed, "codex-code-mode-host", "exit 0")
    (installed / "auth.json").write_text("node-secret")
    link = tmp_path / "ragon"
    link.symlink_to(installed / "ragon")
    assert image.build(link) is None
    said = (tmp_path / "said").read_text().split()
    assert said[0] == "build" and image.IMAGE in said
    assert f"{image.BINARY_LABEL}={image.binary_id(link)}" in said
    context = (tmp_path / "context").read_text()
    assert "codex-code-mode-host" in context and "auth.json" not in context


def test_a_build_that_fails_says_why(tools, tmp_path, monkeypatch):
    ragon = program(tmp_path, "ragon", "exit 0")
    program(tools, "podman", "[ $1 = ps ] && exit 0; echo 'no space left' >&2; exit 125")
    assert "no space left" in image.build(ragon)
    assert "Bad base image" in image.build(ragon, "a;b")
    assert "Not found" in image.build(tmp_path / "none")
    program(tools, "podman", "echo 'not for you' >&2; exit 1")
    monkeypatch.setenv("PATH", str(tools))
    assert image.build(ragon) == "No container runtime answers here. not for you"
