"""Node job unit hygiene and a job's real `/airgapped` isolation inside bubblewrap."""

import contextlib
import errno
import json
import os
import shutil
import socket
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any, Final

import pytest

from dreamference.config import DreamferenceConfig
from dreamference.night_shift import NightShiftHost, NightShiftQueue, NightShiftSettings
from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun
from dreamference.node import node_job
from dreamference.node.node_job import MAX_TASKS, NodeJob

PROBE_BANNER: Final[bytes] = b"synthetic-node-peer\n"
REPO_NAME: Final[str] = "calc-0123456789"
# Set only in the process that starts a sandbox, never a real value.
OUTSIDE_NAME: Final[str] = "RAGON_TEST_OUTSIDE"
OUTSIDE_VALUE: Final[str] = "made-up-5227"
# What the command has of it, then how often process 1 has it and the size of all it has. No value is
# printed: a failure must not put this machine's environment in a log. A read error prints no number.
VARIABLES_SCRIPT: Final[str] = (
    f'echo "own=${{{OUTSIDE_NAME}-unset}}"; '
    f'echo "found=$(grep -c {OUTSIDE_NAME} /proc/1/environ) size=$(wc -c < /proc/1/environ)"'
)
NO_VARIABLES: Final[str] = "own=unset\nfound=0 size=0\n"
PROBE_SCRIPT: Final[str] = """
import errno
import json
import os
from pathlib import Path
import socket
import sys

port = int(sys.argv[1])
connect_errno = 0
error_name = ""
payload = ""
try:
    with socket.create_connection(("127.0.0.1", port), timeout=2.0) as sock:
        payload = sock.recv(64).decode("utf-8", "replace").strip()
except OSError as exc:
    connect_errno = exc.errno or -1
    error_name = type(exc).__name__

usr_ro = bool(os.statvfs("/usr").f_flag & os.ST_RDONLY)
tree_ro = bool(os.statvfs(".").f_flag & os.ST_RDONLY)
dot_git_ro = bool(os.statvfs(".git").f_flag & os.ST_RDONLY)
dot_git_write_errno = 0
try:
    fd = os.open(".git", os.O_WRONLY | os.O_APPEND)
except OSError as exc:
    dot_git_write_errno = exc.errno or -1
else:
    os.close(fd)

report = {
    "connect_errno": connect_errno,
    "error_name": error_name,
    "payload": payload,
    "home_entries": sorted(os.listdir(os.environ["HOME"])),
    "ragon_entries": sorted(os.listdir(Path(os.environ["HOME"]) / ".ragon")),
    "run_entries": sorted(os.listdir("/run")),
    "cuda": os.environ.get("CUDA_VISIBLE_DEVICES"),
    "nvidia": os.environ.get("NVIDIA_VISIBLE_DEVICES"),
    "hip": os.environ.get("HIP_VISIBLE_DEVICES"),
    "rocr": os.environ.get("ROCR_VISIBLE_DEVICES"),
    "ragon_job": os.environ.get("RAGON_JOB"),
    "ssh_auth_sock": os.environ.get("SSH_AUTH_SOCK"),
    "usr_ro": usr_ro,
    "tree_ro": tree_ro,
    "dot_git_ro": dot_git_ro,
    "dot_git_write_errno": dot_git_write_errno,
}
Path("probe.json").write_text(json.dumps(report), encoding="utf-8")
"""


