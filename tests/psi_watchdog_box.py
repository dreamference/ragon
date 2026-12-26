"""Run explicitly on a disposable Linux Docker host.

Run `python3 tests/psi_watchdog_box.py direct`, then repeat with `socket`. With
`--restart unless-stopped` the target gets the model server's restart policy, and the proof then
watches for 60 s that it stays down and that a second container beside it is untouched. With
`--name moved` the second container has taken the target's name before the trip.

`socket --name reassigned` takes about three minutes: Docker's first answer is held back, the name goes
to the second container, and neither may be touched while the guard cannot know which one it guards;
once it knows, a second trip kills the target.

Requires cgroup v2 with PSI, local Docker access as an unprivileged user, and the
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
    for _ in range(
        2 * STARTUP_TIMEOUT
    ):  # Healthy samples: one asks for the ID, a later one takes it.
        watchdog._sample(None)
        if watchdog._cgroup_procs is not None:
            break
        time.sleep(0.5)
    assert watchdog._cgroup_procs is not None, "watchdog could not resolve the container cgroup"
    assert watchdog._direct_kill_ok is direct, "unexpected signal permissions"
    assert watchdog._container_id == container_id
    cgroup = Path(watchdog._cgroup_procs).parent
    pids = {int(pid) for pid in (cgroup / "cgroup.procs").read_text().split()}
    assert len(pids) == 2, pids
    assert watchdog._look_up(name) == (container_id, name)
    if naming == "moved":
        _docker("rename", container_id, f"{name}-old")
        _docker("rename", f"{name}-bystander", name)
    assert (cgroup / "memory.max").read_text().strip() == str(MEMORY_LIMIT)

    # Audit without replacing kill or Docker calls. The fast kill path needs no process spawn.
    spawns = []
    signals = set()

    def audit(event, args):
        # The event first: looking for the thread's name raises one of its own.
        if event in ("subprocess.Popen", "os.kill") and current_name() == "psi-watchdog":
            if event == "subprocess.Popen":
                spawns.append((args[1], frozenset(signals)))
            if event == "os.kill" and args[1] == signal.SIGKILL:
                signals.add(args[0])

    sys.addaudithook(audit)
    elapsed = _wait_for_kill(module, cgroup, watchdog, container)
    state = json.loads(_docker("inspect", "--format", "{{json .State}}", container_id))
    assert state["ExitCode"] == 128 + signal.SIGKILL and not state["OOMKilled"], state
    assert watchdog.killed and trips, (
        f"container exited without a successful watchdog trip "
        f"(tripped={watchdog.tripped}, killed={watchdog.killed}, spawns={spawns})"
    )
    assert signals == (pids if direct else set()), signals
    # After direct SIGKILLs, the watchdog may use the CLI to clear the restart policy, more than once.
    assert watchdog._container_id == container_id
    update = ["docker", "update", "--restart=no", container_id]
    allowed_update = (update, frozenset(pids))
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


def _verify_reassigned(
    module, name: str, container_id: str, container: subprocess.Popen, bystander: str
) -> None:
    """The name moves while Docker's answer is out. Judged by what happens to the two containers.

    Nothing here looks into the watchdog, so an older one can be judged by the same proof.
    """
    _await_ready(container)
    bystander_before = _state(bystander)
    asked, answer, answered = threading.Event(), threading.Event(), []
    run = subprocess.run

    def held_back(argv, **kwargs):
        result = run(argv, **kwargs)  # Docker's own answer, from before the name moves.
        if "{{.Id}}" in argv:
            asked.set()
            answer.wait(RECOVERY_LIMIT)
            answered.append(result.stdout.strip())
        return result

    unharmed = _unharmed(container_id, bystander)

    def press(sign):
        container.stdin.write(sign)
        container.stdin.flush()

    cgroup = next(
        path
        for template in module.CGROUP_PROCS_CANDIDATES
        if (path := Path(template.format(id=container_id)).parent).exists()
    )
    watchdog = module.MemoryPressureWatchdog(
        name, limit_pct=0.1, trip_duration_s=0.5, sample_interval_s=0.1
    )
    with (
        patch.object(module, "PSI_MEMORY_PATH", str(cgroup / "memory.pressure")),
        patch.object(module.subprocess, "run", held_back),
    ):
        try:
            assert watchdog.start(), "cgroup does not expose memory PSI"
            assert asked.wait(STARTUP_TIMEOUT), "the watchdog did not look for its container"
            _docker("rename", container_id, f"{name}-old")
            _docker("rename", bystander, name)
            press("+")
            time.sleep(KILL_BUDGET)
            unharmed("while no answer was there")
            assert (module.read_memory_pressure_full() or (0.0,))[0] >= 0.1, "no pressure"
            answer.set()
            time.sleep(KILL_BUDGET / 2)
            unharmed("after an answer that came under pressure")

            _docker("rename", bystander, f"{name}-bystander")
            _docker("rename", container_id, name)
            del answered[:]
            press("-")
            deadline = time.monotonic() + RECOVERY_LIMIT
            while not answered and time.monotonic() < deadline:
                time.sleep(0.1)
            assert answered == [container_id], answered
            time.sleep(1)  # The watchdog takes the answer over with its next healthy reading.
            unharmed("in health")
            press("+")
            container.wait(timeout=KILL_BUDGET)
        finally:
            answer.set()
            watchdog.stop()
    state = json.loads(_docker("inspect", "--format", "{{json .State}}", container_id))
    assert state["ExitCode"] == 128 + signal.SIGKILL and not state["OOMKilled"], state
    assert _state(bystander) == bystander_before, _state(bystander)
    print("reassigned: nothing stopped while uncertain; then the target killed; bystander up")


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


def _run(module, direct: bool, restart: str, naming: str = "known") -> None:
    name = f"psi-watchdog-box-{uuid.uuid4().hex}"
    user = f"{os.getuid()}:{os.getgid()}" if direct else "0:0"
    backing = _prepare_backing_file()
    bystander = _docker(
        "run",
        "--rm",  # Docker removes it itself if it cannot start.
        "--detach",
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
            user,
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
        if naming == "reassigned":
            _verify_reassigned(module, name, container_id, container, bystander)
        else:
            _verify_kill(module, name, container_id, container, direct, naming)
        assert _state(bystander) == before, (before, _state(bystander))
        if naming == "moved":
            log = Path(os.environ["HOME"]) / ".local/state/ragon/psi-trips.log"
            line = f"'{name}' now stands for another container ({bystander}); only {container_id}"
            assert line in log.read_text(), log.read_text()
        if restart != "no":
            _verify_stays_down(container_id, bystander, before)


if __name__ == "__main__":
    if sys.flags.optimize:
        raise SystemExit("Run with Python assertions enabled.")
    if sys.platform != "linux" or os.getuid() == 0:
        raise SystemExit("Use unprivileged Linux with cgroup v2.")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kill_path", choices=("direct", "socket"))
    parser.add_argument("--restart", choices=("no", "unless-stopped"), default="no")
    parser.add_argument("--name", choices=("known", "moved", "reassigned"), default="known")
    args = parser.parse_args()
    if args.name == "reassigned" and args.kill_path == "direct":
        parser.error("reassigned is about the socket's path")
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
        module = _load_watchdog()
        _run(module, direct=args.kill_path == "direct", restart=args.restart, naming=args.name)
