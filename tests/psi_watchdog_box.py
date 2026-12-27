"""Run explicitly on a disposable Linux Docker host.

`python3 tests/psi_watchdog_box.py all` runs the cases below that the caller may run, one after the
other, ends within 20 minutes and leaves nothing behind. Run it twice, not at the same time: as an
ordinary user with access to Docker for the `socket` cases, and as root, which alone may kill a
container's cgroup, for the `direct` ones. One case: `direct` or `socket`, with these options. With
`--restart unless-stopped` the target gets the model server's restart policy, and the proof then
watches for 60 s that it stays down and that a second container beside it is untouched. With
`--name moved` the second container has taken the target's name before the trip.

These cases move the name while the guard cannot know it. Each takes up to three minutes:
`socket --name back`: Docker's first answer is held back, the name goes to the second container in a
stall and comes back in it; after the recovery a second stall kills the target.
`socket --name gone`: the same, but the name never comes back.
`socket --name pressed`: the name has moved and the pressure is there before the guard starts.
`socket --name unrecorded`: the same without the record that a server start leaves; nothing is stopped.

Requires cgroup v2 with PSI, kernel 5.14 or later, local access to a rootful Docker, and the
python:3.12-slim image already present. Run this proof outside the normal pytest suite.
"""

import argparse
import contextlib
import json
import os
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from collections.abc import Callable
from importlib import import_module
from pathlib import Path
from types import ModuleType
from unittest.mock import patch

from psi_threads import current_name

MEMORY_LIMIT = 64 * 1024**2
STARTUP_TIMEOUT = 15
KILL_BUDGET = 12
PRESSURE_LIMIT = 0.1
ALL_LIMIT_S = 18 * 60  # Then the case ends as a failure, and its containers are removed.
STAY_DOWN_S = 60
RECOVERY_LIMIT = 150  # The cgroup's averages take over a minute to fall to a healthy reading.
WORKLOAD = """
import os
import select
import time

# Keep a second process in the cgroup so the proof checks more than the entrypoint.
if os.fork() == 0:
    time.sleep(300)
    os._exit(0)

mib = 1024**2
resident = bytearray(b"x") * (24 * mib)
chunk = bytearray(mib)
# Reclaim begins with a "+", once the host-side watchdog is ready for it, and ends with a "-".
print("ready", flush=True)
with open("/pressure.bin", "rb", buffering=0) as backing:
    while os.read(0, 1) == b"+":
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline and not select.select([0], [], [], 0)[0]:
            backing.seek(0)
            while backing.readinto(chunk):
                pass
        if os.read(0, 1) != b"-":
            break
"""


def _load_watchdog():
    """Imports the watchdog from this checkout without the packages around it.

    Their own imports need the product's dependencies, which a disposable host does not have.
    """
    root = Path(__file__).resolve().parents[1]
    for name in ("dreamference", "dreamference.config", "dreamference.vllm_server"):
        package = ModuleType(name)
        package.__path__ = [str(root.joinpath(*name.split(".")))]
        sys.modules[name] = package
    return import_module("dreamference.vllm_server.psi_watchdog")


def _docker(*args: str) -> str:
    return subprocess.check_output(["docker", *args], text=True, timeout=STARTUP_TIMEOUT).strip()


def _await_ready(container: subprocess.Popen) -> None:
    assert container.stdin is not None and container.stdout is not None
    ready, _, _ = select.select([container.stdout], [], [], STARTUP_TIMEOUT)
    assert ready and container.stdout.readline() == "ready\n", "memory hog did not start"


