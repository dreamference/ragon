"""How a cloud task ends when something else than the task goes wrong (tracker #1337).

A killed worker, a full disk, a step that floods or hangs, an image that is gone. The gate's records,
the spool, the consumer and the job unit's own entry point are real; podman and git are stand-ins.
"""

import asyncio
import contextlib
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
from dreamference.remote import cloud_task_worker as worker
from dreamference.remote.cloud_task_sandbox import Sandbox
from dreamference.remote.cloud_task_space import Space
from dreamference.vllm_server import model_gate_cloud as mgc

__all__ = ["started", "tools"]  # the fixtures
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the worker runs on Linux")
ROOT = Path(__file__).resolve().parents[1]
MIB = 1 << 20
# A podman that keeps a file per container. Its `run` answers the steps of a task, and hangs in the
# one named in the file `hang`, as a container does that outlives the program that started it.
PODMAN = """
here={here}
echo "$*" >> $here/said
case $1 in
image) [ ! -e $here/no-image ]; exit;;
ps) case "$*" in *label=*) want=${{*##*label=}}; grep -lx -- "$want" $here/containers/* 2>/dev/null \
| xargs -r -n 1 basename;; esac; exit 0;;
rm) for last; do :; done; rm -f "$here/containers/$last"; exit 0;;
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
*rev-parse*) echo {commit};;
*" diff "*) cat $here/diff;;
*) cat > /dev/null;;
esac
rm -f "$here/containers/$name"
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
    sandbox.prepare(space, token)
    mounted = [p for folder in (root, started.relay_folder) for p in folder.rglob("*")]
    assert [str(p) for p in mounted if p.is_file() and token in p.read_text()] == []
    assert token not in json.dumps([sandbox.wrap(space, ["true"]), sandbox.environment(space)])
    given = json.loads((space.home / ".ragon" / "auth.json").read_text())["OPENAI_API_KEY"]
    gate = Gate()
    started.relay.gate = gate.address
    call = request("POST /v1/responses HTTP/1.1", f"Authorization: Bearer {given}")
    with contextlib.closing(gate.server):
        assert send_unix(started.relay_folder / worker.SOCKET_NAME, call).endswith(b"ok")
    ((lines, _),) = gate.seen
    assert f"authorization: Bearer {token}" in lines and given not in "\n".join(lines)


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
