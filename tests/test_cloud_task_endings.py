"""How a cloud task ends when something else than the task goes wrong (tracker #1337).

A killed worker, a full disk, a step that floods or hangs, an image that is gone. The gate's records,
the spool, the consumer and the job unit's own entry point are real; podman and git are stand-ins.
"""

import asyncio
import contextlib
import errno
import json
import os
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest
from test_cloud_job_consumer import DIFF, install_fake_units
from test_cloud_node_jobs import create_body, make_tasks
from test_cloud_task_relay import Gate, request
from test_cloud_task_worker import program, started, tools

from dreamference.admin import cloud_actions
from dreamference.admin.runner import AdminRunner
from dreamference.remote import cloud_job_consumer as cjc
from dreamference.remote import cloud_task_check, cloud_task_step
from dreamference.remote import cloud_task_worker as worker
from dreamference.remote.cloud_task_claim import Claim
from dreamference.remote.cloud_task_claims import CLAIMS_DIR, TaskClaims
from dreamference.remote.cloud_task_diffs import KeptDiffs
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_sandbox import Sandbox
from dreamference.remote.cloud_task_space import Space
from dreamference.remote.cloud_task_storage import DISK_FULL, Storage
from dreamference.vllm_server import model_gate_cloud as mgc

__all__ = ["started", "tools"]  # the fixtures
pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="the worker runs on Linux"
)
ROOT = Path(__file__).resolve().parents[1]
MIB = 1 << 20
# A podman that keeps a file per container. Its `run` answers the steps of a task, and hangs in the
# one named in the file `hang`, as a container does that outlives the program that started it.
PODMAN = """
here={here}
echo "$*" >> $here/said
[ -e $here/down ] && exit 1
case $1 in
image) [ ! -e $here/no-image ]; exit;;
ps) case "$*" in *label=*) want=${{*##*label=}}; grep -lx -- "$want" $here/containers/* 2>/dev/null \
| xargs -r -n 1 basename;; *name=*) want=${{*##*name=^}}; ls $here/containers | grep -x -- "${{want%?}}";;
esac; exit 0;;
rm) [ -e $here/no-rm ] && exit 1; for last; do :; done; rm -f "$here/containers/$last"; exit 0;;
run) ;;
*) exit 0;;
esac
all="$*"; name=; label=
while [ $# -gt 0 ]; do
  case $1 in --name) name=$2;; --label) label=$2;; --label=*) label=${{1#--label=}};; esac; shift
done
echo "$label" > "$here/containers/$name"
hang=$(cat $here/hang 2>/dev/null || echo @no-step@)
case "$all" in
*"$hang"*) echo $$ > $here/pid; exec sleep 120;;
*"sh -s"*) cat >/dev/null; [ ! -e "$here/setup-out" ] || cat "$here/setup-out";;
*"ragon exec"*) cat >/dev/null; [ ! -e "$here/exec-out" ] || cat "$here/exec-out";;
*rev-parse*) echo {commit};;
*" diff "*) cat $here/diff;;
*) cat > /dev/null;;
esac
[ -e $here/stays ] || rm -f "$here/containers/$name"
"""


class Primary:
    """A primary with one task for its own runner, up to the claim."""

    def __init__(self, folder, bin_dir, monkeypatch):
        self.folder, self.spaces = folder, folder / "spaces"
        self.units = install_fake_units(monkeypatch, folder)
        (folder / "containers").mkdir()
        (folder / "diff").write_text(DIFF)
        program(bin_dir, "podman", PODMAN.format(here=folder, commit="a" * 40))
        program(bin_dir, "git", "exit 0")
        monkeypatch.setattr(worker, "RUNTIMES", ("podman",))
        self.tasks, self.state = make_tasks(folder, time.time)
        self.state.chmod(0o700)
        (self.state / mgc.CLOUD_FILE).write_text('{"enabled": true, "host": "linux"}')
        self.consumer = cjc.CloudJobConsumer(
            self.state, jobs_root=self.spaces, admin_bin="/bin/true"
        )

    def send(self):
        """Create a task as a user does, and hand it to the spool as the gate does."""
        env = self.tasks.add_environment("acme", "https://example.invalid/acme/repo.git", "make")
        _, made = self.tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))

        async def place(_user):
            return mgc.LOCAL_NODE

        async def launch(_node, job):
            return self.tasks.spool(job)

        assert asyncio.run(self.tasks.dispatch("alice", made["id"], place, launch))
        return made["id"]

    def record(self, task_id):
        """The gate's record, after it took what the runner left for it."""
        self.tasks.take_local_reports({mgc.LOCAL_NODE})
        return self.tasks.load()["tasks"][task_id]

    def containers(self):
        return sorted(path.name for path in (self.folder / "containers").iterdir())

    def files(self):
        """Every file of the task that is left, by name."""
        folders = [self.spaces, *self.state.glob("cloud-*")]
        return [str(p) for folder in folders for p in folder.rglob("*") if p.is_file()]