def _verify_kill(
    module, name: str, container_id: str, container: subprocess.Popen, direct: bool, naming: str
) -> None:
    _await_ready(container)
    host_pressure = module.read_memory_pressure_full()
    assert host_pressure is not None and host_pressure[1] < 10, host_pressure

    trips = []
    watchdog = module.MemoryPressureWatchdog(
        name,
        limit_pct=0.1,
        trip_duration_s=0.5,
        sample_interval_s=0.1,
        on_trip=lambda *trip: trips.append(trip),
    )
    # Healthy samples find the cgroup.
    with patch.object(
        module, "PSI_MEMORY_PATH", str(_own_cgroup(container_id) / "memory.pressure")
    ):
        for _ in range(2 * STARTUP_TIMEOUT):
            watchdog._sample(None)
            if watchdog._cgroup is not None:
                break
            time.sleep(0.5)
    assert watchdog._cgroup is not None, "watchdog could not resolve the container cgroup"
    assert watchdog._direct_kill_ok is direct, "unexpected permission to kill the cgroup"
    assert watchdog._container_id == container_id
    cgroup = Path(watchdog._cgroup)
    pids = {int(pid) for pid in (cgroup / "cgroup.procs").read_text().split()}
    assert len(pids) == 2, pids
    assert watchdog._look_up(name) == (container_id, name)
    if naming == "moved":
        _docker("rename", container_id, f"{name}-old")
        _docker("rename", f"{name}-bystander", name)
    assert (cgroup / "memory.max").read_text().strip() == str(MEMORY_LIMIT)

    # Audit without replacing kill or Docker calls. The fast kill path needs no process spawn, and
    # no path sends a signal to a number.
    spawns = []
    opened = []
    signals = []

    def audit(event, args):
        # The event first: looking for the thread's name raises one of its own.
        if event in ("subprocess.Popen", "os.kill", "open") and current_name() == "psi-watchdog":
            if event == "subprocess.Popen":
                spawns.append((args[1], len(opened)))
            if event == "os.kill":
                signals.append(args)
            if event == "open" and str(args[0]).endswith("/cgroup.kill"):
                opened.append(args[0])

    sys.addaudithook(audit)
    elapsed = _wait_for_kill(module, cgroup, watchdog, container)
    state = json.loads(_docker("inspect", "--format", "{{json .State}}", container_id))
    assert state["ExitCode"] == 128 + signal.SIGKILL and not state["OOMKilled"], state
    assert watchdog.killed and trips, (
        f"container exited without a successful watchdog trip "
        f"(tripped={watchdog.tripped}, killed={watchdog.killed}, spawns={spawns})"
    )
    assert signals == [], signals
    assert opened == ([str(cgroup / "cgroup.kill")] if direct else []), opened
    # After the direct kill, the watchdog may use the CLI to clear the restart policy, more than once.
    assert watchdog._container_id == container_id
    update = ["docker", "update", "--restart=no", container_id]
    allowed_update = (update, 1)
    assert all(direct and spawn == allowed_update for spawn in spawns), spawns
    # Docker may already have removed the empty scope.
    with contextlib.suppress(FileNotFoundError):
        assert not (cgroup / "cgroup.procs").read_text().strip(), "cgroup still populated"

    after = module.read_memory_pressure_full()
    assert after is not None and after[1] < 10, after
    print(
        f"{'direct' if direct else 'socket'} kill: "
        f"{elapsed:.2f}s, trip={trips[0]}, cgroup emptied, exit={state['ExitCode']}, "
        f"OOMKilled={state['OOMKilled']}, restart-policy CLI updates={len(spawns)}, "
        f"host PSI full avg10/avg60={host_pressure} -> {after}"
    )


def _unharmed(*containers: str) -> Callable[[str], None]:
    """Returns a check that the containers still run as they do now, by ID."""

    def states() -> dict[str, tuple | str]:
        found: dict[str, tuple | str] = dict.fromkeys(containers, "gone")
        for container in containers:
            with contextlib.suppress(subprocess.CalledProcessError):  # Docker no longer has it.
                found[container] = _state(container)
        return found

    before = states()

    def check(when: str) -> None:
        now = states()
        assert now == before, f"{when}: {before} -> {now}"

    return check