def _bwrap_netns_works() -> bool:
    """Return True when bubblewrap can create the namespaces a node job uses."""
    if sys.platform != "linux" or shutil.which("bwrap") is None:
        return False
    try:
        probe = subprocess.run(
            [
                "bwrap",
                "--die-with-parent",
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-uts",
                "--unshare-net",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "true",
            ],
            capture_output=True,
            timeout=15,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return False
    return probe.returncode == 0


def _require_bwrap_netns() -> None:
    """Skip when this host cannot run bubblewrap network namespaces unless explicitly required."""
    if _bwrap_netns_works():
        return
    if os.environ.get("RAGON_REQUIRE_BWRAP") == "1":
        pytest.fail("bubblewrap network namespace required (RAGON_REQUIRE_BWRAP=1) but unavailable")
    pytest.skip("bubblewrap cannot create a network namespace on this host")


def _user_systemd_works() -> bool:
    """Return True when a live user systemd bus answers read-only `systemctl --user` queries."""
    if sys.platform != "linux" or shutil.which("systemctl") is None:
        return False
    try:
        probe = subprocess.run(
            ["systemctl", "--user", "show-environment"],
            capture_output=True,
            text=True,
            timeout=10,
            env=NodeJob.user_bus_environment(),
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return False
    return probe.returncode == 0


@pytest.fixture
def loopback_listener() -> Iterator[tuple[int, list[int]]]:
    """Serve a synthetic banner on a disposable loopback TCP socket and count connections."""
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", 0))
    server.listen(8)
    server.settimeout(0.1)
    port = int(server.getsockname()[1])
    connections: list[int] = []
    stopping = threading.Event()

    def serve() -> None:
        while not stopping.is_set():
            try:
                client, _ = server.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            with client, contextlib.suppress(OSError):
                connections.append(1)
                client.sendall(PROBE_BANNER)

    worker = threading.Thread(target=serve, name="node-job-probe-listener", daemon=True)
    worker.start()
    try:
        yield port, connections
    finally:
        stopping.set()
        server.close()
        worker.join(timeout=2.0)


@pytest.fixture
def sandboxed_job_node(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> dict[str, Any]:
    """Prepare a node with a real bare repository, real config path and real bubblewrap sandbox."""
    _require_bwrap_netns()
    monkeypatch.setattr(NodeJob, "USE_UNIT", False)
    monkeypatch.setattr(NightShiftHost, "heavy_jobs", classmethod(lambda cls: []))
    monkeypatch.setattr(
        NightShiftQueue, "runner_active", classmethod(lambda cls, night_dir=None: False)
    )
    monkeypatch.setattr(
        NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 64 * 1024**3)
    )
    monkeypatch.delenv("DREAMFERENCE_RAGON_AIRGAPPED", raising=False)
    monkeypatch.delenv("DREAMFERENCE_CONFIG_PATH", raising=False)
    monkeypatch.setenv("SSH_AUTH_SOCK", "/tmp/synthetic-host-agent.sock")

    ssh_dir = Path.home() / ".ssh"
    ssh_dir.mkdir(parents=True, exist_ok=True)
    (ssh_dir / "id_ed25519").write_text("synthetic-node-ssh-key\n", encoding="utf-8")
    config_dir = Path.home() / ".config" / "dreamference"
    config_dir.mkdir(parents=True, exist_ok=True)
    (config_dir / "mail-secret").write_text("synthetic-mail-secret\n", encoding="utf-8")
    ragon_dir = Path.home() / ".ragon"
    ragon_dir.mkdir(parents=True, exist_ok=True)
    (ragon_dir / "auth.json").write_text('{"token":"synthetic"}\n', encoding="utf-8")

    source = tmp_path / "source"
    source.mkdir()
    git_env = ["git", "-C", str(source)]
    subprocess.run([*git_env, "init", "-q"], check=True)
    subprocess.run([*git_env, "config", "user.email", "job-test@example.invalid"], check=True)
    subprocess.run([*git_env, "config", "user.name", "Job Test"], check=True)
    (source / "seed.txt").write_text("seed\n", encoding="utf-8")
    subprocess.run([*git_env, "add", "seed.txt"], check=True)
    subprocess.run([*git_env, "commit", "-q", "-m", "seed"], check=True)
    commit = subprocess.run(
        [*git_env, "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()

    repo = NodeJob.repo_path(REPO_NAME)
    repo.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "init", "-q", "--bare", str(repo)], check=True)
    subprocess.run(
        [*git_env, "push", "-q", str(repo), f"{commit}:refs/jobs/seed"],
        check=True,
    )
    interpreter = shutil.which("python3", path="/usr/local/bin:/usr/bin:/bin") or sys.executable
    return {
        "commit": commit,
        "config": config_dir / "config.toml",
        "interpreter": interpreter,
        "repo": repo,
    }


def _read_committed_probe(repo: Path, job_id: str) -> dict[str, Any]:
    """Read `probe.json` from the `job/<id>` branch committed by `NodeJob.execute`."""
    shown = subprocess.run(
        ["git", "--git-dir", str(repo), "show", f"job/{job_id}:probe.json"],
        capture_output=True,
        text=True,
        check=True,
    )
    parsed: dict[str, Any] = json.loads(shown.stdout)
    return parsed


def _probe_request(
    node: dict[str, Any], job_id: str, port: int, airgapped: str = "off"
) -> dict[str, Any]:
    """Build a valid job request running `PROBE_SCRIPT` against `port`."""
    return {
        "id": job_id,
        "repo": REPO_NAME,
        "commit": node["commit"],
        "command": [node["interpreter"], "-c", PROBE_SCRIPT, str(port)],
        "memory": "8G",
        "time": "90m",
        "airgapped": airgapped,
    }


@pytest.mark.parametrize(
    "reported, running",
    [
        ("active\n", True),
        ("activating\n", True),
        ("inactive\n", False),
        ("failed\n", False),
        ("", False),
    ],
)
def test_a_job_runs_while_its_unit_is_active_or_starting(
    monkeypatch: pytest.MonkeyPatch, reported: str, running: bool
) -> None:
    asked: list[list[str]] = []

    def fake_run(command: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
        asked.append(command)
        return subprocess.CompletedProcess(command, 0, reported, "")

    monkeypatch.setattr(node_job.subprocess, "run", fake_run)
    monkeypatch.setattr(NodeJob, "user_bus_environment", classmethod(lambda cls: {}))
    assert NodeJob.unit_active("j1") is running
    assert asked[0][:3] == ["systemctl", "--user", "is-active"]


def test_an_unreadable_airgap_setting_counts_as_on(monkeypatch: pytest.MonkeyPatch) -> None:
    def broken() -> str:
        raise RuntimeError("bad config")

    monkeypatch.setattr(DreamferenceConfig, "resolve_airgapped_level", staticmethod(broken))
    assert NodeJob.node_airgap_level() == "on"


def _assert_job_sandbox_hygiene(probe: dict[str, Any], job_id: str) -> None:
    """Assert host secrets, devices, and read-only system/.git mounts inside a job sandbox."""
    assert probe["home_entries"] == [".ragon"]
    assert probe["ragon_entries"] == ["jobs"]
    assert probe["run_entries"] == []
    assert probe["cuda"] == ""
    assert probe["nvidia"] == "none"
    assert probe["hip"] == ""
    assert probe["rocr"] == ""
    assert probe["ssh_auth_sock"] is None
    assert probe["ragon_job"] == job_id
    assert probe["usr_ro"] is True
    assert probe["tree_ro"] is False
    assert probe["dot_git_ro"] is True
    assert probe["dot_git_write_errno"] == errno.EROFS


def test_a_job_on_an_airgapped_node_gets_connect_refused_in_bwrap_and_connects_at_off(
    sandboxed_job_node: dict[str, Any],
    loopback_listener: tuple[int, list[int]],
) -> None:
    port, connections = loopback_listener
    config_path: Path = sandboxed_job_node["config"]
    repo: Path = sandboxed_job_node["repo"]

    config_path.write_text('ragon_airgapped = "on"\n', encoding="utf-8")
    on_id = "20261221-1900-aa1"
    on_record = NodeJob.submit(
        _probe_request(sandboxed_job_node, on_id, port, airgapped="off"),
        "/usr/local/bin/ragon-admin",
    )
    assert on_record["airgapped"] == "on"
    assert NodeJob.execute(on_id) == 0
    finished_on = NodeJob.read(on_id)
    assert finished_on is not None and finished_on["status"] == "done"
    assert not (NodeJob.job_dir(on_id) / "tree").exists()

    on_probe = _read_committed_probe(repo, on_id)
    assert on_probe["connect_errno"] == errno.ECONNREFUSED
    assert on_probe["error_name"] == "ConnectionRefusedError"
    assert on_probe["payload"] == ""
    assert connections == []
    _assert_job_sandbox_hygiene(on_probe, on_id)

    config_path.write_text('ragon_airgapped = "off"\n', encoding="utf-8")
    off_id = "20261221-1900-aa2"
    off_record = NodeJob.submit(
        _probe_request(sandboxed_job_node, off_id, port, airgapped="off"),
        "/usr/local/bin/ragon-admin",
    )
    assert off_record["airgapped"] == "off"
    assert NodeJob.execute(off_id) == 0
    finished_off = NodeJob.read(off_id)
    assert finished_off is not None and finished_off["status"] == "done"
    assert not (NodeJob.job_dir(off_id) / "tree").exists()

    off_probe = _read_committed_probe(repo, off_id)
    assert off_probe["connect_errno"] == 0
    assert off_probe["payload"] == "synthetic-node-peer"
    assert len(connections) == 1
    _assert_job_sandbox_hygiene(off_probe, off_id)


def test_sandbox_command_mounts_disposable_readable_ro_and_writable_rw(
    tmp_path: Path,
) -> None:
    _require_bwrap_netns()
    tree = tmp_path / "tree"
    ro_dir = tmp_path / "readable"
    rw_dir = tmp_path / "writable"
    for directory in (tree, ro_dir, rw_dir):
        directory.mkdir()
    (ro_dir / "fixture.txt").write_text("ro-fixture\n", encoding="utf-8")
    interpreter = shutil.which("python3", path="/usr/local/bin:/usr/bin:/bin") or sys.executable
    script = """
import errno
import json
import os
from pathlib import Path
import sys

ro_dir = Path(sys.argv[1])
rw_dir = Path(sys.argv[2])
ro_write_errno = 0
try:
    (ro_dir / "disposable-probe.txt").write_text("x", encoding="utf-8")
except OSError as exc:
    ro_write_errno = exc.errno or -1
(rw_dir / "disposable-probe.txt").write_text("rw-ok", encoding="utf-8")
Path("mount-probe.json").write_text(
    json.dumps(
        {
            "fixture": (ro_dir / "fixture.txt").read_text(encoding="utf-8").strip(),
            "ro_flag": bool(os.statvfs(ro_dir).f_flag & os.ST_RDONLY),
            "rw_flag": bool(os.statvfs(rw_dir).f_flag & os.ST_RDONLY),
            "ro_write_errno": ro_write_errno,
        }
    ),
    encoding="utf-8",
)
"""
    argv = NodeJob.sandbox_command(
        tree=tree,
        command=[interpreter, "-c", script, str(ro_dir), str(rw_dir)],
        network=False,
        job_id="20261221-1900-aa6",
        writable=[str(rw_dir)],
        readable=[str(ro_dir)],
    )
    subprocess.run(argv, check=True, timeout=15)
    result = json.loads((tree / "mount-probe.json").read_text(encoding="utf-8"))
    assert result == {
        "fixture": "ro-fixture",
        "ro_flag": True,
        "rw_flag": False,
        "ro_write_errno": errno.EROFS,
    }
    assert not (ro_dir / "disposable-probe.txt").exists()
    assert (rw_dir / "disposable-probe.txt").read_text(encoding="utf-8") == "rw-ok"


def test_process_one_of_a_job_has_no_variables_of_its_starter(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _require_bwrap_netns()
    monkeypatch.setenv(OUTSIDE_NAME, OUTSIDE_VALUE)
    tree = tmp_path / "tree"
    tree.mkdir()
    argv = NodeJob.sandbox_command(tree, ["sh", "-c", VARIABLES_SCRIPT], False, "20261228-1700-aa1")
    log = tmp_path / "output.log"
    with log.open("wb") as sink:
        assert NodeJob._run(argv, sink, tree) == 0
    assert log.read_text(encoding="utf-8") == NO_VARIABLES


def test_process_one_of_a_task_from_another_machine_has_no_variables_of_its_starter(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _require_bwrap_netns()
    monkeypatch.setattr(NightShiftTaskRun, "USE_SCOPE", False)
    monkeypatch.setenv(OUTSIDE_NAME, OUTSIDE_VALUE)
    binaries = tmp_path / "bin"
    binaries.mkdir()
    task = {
        "id": "20261228-1700-aa2",
        "repo": str(tmp_path / "repo"),
        "base": "a" * 40,
        "task": "x",
        "remote": {"sender": "1111", "sender_name": "spark-1"},
    }
    run = NightShiftTaskRun(
        tmp_path / "night",
        task,
        NightShiftSettings({}),
        str(binaries / "ragon"),
        time.time() + 60,
    )
    run.worktree.mkdir(parents=True)
    log = tmp_path / "output.log"
    command = ["sh", "-c", VARIABLES_SCRIPT]
    assert run._run_capped(command, run.worktree, log, timeout=30) == 0
    assert log.read_text(encoding="utf-8") == NO_VARIABLES


def test_a_job_that_waited_while_the_node_was_set_airgapped_gets_no_network(
    sandboxed_job_node: dict[str, Any],
    loopback_listener: tuple[int, list[int]],
) -> None:
    """The level counts when the job starts, not only when it was sent (tracker #3701)."""
    port, connections = loopback_listener
    config_path: Path = sandboxed_job_node["config"]
    config_path.write_text('ragon_airgapped = "off"\n', encoding="utf-8")
    job_id = "20261225-1900-aa3"
    request = _probe_request(sandboxed_job_node, job_id, port, airgapped="off")
    assert NodeJob.submit(request, "/usr/local/bin/ragon-admin")["airgapped"] == "off"

    config_path.write_text('ragon_airgapped = "on"\n', encoding="utf-8")
    assert NodeJob.execute(job_id) == 0
    finished = NodeJob.read(job_id)
    assert finished is not None and finished["airgapped"] == "on"
    probe = _read_committed_probe(sandboxed_job_node["repo"], job_id)
    assert probe["connect_errno"] == errno.ECONNREFUSED
    assert connections == []


def test_a_malformed_node_config_fails_closed_to_airgapped_on_in_bwrap(
    sandboxed_job_node: dict[str, Any],
    loopback_listener: tuple[int, list[int]],
) -> None:
    port, connections = loopback_listener
    config_path: Path = sandboxed_job_node["config"]
    repo: Path = sandboxed_job_node["repo"]

    config_path.write_text("ragon_airgapped = [unterminated\n", encoding="utf-8")
    assert NodeJob.node_airgap_level() == "on"

    job_id = "20261221-1900-aa3"
    record = NodeJob.submit(
        _probe_request(sandboxed_job_node, job_id, port, airgapped="off"),
        "/usr/local/bin/ragon-admin",
    )
    assert record["airgapped"] == "on"
    assert NodeJob.execute(job_id) == 0
    probe = _read_committed_probe(repo, job_id)
    assert probe["connect_errno"] == errno.ECONNREFUSED
    assert connections == []


def test_job_unit_command_enforces_detached_unit_and_resource_caps() -> None:
    job_id = "20261221-1900-aa4"
    record = NodeJob.validate(
        {
            "id": job_id,
            "repo": REPO_NAME,
            "commit": "a" * 40,
            "command": ["true"],
            "memory": "8G",
            "time": "90m",
        }
    )
    argv = NodeJob.unit_command(record, "/usr/local/bin/ragon-admin")
    assert argv[:4] == ["systemd-run", "--user", "--quiet", "--collect"]
    assert "--scope" not in argv
    assert f"--unit=ragon-job-{job_id}" in argv
    properties = {
        argv[index + 1].split("=", 1)[0]: argv[index + 1].split("=", 1)[1]
        for index, token in enumerate(argv[:-1])
        if token == "-p"
    }
    assert properties == {
        "MemoryMax": str(8 * 1024**3),
        "MemorySwapMax": "0",
        "RuntimeMaxSec": "5400",
        "CPUQuota": "800%",
        "TasksMax": str(MAX_TASKS),
    }
    assert argv[-4:] == ["/usr/local/bin/ragon-admin", "node", "job-exec", job_id]


def test_reconcile_settles_an_orphaned_job_against_real_user_systemd(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    if not _user_systemd_works():
        pytest.skip("user systemd bus is unavailable on this host")
    monkeypatch.setattr(NodeJob, "USE_UNIT", True)
    job_id = "20261221-1900-aa5"
    record = NodeJob.validate(
        {
            "id": job_id,
            "repo": REPO_NAME,
            "commit": "a" * 40,
            "command": ["true"],
            "memory": "8G",
            "time": "90m",
        }
    )
    record["status"] = "running"
    NodeJob.write(record)

    assert NodeJob.unit_active(job_id) is False
    settled = NodeJob.reconcile(job_id)
    assert settled is not None
    assert settled["status"] == "failed"
    assert "90m" in settled["note"] and "8G" in settled["note"]
    persisted = NodeJob.read(job_id)
    assert persisted is not None and persisted["status"] == "failed"