@pytest.fixture
def primary(tmp_path, tools, monkeypatch):
    made = Primary(tmp_path, tools, monkeypatch)
    yield made
    with contextlib.suppress(OSError, ValueError):
        os.kill(int((tmp_path / "pid").read_text()), signal.SIGKILL)


def wait_for(ready, seconds=30.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if ready():
            return
        time.sleep(0.05)
    raise AssertionError("it did not happen in time")


# -- 1: the worker dies --------------------------------------------------------------------------


def test_a_killed_workers_task_is_cleared_and_settled_by_the_next_pass(primary):
    (primary.folder / "hang").write_text("sh -s")
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    code = (
        "import sys; from dreamference.remote import cloud_task_worker as w; "
        "w.RUNTIMES = ('podman',); from dreamference.admin.runner import AdminRunner; "
        "AdminRunner.execute_job(sys.argv[1])"
    )
    unit = subprocess.Popen([sys.executable, "-c", code, primary.units.pop()], cwd=ROOT)
    try:
        wait_for((primary.folder / "pid").exists)
        # A pass while the worker lives leaves its task alone.
        primary.consumer.tick()
        assert primary.containers() == [f"ragon-task-{task_id}"]
        assert (primary.spaces / task_id / "work").is_dir()
        assert primary.record(task_id)["status"] == "in_progress"
    finally:
        unit.kill()
        unit.wait()
    primary.consumer.tick()
    assert primary.containers() == []
    assert list(primary.spaces.iterdir()) == []
    ended = primary.record(task_id)
    assert ended["status"] == "failed" and "stopped before it finished" in ended["error"]
    primary.consumer.tick()
    # `.seen` is the spool's own mark that this task was handed over once.
    assert [n for n in primary.files() if task_id in n and not n.endswith(mgc.SEEN)] == []


def test_a_unit_that_has_not_started_yet_is_not_taken_for_dead(primary):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    primary.consumer.tick()  # the unit still waits for its turn
    assert len(TaskClaims(primary.state).all()) == 1
    assert AdminRunner.execute_job(primary.units.pop()) == 0
    ended = primary.record(task_id)
    assert (ended["status"], ended["diff"]) == ("completed", DIFF)


def test_a_container_that_cannot_be_ended_yet_keeps_the_claim_and_the_folders(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    cjc._take_job(primary.state, task_id)
    # The unit ended without a word, as after a power cut, and the runtime does not answer.
    monkeypatch.setattr(cjc.JobRecords, "status", classmethod(lambda _cls, _job: None))
    assert Isolation(str(primary.spaces), lambda _n: True, lambda _n: None).create(task_id)
    (primary.folder / "containers" / f"ragon-task-{task_id}").write_text(f"ragon.task={task_id}")
    (primary.folder / "down").touch()
    primary.consumer.tick()
    assert primary.record(task_id)["status"] == "failed"  # the user does not wait for it
    assert (primary.spaces / task_id).is_dir() and len(TaskClaims(primary.state).all()) == 1
    (primary.folder / "down").unlink()
    primary.consumer.tick()
    assert primary.containers() == [] and not (primary.spaces / task_id).exists()
    assert TaskClaims(primary.state).all() == []


def test_a_container_that_could_not_be_removed_keeps_the_claim_past_the_next_pass(primary):
    """The worker itself finished: its report is out, and its container may still write."""
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    for mark in ("stays", "no-rm"):
        (primary.folder / mark).touch()
    assert AdminRunner.execute_job(primary.units.pop()) == 0
    for _ in range(2):  # right after the worker, and after the next pass
        assert primary.containers() == [f"ragon-task-{task_id}"]
        assert (primary.spaces / task_id / "work").is_dir()
        assert [claim.task_id for claim in TaskClaims(primary.state).all()] == [task_id]
        ended = primary.record(task_id)
        assert (ended["status"], ended["diff"]) == ("completed", DIFF)
        primary.consumer.tick()
    (primary.folder / "no-rm").unlink()
    primary.consumer.tick()
    assert primary.containers() == [] and not (primary.spaces / task_id).exists()
    assert TaskClaims(primary.state).all() == []
    assert primary.record(task_id)["diff"] == DIFF


def test_a_relay_folder_stays_until_its_container_is_confirmed_gone(primary):
    """A container that may still run has the folder mounted; its way out ends at once."""
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    for mark in ("stays", "no-rm"):
        (primary.folder / mark).touch()
    assert AdminRunner.execute_job(primary.units.pop()) == 0
    for _ in range(2):  # right after the worker, and after the next pass
        relays = list(primary.spaces.glob(f".relay-ragon-task-{task_id}.*"))
        assert len(relays) == 1, "the relay's folder went before its container"
        with pytest.raises(ConnectionRefusedError):
            send_unix(relays[0] / worker.SOCKET_NAME, b"x")
        primary.consumer.tick()
    (primary.folder / "no-rm").unlink()
    primary.consumer.tick()
    assert primary.containers() == [] and list(primary.spaces.iterdir()) == []


def test_a_runtime_that_is_missing_confirms_nothing(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    cjc._take_job(primary.state, task_id)
    monkeypatch.setattr(cjc.JobRecords, "status", classmethod(lambda _cls, _job: None))
    assert Isolation(str(primary.spaces), lambda _n: True, lambda _n: None).create(task_id)
    (primary.folder / "containers" / f"ragon-task-{task_id}").write_text(f"ragon.task={task_id}\n")
    with monkeypatch.context() as patch:
        patch.setenv("PATH", str(primary.folder / "nothing"))
        for _ in range(2):
            primary.consumer.tick()
            assert (primary.spaces / task_id / "work").is_dir()
            assert len(TaskClaims(primary.state).all()) == 1
    primary.consumer.tick()
    assert primary.containers() == [] and not (primary.spaces / task_id).exists()
    assert TaskClaims(primary.state).all() == []


def test_a_task_runs_only_in_the_runtime_it_was_claimed_with(tools, tmp_path):
    program(tools, "podman", "exit 1")
    program(tools, "docker", "exit 0")
    assert worker.TaskWorker(("127.0.0.1", 1), tmp_path).start()
    assert not worker.TaskWorker(("127.0.0.1", 1), tmp_path, "podman").start()


def test_a_dead_workers_finished_report_is_not_replaced(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    (claim,) = TaskClaims(primary.state).all()
    report = {"status": "completed", "turns": [], "diff": DIFF, "error": None}
    assert cjc.persist_report(primary.state, task_id, claim.secret, report)
    monkeypatch.setattr(cjc.JobRecords, "status", classmethod(lambda _cls, _job: None))
    primary.consumer.tick()
    ended = primary.record(task_id)
    assert (ended["status"], ended["diff"]) == ("completed", DIFF)
    assert TaskClaims(primary.state).all() == []


def test_a_claim_is_private_without_the_token_and_a_broken_one_is_dropped(tmp_path):
    claims = TaskClaims(tmp_path)
    claims.write(Claim("task_a", "0" * 16, "s" * 32, "podman"))
    path = tmp_path / CLAIMS_DIR / "task_a.json"
    assert path.stat().st_mode & 0o777 == 0o600 and path.parent.stat().st_mode & 0o777 == 0o700
    assert set(json.loads(path.read_text())) == {"task_id", "job_id", "secret", "runtime"}
    for name, text in (("task_b", "{"), ("task_c", path.read_text()), ("task_d", '{"a": 1}')):
        (path.parent / f"{name}.json").write_text(text)
    assert [claim.task_id for claim in claims.all()] == ["task_a"]
    assert {p.name for p in path.parent.iterdir()} == {"task_a.json", ".task_a.reserve"}
    claims.drop("task_a")
    assert not [p for p in tmp_path.rglob("*") if p.is_file()]


# -- 2: the token --------------------------------------------------------------------------------


def send_unix(path, raw):
    """One request to the relay's own socket, named through its folder: the path may be long."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as one:
        one.settimeout(10)
        handle = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            one.connect(f"/proc/self/fd/{handle}/{path.name}")
        finally:
            os.close(handle)
        one.sendall(raw)
        data = b""
        while chunk := one.recv(65536):
            data += chunk
        return data


def test_the_real_token_is_nowhere_in_the_container_and_the_relay_puts_it_in(tmp_path, started):
    token = mgc.MODEL_TOKEN_PREFIX + "a" * 43
    root = tmp_path / "task"
    for name in ("work", "home"):
        (root / name).mkdir(parents=True)
    space = Space("task_a", root, root / "work", root / "home", "ragon-task-task_a")
    sandbox = Sandbox("linux", worker=started)
    sandbox.prepare(token)
    mounted = [p for folder in (root, started.relay_folder) for p in folder.rglob("*")]
    assert [str(p) for p in mounted if p.is_file() and token in p.read_text()] == []
    assert token not in json.dumps([sandbox.wrap(space, ["true"]), sandbox.environment(space)])
    gate = Gate()
    started.relay.gate = gate.address
    call = request("POST /v1/responses HTTP/1.1")
    with contextlib.closing(gate.server):
        assert send_unix(started.relay_folder / worker.SOCKET_NAME, call).endswith(b"ok")
    ((lines, _),) = gate.seen
    assert f"authorization: Bearer {token}" in lines


# -- 3: a full disk ------------------------------------------------------------------------------


def test_a_finished_diff_is_kept_until_its_report_is_stored(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    monkeypatch.setattr(cjc, "HANDOVER_RETRY_S", 0.0, raising=False)
    stored, kept = cjc.persist_report, []

    def full_at_first(*given, **named):
        kept.append((primary.spaces / task_id / "work").is_dir())
        return len(kept) > 4 and stored(*given, **named)

    monkeypatch.setattr(cjc, "persist_report", full_at_first)
    assert AdminRunner.execute_job(primary.units.pop()) == 0
    assert len(kept) > 4 and all(kept)
    ended = primary.record(task_id)
    assert (ended["status"], ended["diff"]) == ("completed", DIFF)
    assert not (primary.spaces / task_id).exists()


@pytest.mark.parametrize("blocked_write", [False, True])
def test_a_finished_diff_survives_the_members_storage_limit(primary, monkeypatch, blocked_write):
    store = primary.state / mgc.STORE_DIR
    store.mkdir(mode=0o700)
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    other = primary.send()
    state = primary.tasks.load()
    occupied = sum(len(json.dumps(task)) for task in state["tasks"].values())
    monkeypatch.setattr(mgc, "USER_LIMIT", occupied + 1024)
    diff = DIFF + "+" + "x" * 4096 + "\n"
    (primary.folder / "diff").write_text(diff)

    folder = store / "cloud-diffs"
    kept = folder / f"{task_id}.diff"
    if blocked_write:
        folder.touch()
    assert AdminRunner.execute_job(primary.units.pop()) == 0
    if blocked_write:
        assert primary.record(task_id)["status"] == mgc.RUNNING
        assert (store / cjc.REPORTS_DIR / f"{task_id}.json").is_file()
        folder.unlink()

    ended = primary.record(task_id)
    assert ended["status"] == "completed"
    assert f"{mgc.STORE_DIR}/cloud-diffs/{task_id}.diff" in ended["error"]
    assert kept.read_text() == diff and kept.stat().st_mode & 0o777 == 0o600
    assert not (store / cjc.REPORTS_DIR / f"{task_id}.json").exists()
    assert primary.record(other)["status"] == mgc.RUNNING
    primary.consumer.clock = lambda: time.time() + cjc.REPORT_KEEP_S + 60
    primary.consumer.tick()
    assert not kept.exists()


def no_room(monkeypatch):
    """A disk on which no file can be made any more, in the folders of the gate."""
    real = os.open

    def refuse(path, flags, *given, **named):
        if flags & os.O_CREAT and "dir_fd" in named and "lock" not in str(path):
            raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))
        return real(path, flags, *given, **named)

    monkeypatch.setattr(os, "open", refuse)


def test_a_result_goes_into_the_room_its_claim_kept_when_the_disk_is_full(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    with monkeypatch.context() as patch:
        no_room(patch)
        assert AdminRunner.execute_job(primary.units.pop()) == 0
    held = primary.state / cjc.REPORTS_DIR / f"{task_id}.json"
    assert json.loads(held.read_text())["report"]["diff"] == DIFF
    assert not (primary.spaces / task_id).exists()
    primary.consumer.tick()
    assert primary.record(task_id)["diff"] == DIFF


def test_a_result_that_waits_for_room_is_taken_after_the_tasks_time(primary):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1  # one that still waits for a place has a day
    cjc._take_job(primary.state, task_id)
    path = primary.state / cjc.REPORTS_DIR / f"{task_id}.json"
    path.write_text("{}")
    primary.tasks.clock = lambda: time.time() + 2 * mgc.JOB_LIMIT_S
    state = primary.tasks.load()
    primary.tasks.expire(state)
    assert state["tasks"][task_id]["status"] == "in_progress"
    path.unlink()
    primary.tasks.expire(state)
    assert state["tasks"][task_id]["status"] == "failed"


def test_a_result_nobody_could_store_is_kept_and_stored_by_a_later_pass(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "HANDOVER_LIMIT_S", 0.0)
        patch.setattr(cjc, "persist_report", lambda *_a, **_k: False)
        assert AdminRunner.execute_job(primary.units.pop()) == 1
        for _ in range(3):  # right after the worker, and after passes that cannot store it either
            assert (primary.spaces / task_id / "work").is_dir() and primary.containers() == []
            assert len(TaskClaims(primary.state).all()) == 1
            assert primary.record(task_id)["status"] == "in_progress"
            primary.consumer.tick()
        # The gate does not end it for its time either: the result is there.
        state = primary.tasks.load()
        with monkeypatch.context() as later:
            later.setattr(primary.tasks, "clock", lambda: time.time() + 2 * mgc.JOB_LIMIT_S)
            primary.tasks.expire(state)
        assert state["tasks"][task_id]["status"] == "in_progress"
    primary.consumer.tick()
    ended = primary.record(task_id)
    assert (ended["status"], ended["diff"], ended["error"]) == ("completed", DIFF, None)
    assert not (primary.spaces / task_id).exists() and TaskClaims(primary.state).all() == []


def test_a_result_that_waits_longer_than_reports_are_kept_is_still_stored(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "HANDOVER_LIMIT_S", 0.0)
        patch.setattr(cjc, "persist_report", lambda *_a, **_k: False)
        assert AdminRunner.execute_job(primary.units.pop()) == 1
        late = time.time() + cjc.REPORT_KEEP_S + 60
        primary.consumer.clock = primary.tasks.clock = lambda: late
        primary.consumer.tick()
        assert (primary.spaces / task_id / "work").is_dir()
    primary.consumer.tick()  # stored
    primary.consumer.tick()  # and not dropped as old before the gate has taken it
    assert primary.record(task_id)["diff"] == DIFF
    assert not (primary.spaces / task_id).exists()


def test_a_worker_killed_while_it_waits_for_room_loses_no_result(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1

    class Killed(BaseException):
        pass

    real, wait = time.sleep, 7.25

    def kill(seconds):  # `subprocess` sleeps too, before there is a result
        if seconds == wait:
            raise Killed
        real(seconds)

    with monkeypatch.context() as patch:
        patch.setattr(cjc, "persist_report", lambda *_a, **_k: False)
        patch.setattr(cjc, "HANDOVER_RETRY_S", wait)
        patch.setattr(cjc.time, "sleep", kill)
        with pytest.raises(Killed):
            AdminRunner.execute_job(primary.units.pop())
    monkeypatch.setattr(cjc.JobRecords, "status", classmethod(lambda _cls, _job: None))
    primary.consumer.tick()
    ended = primary.record(task_id)
    assert (ended["status"], ended["diff"]) == ("completed", DIFF)


def unreadable(patch, name, how):
    """A disk that cannot open, or cannot read, the files whose path ends in `name`."""
    real = os.open

    def fail(path, flags, *given, **named):
        if str(path).endswith(name) and not flags & (os.O_WRONLY | os.O_RDWR):
            if how == "open":
                raise OSError(errno.EIO, os.strerror(errno.EIO))
            flags |= os.O_WRONLY  # it opens, and every read of it fails
        return real(path, flags, *given, **named)

    patch.setattr(os, "open", fail)


@pytest.mark.parametrize("how", ["open", "read"])
@pytest.mark.parametrize("name", [".result", ".json"])
def test_a_held_result_or_its_claim_that_cannot_be_read_once_is_not_given_up(
    primary, monkeypatch, name, how
):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "HANDOVER_LIMIT_S", 0.0)
        patch.setattr(cjc, "persist_report", lambda *_a, **_k: False)
        assert AdminRunner.execute_job(primary.units.pop()) == 1
    held = primary.state / CLAIMS_DIR / f"{task_id}.result"
    before = held.read_bytes()
    with monkeypatch.context() as patch:
        unreadable(patch, task_id + name, how)
        primary.consumer.tick()
    assert held.is_file() and held.read_bytes() == before, "the held result was given up"
    assert (primary.spaces / task_id / "work").is_dir()
    assert len(TaskClaims(primary.state).all()) == 1
    assert primary.record(task_id)["status"] == "in_progress"
    primary.consumer.tick()
    ended = primary.record(task_id)
    assert (ended["status"], ended["diff"], ended["error"]) == ("completed", DIFF, None)
    assert not (primary.spaces / task_id).exists() and TaskClaims(primary.state).all() == []


@pytest.mark.parametrize("how", ["open", "read"])
def test_a_stored_report_that_cannot_be_read_once_is_kept(primary, monkeypatch, how):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    assert AdminRunner.execute_job(primary.units.pop()) == 0
    with monkeypatch.context() as patch:
        unreadable(patch, f"{task_id}.json", how)
        primary.consumer.tick()
    assert (primary.state / cjc.REPORTS_DIR / f"{task_id}.json").is_file()
    assert primary.record(task_id)["diff"] == DIFF


def test_a_result_that_could_not_even_be_written_keeps_its_checkout(primary, monkeypatch):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "HANDOVER_LIMIT_S", 0.0)
        patch.setattr(cjc, "persist_report", lambda *_a, **_k: False)
        patch.setattr(TaskClaims, "hold", lambda *_a: False)
        assert AdminRunner.execute_job(primary.units.pop()) == 1
        primary.consumer.tick()
        assert primary.record(task_id)["status"] == "in_progress"  # nothing could be reported
    for _ in range(2):
        primary.consumer.tick()
        ended = primary.record(task_id)
        assert ended["status"] == "failed" and f"spaces/{task_id}." in ended["error"]
        assert (primary.spaces / task_id / "work").is_dir()
    primary.consumer.clock = lambda: time.time() + cjc.REPORT_KEEP_S + 60
    primary.consumer.tick()
    assert not (primary.spaces / task_id).exists() and TaskClaims(primary.state).all() == []


# Within the limit for a diff, and six times as long in the report's JSON.
LONG_DIFF = "\x01" * (3 * MIB)


def test_a_diff_too_large_for_its_report_is_kept_as_a_file_and_the_unit_says_failed(primary):
    task_id = primary.send()
    (primary.folder / "diff").write_text(LONG_DIFF)
    assert primary.consumer.tick()["started"] == 1
    assert AdminRunner.execute_job(primary.units.pop()) == 1
    kept = primary.state / "cloud-diffs" / f"{task_id}.diff"
    for _ in range(2):  # right after the worker, and after the next pass
        ended = primary.record(task_id)
        assert ended["status"] == "failed" and f"cloud-diffs/{task_id}.diff" in ended["error"]
        assert kept.read_text() == LONG_DIFF and kept.stat().st_mode & 0o777 == 0o600
        primary.consumer.tick()
    assert not (primary.spaces / task_id).exists() and TaskClaims(primary.state).all() == []
    primary.consumer.clock = lambda: time.time() + cjc.REPORT_KEEP_S + 60
    primary.consumer.tick()
    assert not kept.exists()


DAY_S = 86400.0


def test_a_large_diff_outlives_a_late_hand_over_and_stays_seven_days_from_then(
    primary, monkeypatch
):
    task_id = primary.send()
    (primary.folder / "diff").write_text(LONG_DIFF)
    assert primary.consumer.tick()["started"] == 1
    began, days = time.time(), [0.0]
    primary.consumer.clock = primary.tasks.clock = lambda: began + days[0] * DAY_S
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "HANDOVER_LIMIT_S", 0.0)
        patch.setattr(cjc, "persist_report", lambda *_a, **_k: False)
        assert AdminRunner.execute_job(primary.units.pop()) == 1
        days[0] = 8.0
        primary.consumer.tick()
    kept = primary.state / "cloud-diffs" / f"{task_id}.diff"
    assert kept.is_file(), "the diff went before the user was told of it"
    primary.consumer.tick()  # stored, for the gate to take
    days[0] = 9.0
    ended = primary.record(task_id)  # now the user can see it
    assert ended["status"] == "failed" and f"cloud-diffs/{task_id}.diff" in ended["error"]
    days[0] = 15.9
    primary.consumer.tick()
    assert kept.read_text() == LONG_DIFF
    days[0] = 16.1
    primary.consumer.tick()
    assert not kept.exists()


@pytest.mark.parametrize("taken_by", ["gate", "another primary"])
def test_a_large_diff_stays_when_its_report_is_taken_after_the_machine_was_off(primary, taken_by):
    """No pass ran while the report waited, and none before it was taken."""
    task_id = primary.send()
    (primary.folder / "diff").write_text(LONG_DIFF)
    assert primary.consumer.tick()["started"] == 1
    assert AdminRunner.execute_job(primary.units.pop()) == 1
    began, days = time.time(), [6.9]
    primary.consumer.clock = primary.tasks.clock = lambda: began + days[0] * DAY_S
    if taken_by == "gate":
        assert primary.record(task_id)["status"] == "failed"
    else:
        primary.consumer.sender = lambda *_given: 200
        primary.consumer.tick()
        assert not (primary.state / cjc.REPORTS_DIR / f"{task_id}.json").exists()
    kept = primary.state / "cloud-diffs" / f"{task_id}.diff"
    for days[0] in (7.1, 13.8):
        primary.consumer.tick()
        assert kept.is_file(), "the diff went before its seven days"
    days[0] = 14.0
    primary.consumer.tick()
    assert not kept.exists()


@pytest.mark.parametrize("seen", [False, True])
def test_a_large_diff_stays_seven_days_when_its_task_leaves_the_history(primary, monkeypatch, seen):
    """A full history drops the oldest ended task, with it the time at which its user was told."""
    task_id = primary.send()
    (primary.folder / "diff").write_text(LONG_DIFF)
    assert primary.consumer.tick()["started"] == 1
    assert AdminRunner.execute_job(primary.units.pop()) == 1
    began, days = time.time(), [6.9]
    primary.consumer.clock = primary.tasks.clock = lambda: began + days[0] * DAY_S
    assert primary.record(task_id)["status"] == "failed"
    if seen:  # a pass saw the ended task while the history still had it
        days[0] = 6.95
        primary.consumer.tick()
    monkeypatch.setattr(mgc, "TASKS_PER_USER", 1)
    primary.send()
    assert task_id not in primary.tasks.load()["tasks"]
    kept = primary.state / "cloud-diffs" / f"{task_id}.diff"
    for days[0] in (7.1, 13.8):
        primary.consumer.tick()
        assert kept.is_file(), "the diff went with its task's place in the history"
    # From the time the user was told, or from the first pass after it when that time is gone.
    days[0] = 14.0
    primary.consumer.tick()
    assert kept.exists() is not seen
    days[0] = 14.2
    primary.consumer.tick()
    assert list(kept.parent.iterdir()) == []


def test_a_large_diff_starts_its_seven_days_again_when_its_report_waits_after_all(tmp_path):
    """On a node whose tasks another primary holds, a pass can come before the report is stored."""
    kept = KeptDiffs(tmp_path)
    assert kept.keep("task_a", DIFF)
    began = time.time()
    file = kept.folder / "task_a.diff"
    for day, waits in ((0.0, False), (8.0, True), (14.0, False), (15.1, False), (20.9, False)):
        kept.prune(began + day * DAY_S, cjc.REPORT_KEEP_S, lambda _task, waits=waits: waits)
        assert file.is_file(), f"the diff went on day {day}"
    kept.prune(began + 21.1 * DAY_S, cjc.REPORT_KEEP_S, lambda _task: False)
    assert list(kept.folder.iterdir()) == []


def test_a_large_diff_that_cannot_be_kept_as_a_file_keeps_its_checkout(primary, monkeypatch):
    task_id = primary.send()
    (primary.folder / "diff").write_text(LONG_DIFF)
    assert primary.consumer.tick()["started"] == 1
    monkeypatch.setattr(cjc, "HANDOVER_LIMIT_S", 0.0)
    (primary.state / "cloud-diffs").write_text("no folder")
    assert AdminRunner.execute_job(primary.units.pop()) == 1
    for _ in range(2):
        primary.consumer.tick()
        assert (primary.spaces / task_id / "work").is_dir()
        assert f"spaces/{task_id}." in primary.record(task_id)["error"]


def test_a_task_is_refused_in_plain_words_when_there_is_no_room_to_claim_it(primary, monkeypatch):
    task_id = primary.send()

    def full(*_given):
        raise OSError(errno.ENOSPC, "x")

    monkeypatch.setattr(os, "posix_fallocate", full)
    assert primary.consumer.tick()["started"] == 0
    assert primary.record(task_id)["error"] == DISK_FULL
    assert primary.units == [] and TaskClaims(primary.state).all() == []


@pytest.mark.parametrize("step", ["clone", "setup"])
def test_a_disk_that_fills_during_the_task_is_named(primary, tools, monkeypatch, step):
    if step == "clone":
        program(tools, "git", "echo 'fatal: write error: No space left on device' >&2; exit 128")
    else:
        monkeypatch.setattr(Storage, "full_at", staticmethod(lambda _folder: True))
        program(tools, "podman", f"case $1 in run) exit 1;; esac; exit 0 # {primary.folder}")
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    assert AdminRunner.execute_job(primary.units.pop()) == 1
    assert primary.record(task_id)["error"] == DISK_FULL


def test_the_check_says_that_the_disk_is_full_instead_of_failing(primary, monkeypatch):
    def full(*_given, **_named):
        raise OSError(errno.ENOSPC, "x")

    monkeypatch.setattr(cloud_task_check.tempfile, "mkdtemp", full)
    (said,) = cloud_task_check.problems(primary.state)
    assert said == f"The disk that holds {primary.state} is full. Make room on it."


# -- 4: the switch is off; two checks at once ----------------------------------------------------


def test_status_with_the_switch_off_starts_nothing_and_each_check_has_its_own_container(primary):
    said = primary.folder / "said"
    (primary.state / mgc.CLOUD_FILE).write_text('{"enabled": false}')
    code, document = cloud_actions.cloud_status(primary.state)
    assert code == 0 and document["enabled"] is False
    assert not said.exists()
    # Nothing was asked, so it does not say that nothing is missing.
    assert document["missing"] is None
    (primary.state / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    for _ in range(2):
        assert cloud_actions.cloud_status(primary.state)[1]["missing"] == []
    runs = [line.split() for line in said.read_text().splitlines() if line.startswith("run ")]
    names = [words[words.index("--name") + 1] for words in runs]
    assert len(names) == len(set(names)) == 2
    ends = [line.split()[-1] for line in said.read_text().splitlines() if line.startswith("rm ")]
    assert ends == names


# -- 5: output without an end --------------------------------------------------------------------


@pytest.mark.parametrize("stream", ["", ">&2"])
def test_a_step_that_floods_a_stream_is_ended_while_it_is_read(tmp_path, stream):
    # 96 MB, then a mark: a reader that takes it all lets the step reach the mark.
    script = f"head -c {96 * MIB} /dev/zero {stream}; touch reached; sleep 30"
    began = time.monotonic()
    done = cjc.subprocess_step(
        ["sh", "-c", script], cwd=tmp_path, env=dict(os.environ), stdin="", timeout=20.0
    )
    assert done.code != 0 and not (tmp_path / "reached").exists()
    assert len(done.out) + len(done.err) < 32 * MIB and time.monotonic() - began < 15


@pytest.mark.xfail(strict=True, reason="bug #6210: display output replaces the process exit code")
@pytest.mark.parametrize("step", ["setup", "exec"])
def test_non_utf8_stdout_in_setup_or_exec_does_not_fail_zero_exit_step(primary, step):
    (primary.folder / f"{step}-out").write_bytes(b"finished \xff\n")
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1

    code = AdminRunner.execute_job(primary.units.pop())
    ended = primary.record(task_id)
    assert (code, ended["status"], ended["diff"], ended["error"]) == (0, "completed", DIFF, None)
    if step == "exec":
        assert ended["turns"][-1] == {"role": "assistant", "text": "finished \ufffd\n"}


@pytest.mark.xfail(strict=True, reason="bug #6210: malformed patch bytes have a generic error")
def test_non_utf8_cloud_diff_reports_its_encoding_error(primary):
    (primary.folder / "diff").write_bytes(DIFF.encode().replace(b"+new\n", b"+new\xff\n"))
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1

    assert AdminRunner.execute_job(primary.units.pop()) == 1
    ended = primary.record(task_id)
    assert ended["status"] == "failed"
    assert ended["error"] == "The diff contains non-UTF-8 bytes."
    assert not ended.get("diff")


def test_a_step_gets_its_input_while_it_writes_and_its_bytes_are_not_changed(tmp_path):
    def step(script, stdin=""):
        return cjc.subprocess_step(
            ["sh", "-c", script], cwd=tmp_path, env=dict(os.environ), stdin=stdin, timeout=20.0
        )

    text = "a line\r\n" * (MIB // 4)
    assert step("cat; cat /dev/null >&2", text).out == text
    assert step("exit 3", text).code == 3  # it did not read its input
    assert step("printf '\\377'").code != 0  # no text: never a diff with other bytes in it
    assert cloud_task_step.OUTPUT_LIMIT >= mgc.DIFF_LIMIT


# -- 6: before the claim; a step that takes too long ---------------------------------------------


def test_a_missing_image_is_said_before_the_task_is_claimed(primary):
    (primary.folder / "no-image").touch()
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 0
    assert primary.units == [] and not primary.spaces.exists()
    ended = primary.record(task_id)
    assert ended["status"] == "failed"
    assert "The task image is not built." in ended["error"]
    assert "ragon-admin cloud image" in ended["error"]


def test_an_image_that_goes_after_the_claim_is_not_put_down_to_the_checkout(primary, tools):
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    said = "Error: localhost/ragon-task-base: image not known"
    program(tools, "podman", f"[ $1 = run ] || exit 0; echo '{said}' >&2; exit 125")
    assert AdminRunner.execute_job(primary.units.pop()) == 1
    assert primary.record(task_id)["error"].startswith("The task's container did not start.")


@pytest.mark.parametrize(
    ("step", "said"), [("sh -s", "The setup script"), ("ragon exec", "The task")]
)
def test_a_step_that_runs_out_of_time_says_so(primary, monkeypatch, step, said):
    (primary.folder / "hang").write_text(step)
    monkeypatch.setattr("dreamference.remote.cloud_node_job.STEP_TIMEOUT_S", 2.0)
    task_id = primary.send()
    assert primary.consumer.tick()["started"] == 1
    assert AdminRunner.execute_job(primary.units.pop()) == 1
    ended = primary.record(task_id)
    assert ended["status"] == "failed"
    assert ended["error"].startswith(f"{said} did not finish within")
    assert primary.containers() == []