def _own_cgroup(container_id: str) -> Path:
    """The container's cgroup folder as the kernel names it."""
    pid = _docker("inspect", "--format", "{{.State.Pid}}", container_id)
    own = Path(f"/proc/{pid}/cgroup").read_text(encoding="utf-8").strip()  # "0::/the/folder"
    return Path("/sys/fs/cgroup") / own.removeprefix("0::/")


class _Stage:
    """The target under its name, the bystander, and Docker's first answer held back."""

    def __init__(self, module, name: str, target: str, client: subprocess.Popen, bystander: str):
        self.module, self.name, self.target, self.bystander = module, name, target, bystander
        self.client = client
        self.asked, self.answer = threading.Event(), threading.Event()
        self._run = subprocess.run
        self.pressure = _own_cgroup(target) / "memory.pressure"

    def run(self, argv, **kwargs):
        """Stands in for `subprocess.run`: Docker's own answer, from before the name moves."""
        result = self._run(argv, **kwargs)
        if "{{.Id}}" in argv:
            self.asked.set()
            self.answer.wait(RECOVERY_LIMIT)
        return result

    def press(self, sign: str) -> None:
        self.client.stdin.write(sign)
        self.client.stdin.flush()

    def move(self) -> None:
        _docker("rename", self.target, f"{self.name}-old")
        _docker("rename", self.bystander, self.name)

    def move_back(self) -> None:
        _docker("rename", self.bystander, f"{self.name}-bystander")
        _docker("rename", self.target, self.name)

    def stalls(self) -> bool:
        return self.module.read_memory_pressure_full()[0] >= PRESSURE_LIMIT

    def await_stall(self, over: bool = False) -> None:
        deadline = time.monotonic() + RECOVERY_LIMIT
        while self.stalls() is over:
            assert time.monotonic() < deadline, self.module.read_memory_pressure_full()
            time.sleep(0.1)


def _first_stall(stage: _Stage, watchdog, comes_back: bool) -> None:
    """The name moves in a stall that does not trip, and the host recovers."""
    limit, watchdog.trip_duration_s = watchdog.trip_duration_s, 10 * RECOVERY_LIMIT
    assert watchdog.start(), "cgroup does not expose memory PSI"
    assert stage.asked.wait(STARTUP_TIMEOUT), "the watchdog did not look for its container"
    stage.move()
    stage.press("+")
    stage.await_stall()
    time.sleep(1)
    if comes_back:
        stage.move_back()
    stage.press("-")
    stage.await_stall(over=True)
    stage.answer.set()
    time.sleep(3)  # Many healthy readings, and time for Docker to be asked again.
    watchdog.trip_duration_s = limit


def _verify_uncertain(
    module, name: str, container_id: str, container: subprocess.Popen, bystander: str, naming: str
) -> None:
    """The second container has the target's name when the pressure comes, as `naming` says.

    Judged by what happens to the two containers. Nothing here looks into the watchdog, so an older
    one can be judged by the same proof.
    """
    _await_ready(container)
    stage = _Stage(module, name, container_id, container, bystander)
    unharmed = _unharmed(container_id, bystander)
    bystander_unharmed = _unharmed(bystander)
    watchdog = module.MemoryPressureWatchdog(
        name, limit_pct=PRESSURE_LIMIT, trip_duration_s=0.5, sample_interval_s=0.1
    )
    with (
        contextlib.ExitStack() as cleanup,
        patch.object(module, "PSI_MEMORY_PATH", str(stage.pressure)),
        patch.object(module.subprocess, "run", stage.run),
    ):
        cleanup.callback(watchdog.stop)
        cleanup.callback(stage.answer.set)
        if naming in ("back", "gone"):
            _first_stall(stage, watchdog, naming == "back")
            unharmed("in health")
            stage.press("+")
        else:
            stage.move()
            stage.press("+")
            stage.await_stall()
            assert watchdog.start(), "cgroup does not expose memory PSI"
        if naming == "unrecorded":
            time.sleep(KILL_BUDGET)
            unharmed("without a record")
            assert stage.stalls(), "no pressure"
            print("unrecorded: nothing stopped")
            return
        with contextlib.suppress(subprocess.TimeoutExpired):
            container.wait(timeout=KILL_BUDGET)
    bystander_unharmed(naming)
    state = json.loads(_docker("inspect", "--format", "{{json .State}}", container_id))
    assert not state["Running"], f"{naming}: the target still runs"
    assert state["ExitCode"] == 128 + signal.SIGKILL and not state["OOMKilled"], state
    print(f"{naming}: the target killed; bystander up")


