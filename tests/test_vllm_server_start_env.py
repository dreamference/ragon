"""The environment `start_server` hands the engine: the HuggingFace token and the non-Docker path.

The token reaches the container through the environment of `docker run` and never through its
command line or the console; with no token the engine runs cache-only. A command that is not
Docker runs directly, without the memory-pressure watchdog that only a container can be killed by.
"""

import contextlib
import subprocess
import time
from pathlib import Path

import pytest
from psi_threads import write_record

from dreamference.hardware.hardware_telemetry import HardwareTelemetry
from dreamference.vllm_server import DEFAULT_VLLM_IMAGE, psi_watchdog
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

# These tests answer `subprocess.run` themselves, the question for the air-gap level included.
pytestmark = pytest.mark.usefixtures("airgap_off")


class _Proc:
    stdout = None
    pid = 1234


def _start(monkeypatch, cmd, docker=None, pressure=None, mgr=None, **kwargs):
    """Runs `start_server` in the background with `cmd` as the launch; returns what it ran.

    `docker` stands in for the Docker client; `pressure` is the kernel's reading, None without PSI.
    """
    mgr = mgr or VLLMServerManager()
    runs, popens = [], []
    docker = docker or (lambda c: subprocess.CompletedProcess(c, 0, "", ""))
    monkeypatch.setattr(mgr, "is_docker_available", lambda: True)
    monkeypatch.setattr(mgr, "ensure_docker_image", lambda img=DEFAULT_VLLM_IMAGE: True)
    monkeypatch.setattr("dreamference.hardware.download_model", lambda *a, **k: None)
    monkeypatch.setattr(VLLMServerManager, "check_host_safety", classmethod(lambda cls: None))
    monkeypatch.setattr(mgr, "_evict_model_page_cache", lambda model: 0.0)
    monkeypatch.setattr(
        "dreamference.hardware.hardware_manager.HardwareManager.detect_gb10_hardware",
        classmethod(
            lambda cls: HardwareTelemetry(
                is_gb10=True,
                gpu_name="NVIDIA GB10",
                driver_version="0",
                arch="aarch64",
                total_unified_memory_gb=128.0,
                available_memory_gb=128.0,
                used_memory_gb=0.0,
                vram_gb=0.0,
            )
        ),
    )
    monkeypatch.setattr(mgr, "build_launch_command", lambda **kw: list(cmd))
    monkeypatch.setattr(
        "subprocess.run",
        lambda c, **k: runs.append((list(c), k)) or docker(list(c)),
    )
    monkeypatch.setattr("subprocess.Popen", lambda c, **k: popens.append((list(c), k)) or _Proc())
    monkeypatch.setattr(mgr.streamer, "start_streaming", lambda stream: None)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: pressure)
    mgr.start_server(model="qwen2.5-coder-32b", background=True, **kwargs)
    return mgr, runs, popens


def _docker_run(runs):
    (launch,) = [(c, k) for c, k in runs if c == ["docker", "run", "-d", DEFAULT_VLLM_IMAGE]]
    return launch


@pytest.fixture(autouse=True)
def _no_token_in_the_environment(monkeypatch):
    for name in ("HF_TOKEN", "DREAMFERENCE_HF_TOKEN", "HUGGING_FACE_HUB_TOKEN"):
        monkeypatch.delenv(name, raising=False)


def test_the_token_reaches_docker_run_by_environment_and_is_never_printed(monkeypatch, capsys):
    _, runs, _ = _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], hf_token="hf_secret")
    cmd, kwargs = _docker_run(runs)
    assert kwargs["env"]["HF_TOKEN"] == "hf_secret"
    assert kwargs["env"]["HUGGING_FACE_HUB_TOKEN"] == "hf_secret"
    assert kwargs["env"]["HF_HUB_OFFLINE"] == "0"
    assert not any("hf_secret" in part for part in cmd)
    out = capsys.readouterr().out
    assert "HuggingFace Token: Configured" in out and "hf_secret" not in out


def test_the_projects_own_token_variable_stands_in_when_no_token_is_given(monkeypatch):
    monkeypatch.setenv("DREAMFERENCE_HF_TOKEN", "hf_from_env")
    _, runs, _ = _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE])
    _, kwargs = _docker_run(runs)
    assert kwargs["env"]["HF_TOKEN"] == "hf_from_env"
    assert kwargs["env"]["HUGGING_FACE_HUB_TOKEN"] == "hf_from_env"


def test_without_a_token_the_engine_runs_cache_only(monkeypatch, capsys):
    _, runs, _ = _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE])
    _, kwargs = _docker_run(runs)
    assert "HF_TOKEN" not in kwargs["env"] and "HUGGING_FACE_HUB_TOKEN" not in kwargs["env"]
    assert "Not configured (cache-only mode)" in capsys.readouterr().out