def _wait_for_kill(module, cgroup: Path, watchdog, container: subprocess.Popen) -> float:
    assert container.stdin is not None
    with patch.object(module, "PSI_MEMORY_PATH", str(cgroup / "memory.pressure")):
        assert watchdog.start(), "cgroup does not expose memory PSI"
        started = time.monotonic()
        try:
            container.stdin.write("+")
            container.stdin.flush()
            container.wait(timeout=KILL_BUDGET)
            elapsed = time.monotonic() - started
            assert elapsed <= KILL_BUDGET, elapsed
            # Docker can report exit before its kill request has returned to the watchdog.
            assert watchdog._thread is not None
            watchdog._thread.join(timeout=KILL_BUDGET - elapsed)
            return elapsed
        except subprocess.TimeoutExpired as exc:
            pressure = module.read_memory_pressure_full()
            raise AssertionError(
                f"cgroup still live after {KILL_BUDGET}s "
                f"(tripped={watchdog.tripped}, killed={watchdog.killed}, PSI={pressure})"
            ) from exc
        finally:
            watchdog.stop()


def _prepare_backing_file() -> Path:
    # A sparse file: reading it fills the page cache with clean pages and never waits for the disk,
    # which on a busy host kept the load below the limit. Dirty pages could OOM before PSI trips.
    backing = Path(os.environ["HOME"]) / "pressure.bin"
    # A new file for each case of `all`: the old one's pages stay cached after its container is gone,
    # and reading them makes no pressure.
    backing.unlink(missing_ok=True)
    with backing.open("wb") as stream:
        stream.truncate(96 * 1024**2)
    backing.chmod(0o444)
    return backing


def _state(container_id: str) -> tuple:
    state, restarts = json.loads(
        _docker("inspect", "--format", "[{{json .State}}, {{.RestartCount}}]", container_id)
    )
    return state["Running"], state["StartedAt"], restarts


def _verify_stays_down(target: str, bystander: str, before: tuple) -> None:
    killed = _state(target)
    assert not killed[0], killed
    deadline = time.monotonic() + STAY_DOWN_S
    while time.monotonic() < deadline:
        assert _state(target) == killed, (killed, _state(target))
        assert _state(bystander) == before, (before, _state(bystander))
        time.sleep(1)
    policy = _docker("inspect", "--format", "{{.HostConfig.RestartPolicy.Name}}", target)
    print(f"down for {STAY_DOWN_S}s, restarts={killed[2]}, policy now={policy}; bystander up")


UNCERTAIN = ("back", "gone", "pressed", "unrecorded")
CASES = (
    ("socket", "no", "known"),
    ("socket", "unless-stopped", "known"),
    ("socket", "no", "moved"),
    *(("socket", "no", naming) for naming in UNCERTAIN),
    ("direct", "unless-stopped", "known"),
    ("direct", "no", "moved"),
)


def _over(*_: object) -> None:
    raise TimeoutError("the proof was ended: a signal, or it took too long")


def _run(module, direct: bool, restart: str, naming: str = "known") -> None:
    name = f"psi-watchdog-box-{uuid.uuid4().hex}"
    # As `server start` does it. Its folder, spelt out, so that an older watchdog can be judged too.
    records = Path(os.environ["HOME"]) / ".local/state/ragon/containers"
    records.mkdir(mode=0o700, parents=True, exist_ok=True)
    record, beside = records / f"{name}.cid", records / f"{name}-bystander.cid"
    backing = _prepare_backing_file()
    bystander = _docker(
        "run",
        "--rm",  # Docker removes it itself if it cannot start.
        "--detach",
        f"--cidfile={beside}",
        "--pull=never",
        "--name",
        f"{name}-bystander",
        "--network=none",
        "--memory=64m",
        "python:3.12-slim",
        "sleep",
        "600",
    )
    # Whatever fails from here on, our containers are removed, the last one first.
    with contextlib.ExitStack() as cleanup:
        cleanup.callback(_docker, "rm", "-f", bystander)
        before = _state(bystander)
        container_id = _docker(
            "create",
            "--interactive",
            *([] if naming == "unrecorded" else [f"--cidfile={record}"]),
            "--pull=never",
            "--name",
            name,
            "--network=none",
            "--read-only",
            f"--mount=type=bind,src={backing},dst=/pressure.bin,readonly",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            f"--restart={restart}",
            "--pids-limit=16",
            "--cpus=0.5",
            f"--memory={MEMORY_LIMIT}",
            f"--memory-swap={MEMORY_LIMIT}",
            "--user",
            "0:0",
            "python:3.12-slim",
            "python",
            "-u",
            "-c",
            WORKLOAD,
        )
        cleanup.callback(_docker, "rm", "-f", container_id)
        container = cleanup.enter_context(
            subprocess.Popen(
                ["docker", "start", "--attach", "--interactive", container_id],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
        )
        cleanup.callback(container.kill)  # The client; Popen waits for it on the way out.
        assert beside.read_text() == bystander  # After `docker run`, which makes and starts it.
        assert naming == "unrecorded" or record.read_text() == container_id
        if naming in UNCERTAIN:
            _verify_uncertain(module, name, container_id, container, bystander, naming)
        else:
            _verify_kill(module, name, container_id, container, direct, naming)
        assert _state(bystander) == before, (before, _state(bystander))
        if naming in ("moved", "gone", "pressed"):
            log = Path(os.environ["HOME"]) / ".local/state/ragon/psi-trips.log"
            line = f"'{name}' now stands for another container ({bystander}); only {container_id}"
            assert line in log.read_text(), log.read_text()
        if restart != "no":
            _verify_stays_down(container_id, bystander, before)


if __name__ == "__main__":
    if sys.flags.optimize:
        raise SystemExit("Run with Python assertions enabled.")
    if sys.platform != "linux":
        raise SystemExit("Use Linux with cgroup v2.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kill_path", choices=("direct", "socket", "all"))
    parser.add_argument("--restart", choices=("no", "unless-stopped"), default="no")
    parser.add_argument("--name", choices=("known", "moved", *UNCERTAIN), default="known")
    args = parser.parse_args()
    own_path = "direct" if os.getuid() == 0 else "socket"
    if args.kill_path not in ("all", own_path):
        parser.error("direct needs root, socket an ordinary user")
    if args.name in UNCERTAIN and args.kill_path == "direct":
        parser.error(f"{args.name} is about the socket's path")
    cases = ((args.kill_path, args.restart, args.name),)
    if args.kill_path == "all":
        cases = tuple(case for case in CASES if case[0] == own_path)
    # Each ends the case by an error, so that its containers are removed.
    for number in (signal.SIGALRM, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, _over)
    signal.alarm(ALL_LIMIT_S)
    with (
        tempfile.TemporaryDirectory() as home,
        patch.dict(
            os.environ,
            {
                "HOME": home,
                "DOCKER_CONFIG": home,
                "DOCKER_HOST": "unix:///var/run/docker.sock",
                "DOCKER_CONTEXT": "",
            },
        ),
    ):
        if "rootless" in _docker("info", "--format", "{{.SecurityOptions}}"):
            raise SystemExit("Use a rootful Docker.")
        module = _load_watchdog()
        for kill_path, restart, naming in cases:
            print(f"== {kill_path}, --restart {restart}, --name {naming}", flush=True)
            _run(module, direct=kill_path == "direct", restart=restart, naming=naming)
        print(f"passed: {len(cases)} of {len(cases)}")