def test_a_launch_that_is_not_docker_runs_directly_without_the_watchdog(monkeypatch):
    mgr, runs, popens = _start(monkeypatch, ["vllm", "serve", "some/model"])
    assert mgr.watchdog is None
    assert not [c for c, _ in runs if c[:2] == ["docker", "run"]]
    assert [c for c, _ in popens] == [["vllm", "serve", "some/model"]]


# The memory guard's container: the one that this start made (tracker #3999)

NAME = "dreamference-vllm-8000"


class DockerClient:
    """`docker run` as its client does it: the ID goes to the `--cidfile`, never over an earlier one."""

    def __init__(self):
        self.made = []

    def __call__(self, argv):
        out = ""
        if argv[:2] == ["docker", "run"] and "--cidfile" in argv:
            record = Path(argv[argv.index("--cidfile") + 1])
            assert argv.index("--cidfile") < argv.index(DEFAULT_VLLM_IMAGE)
            if record.exists():
                return subprocess.CompletedProcess(argv, 125, stderr="container ID file found")
            self.made.append(f"{len(self.made) + 10:02x}" * 32)
            record.write_text(self.made[-1])
        elif "{{.Id}}" in argv:
            out = "ff" * 32  # Somebody else has the name.
        return subprocess.CompletedProcess(argv, 0, stdout=out, stderr="")


def _guarded(watchdog):
    deadline = time.monotonic() + 5
    while watchdog._container_id is None and time.monotonic() < deadline:
        time.sleep(0.02)
    return watchdog._container_id


@pytest.mark.parametrize("unit", [False, True], ids=["thread", "unit"])
def test_the_guard_gets_the_container_that_this_start_made(monkeypatch, unit):
    """Also at the second start of the same server, whose container is a new one."""
    from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

    monkeypatch.setattr(PsiGuardUnit, "start", classmethod(lambda cls, name: unit))
    docker, mgr = DockerClient(), None
    try:
        for start in (1, 2):
            if mgr is not None and mgr.watchdog is not None:
                mgr.watchdog.stop()
            launch = ["docker", "run", DEFAULT_VLLM_IMAGE]
            mgr, _, _ = _start(monkeypatch, launch, docker, (0.0, 0.0), mgr)
            assert len(docker.made) == start
            guard = mgr.watchdog
            if unit:  # Its process starts later, and is given the name alone.
                assert guard is None and mgr.psi_guard_running
                guard = psi_watchdog.MemoryPressureWatchdog(NAME)
                guard._sample(None)
            assert _guarded(guard) == docker.made[-1]
    finally:
        if mgr is not None and mgr.watchdog is not None:
            mgr.watchdog.stop()


def test_an_engine_whose_id_cannot_be_written_down_is_not_started(monkeypatch):
    """And the old engine still runs: with a guard that knows no container, a load may freeze the host."""
    folder = Path.home() / ".local/state/ragon/containers"
    folder.parent.mkdir(parents=True)
    folder.write_text("in the way")
    ran = []

    def docker(argv):
        ran.append(argv[1])
        return subprocess.CompletedProcess(argv, 0, stdout="", stderr="")

    with pytest.raises(SystemExit, match="The engine was not started") as refused:
        _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], docker, (0.0, 0.0))
    assert str(folder) in str(refused.value)
    assert "rm" not in ran and "run" not in ran


def test_without_a_guard_the_launch_is_as_it_was(monkeypatch):
    _, runs, _ = _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], DockerClient())
    _docker_run(runs)  # Exactly the words of the launch: no record without PSI.


def _inaccessible(kind):
    """A place for the record that cannot be used."""
    folder = Path.home() / ".local/state/ragon/containers"
    folder.parent.mkdir(parents=True)
    if kind == "a file in the way":
        folder.write_text("in the way")
    elif kind == "a link":
        folder.symlink_to(folder.parent / "nowhere")
    elif kind == "a closed folder":
        folder.mkdir()
        (folder / f"{NAME}.cid").write_text("0c" * 32)
        folder.chmod(0o500)
    else:  # The record's own place is a folder, which no unlink removes.
        (folder / f"{NAME}.cid" / "x").mkdir(parents=True)
        # Not empty, so that nothing can be moved over it: Windows lets a folder replace a file.
        (folder / f"{NAME}.cid.old" / "x").mkdir(parents=True)


KINDS = ["a file in the way", "a link", "a folder as record"]


# With PSI the start opens a closed folder of its own again. Root can write to it either way.
@pytest.mark.parametrize("kind", [*KINDS, "a closed folder"])
def test_without_psi_a_start_needs_no_place_for_the_record(monkeypatch, kind):
    """Bug #4265: the old engine was removed, and then the start failed over a file that nobody reads."""
    _inaccessible(kind)
    _, runs, _ = _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], DockerClient())
    _docker_run(runs)


@pytest.mark.parametrize("kind", KINDS)
def test_a_record_that_cannot_be_made_stops_the_start_before_the_old_engine_goes(monkeypatch, kind):
    _inaccessible(kind)
    ran = []

    def docker(argv):
        ran.append(argv[1])
        return subprocess.CompletedProcess(argv, 0, stdout="", stderr="")

    with pytest.raises(SystemExit, match="The engine was not started"):
        _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], docker, (0.0, 0.0))
    assert "rm" not in ran and "run" not in ran


def test_the_old_record_is_gone_before_the_old_engine_is(monkeypatch):
    record, seen = write_record("0c" * 32, NAME), []
    client = DockerClient()

    def docker(argv):
        if argv[:3] == ["docker", "rm", "-f"] and argv[3] == NAME:
            seen.append(record.exists())
        return client(argv)

    mgr, _, _ = _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], docker, (0.0, 0.0))
    mgr.watchdog.stop()
    assert seen == [False] and record.read_text() == client.made[-1]
    assert [path.name for path in record.parent.iterdir()] == [record.name]


def test_an_old_engine_that_stays_keeps_its_record(monkeypatch):
    """Docker would not remove it, so it runs on and its guard must still know it."""
    record = write_record("0c" * 32, NAME)

    def docker(argv):
        failed = argv[1] == "rm"
        out = "0c0c" if argv[1] == "ps" else ""
        return subprocess.CompletedProcess(argv, int(failed), stdout=out, stderr="busy")

    with pytest.raises(SystemExit, match="could not be removed"):
        _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], docker, (0.0, 0.0))
    assert record.read_text() == "0c" * 32
    assert [path.name for path in record.parent.iterdir()] == [record.name]


def test_a_reading_that_comes_only_after_the_old_engine_went_still_gives_a_record(monkeypatch):
    """PSI may be unreadable once; the guard that starts a moment later needs the ID all the same."""
    write_record("0c" * 32, NAME)
    client, removed = DockerClient(), []

    def docker(argv):
        if argv[:2] == ["docker", "rm"]:
            removed.append(argv)
            monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 0.0))
        return client(argv)

    mgr, _, _ = _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], docker)
    try:
        assert removed and _guarded(mgr.watchdog) == client.made[-1]
    finally:
        mgr.watchdog.stop()


@pytest.mark.parametrize("kind", [*KINDS, "stale record"])
def test_failed_late_preparation_starts_neither_memory_guard(monkeypatch, kind):
    """PSI returned. The load now needs a guard, and neither guard may use the old record."""
    from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

    if kind == "stale record":
        record = write_record("0c" * 32, NAME)
        (record.with_suffix(".cid.old") / "x").mkdir(parents=True)
    else:
        _inaccessible(kind)
    started = []
    start_thread = psi_watchdog.MemoryPressureWatchdog.start

    def start(watchdog):
        started.append("thread")
        return start_thread(watchdog)

    monkeypatch.setattr(psi_watchdog.MemoryPressureWatchdog, "start", start)

    stopped = []
    monkeypatch.setattr(PsiGuardUnit, "stop", classmethod(lambda cls: stopped.append(True)))

    def start_unit(cls, name):
        started.append("unit")
        return True

    monkeypatch.setattr(PsiGuardUnit, "start", classmethod(start_unit))
    client = DockerClient()

    def docker(argv):
        if argv[:2] == ["docker", "rm"]:
            monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 0.0))
        assert argv[:2] != ["docker", "run"], "started the load without its own record"
        return client(argv)

    with pytest.raises(SystemExit, match="The engine was not started"):
        _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], docker)
    if kind == "stale record":
        assert record.read_text() == "0c" * 32
    assert started == []
    assert stopped == [True]


@pytest.mark.parametrize("pressure", [None, (0.0, 0.0)], ids=["PSI stays away", "PSI returned"])
def test_failed_late_preparation_keeps_the_server_of_another_port_guarded(monkeypatch, pressure):
    """There is one unit for all servers, so it passes to the one that still runs."""
    from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

    _inaccessible("a file in the way")
    kernel = Path.home() / "pressure"
    kernel.write_text("")
    monkeypatch.setattr(psi_watchdog, "PSI_MEMORY_PATH", str(kernel))
    other, unit = "dreamference-vllm-8011", []
    monkeypatch.setattr(PsiGuardUnit, "stop", classmethod(lambda cls: unit.append("stopped")))
    monkeypatch.setattr(PsiGuardUnit, "start", classmethod(lambda cls, name: not unit.append(name)))
    client = DockerClient()

    def docker(argv):
        if argv[:2] == ["docker", "rm"]:
            monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: pressure)
        if argv[:2] == ["docker", "ps"]:
            return subprocess.CompletedProcess(argv, 0, stdout=f"{other}\n", stderr="")
        return client(argv)

    refused = (
        pytest.raises(SystemExit, match="not started") if pressure else contextlib.nullcontext()
    )
    with refused:
        _start(monkeypatch, ["docker", "run", DEFAULT_VLLM_IMAGE], docker)
    assert unit == [other]
