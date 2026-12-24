"""Unit and two-gate integration tests for `cloud_job_consumer` and S24/S25 expiry (row 3)."""

import asyncio
import json
import os
import stat
import subprocess
import sys
from pathlib import Path

import pytest
from test_cloud_gate_routes import REPO, create_task, run, turn_on, user_call
from test_model_gate_placement import ALICE, cluster
from test_model_gate_session_ws import body, status

from dreamference.admin.jobs import SECRET_PLACEHOLDER, AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.node.agent_runs.primary_runs import PrimaryRuns
from dreamference.remote import cloud_job_consumer as cjc
from dreamference.remote.cloud_job_consumer import (
    REPORTS_DIR,
    CloudJobConsumer,
    persist_report,
    set_unit_seams,
)
from dreamference.remote.cloud_node_job import NodeJob
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_result import Result
from dreamference.remote.cloud_task_rules import IMAGE
from dreamference.remote.cloud_task_sandbox import Sandbox
from dreamference.vllm_server import model_gate
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

SPOOL_POSIX = (
    "a secondary keeps its spool with fcntl and directory descriptors, which Windows lacks"
)

DIFF = "diff --git a/fix.py b/fix.py\n--- a/fix.py\n+++ b/fix.py\n@@ -1 +1 @@\n-old\n+new\n"
COMMIT_SHA = "a" * 40


def fake_node_job(_state_dir: Path, jobs_root: Path) -> NodeJob:
    def step_runner(argv, **_kwargs):
        if "rev-parse" in argv:
            return Result(0, COMMIT_SHA + "\n")
        if "exec" in argv:
            return Result(0, "Fixed the flaky assertion.\n")
        if "diff" in argv:
            return Result(0, DIFF)
        return Result(0, "")

    isolation = Isolation(str(jobs_root), lambda _ns: True, lambda _ns: None)
    return NodeJob(
        isolation, Sandbox(platform="linux", which=lambda tool: f"/bin/{tool}"), step_runner
    )


def write_secondary_state(state_dir: Path, node_id: str = "sec-1") -> None:
    state_dir.mkdir(parents=True, exist_ok=True)
    (state_dir / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    (state_dir / "placement.json").write_text(
        json.dumps(
            {
                "node_id": node_id,
                "role": "secondary",
                "capacity": 4,
                "key": "ab" * 32,
                "primary": {
                    "node_id": "pri-1",
                    "host": "127.0.0.1",
                    "port": 18443,
                    "server_name": "pri-1",
                    "ca_file": str(state_dir / "ca.pem"),
                },
            }
        )
    )


def sample_job(task_id: str = "task_01", secret: str = "s" * 40) -> dict[str, str]:
    return {
        "task_id": task_id,
        "repo_url": REPO,
        "branch": "main",
        "setup_script": "",
        "prompt": "fix the flaky test",
        "report_secret": secret,
    }


@pytest.fixture(autouse=True)
def reset_seams():
    set_unit_seams(None, None)
    yield
    set_unit_seams(None, None)


def install_fake_units(monkeypatch: pytest.MonkeyPatch, tmp_path: Path, start_rc: int = 0):
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    # What this machine has free and what its Night Shift does must not decide a test.
    monkeypatch.setattr(PrimaryRuns, "available", staticmethod(lambda: 1 << 50))
    monkeypatch.setattr(PrimaryRuns, "others", staticmethod(list))
    monkeypatch.setattr(PrimaryRuns, "limit", staticmethod(lambda: 0))
    monkeypatch.setattr(AdminJobs, "install_unit", classmethod(lambda cls, _bin: True))
    started_units: list[str] = []

    def fake_systemctl(_cls, arguments):
        verb = arguments[0] if arguments else ""
        unit = arguments[-1] if arguments else ""
        if verb == "start":
            if start_rc == 0:
                job_id = unit.removeprefix("ragon-admin-job@").removesuffix(".service")
                started_units.append(job_id)
            return subprocess.CompletedProcess(arguments, start_rc, "", "unit refused")
        if verb == "is-active":
            up = any(job_id in unit for job_id in started_units)
            return subprocess.CompletedProcess(arguments, 0, "active\n" if up else "inactive\n", "")
        return subprocess.CompletedProcess(arguments, 0, "", "")

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(fake_systemctl))
    return started_units


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_consumer_runs_spooled_job_in_admin_unit_with_redacted_secret(tmp_path, monkeypatch):
    started_units = install_fake_units(monkeypatch, tmp_path)
    state_dir = tmp_path / "gate"
    write_secondary_state(state_dir)
    secret = "top-secret-" + "x" * 32
    token = mgc.MODEL_TOKEN_PREFIX + "t" * 43
    job = {**sample_job("task_alpha", secret), mgc.MODEL_TOKEN: token}
    assert CloudTasks(str(state_dir)).spool(job)

    sent: list[dict] = []
    set_unit_seams(fake_node_job, lambda _sd, env: sent.append(env) or 200)
    consumer = CloudJobConsumer(
        state_dir,
        jobs_root=tmp_path / "spaces",
        admin_bin="/bin/true",
        sender=lambda _sd, env: sent.append(env) or 200,
    )

    counts = consumer.tick()
    assert counts == {"started": 1, "delivered": 0}
    assert [envelope["report"]["status"] for envelope in sent] == [mgc.STARTING, mgc.STARTED]
    sent.clear()
    assert len(started_units) == 1
    admin_id = started_units[0]

    queued_record = AdminJobs.read(admin_id)
    assert queued_record is not None
    assert queued_record["action"] == AdminJobs.CLOUD_JOB_ACTION
    assert queued_record["inputs"]["report_secret"] == SECRET_PLACEHOLDER
    assert queued_record["inputs"][mgc.MODEL_TOKEN] == SECRET_PLACEHOLDER
    assert secret not in json.dumps(queued_record) and token not in json.dumps(queued_record)
    assert (state_dir / mgc.SPOOL_DIR / "task_alpha.json").exists(), "its worker has not begun"
    assert (state_dir / mgc.SPOOL_DIR / "task_alpha.seen").exists()

    assert AdminRunner.execute_job(admin_id) == 0
    assert not (state_dir / mgc.SPOOL_DIR / "task_alpha.json").exists()
    finished = AdminJobs.read(admin_id)
    assert finished is not None and finished["state"] == "done"
    # Its worker asks once more whether the task still runs (#1628), then sends the result.
    assert [envelope["report"]["status"] for envelope in sent] == [mgc.STARTED, "completed"]
    assert {envelope["task_id"] for envelope in sent} == {"task_alpha"}
    assert {envelope["secret"] for envelope in sent} == {secret}
    assert sent[1]["report"]["diff"] == DIFF
    assert token not in json.dumps([finished, sent])
    kept = [path for path in tmp_path.rglob("*") if path.is_file()]
    assert [path for path in kept if token.encode() in path.read_bytes()] == []
    assert list((state_dir / REPORTS_DIR).glob("*.json")) == []
    assert list((tmp_path / "spaces").iterdir()) == []


@pytest.fixture
def starting_checkout(tmp_path):
    source = tmp_path / "source"
    source.mkdir()

    def git(*args, stdin=None):
        return subprocess.run(
            ["git", "-c", "core.hooksPath=/dev/null", *args],
            cwd=source,
            input=stdin,
            text=True,
            capture_output=True,
            check=True,
        ).stdout

    git("init", "--initial-branch=main")
    file = source / "fixture.txt"
    file.write_text("committed\n")
    git("add", "fixture.txt")
    git(
        "-c",
        "user.name=fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-m",
        "fixture",
    )
    file.write_text("local change\n")
    return source, git, git("diff", "--binary")


def starting_diff_node(source):
    seen = []

    def step(argv, *, cwd, env, stdin, timeout):
        if argv[0] == "podman":
            argv = argv[argv.index(IMAGE) + 1 :]
            cwd = Path(cwd) / "work"  # what the container has as its folder
        if argv[0] == "ragon":
            file = Path(cwd) / "fixture.txt"
            seen.append((Path(cwd), file.read_text(), stdin))
            with file.open("a") as out:
                out.write("task change\n")
            return Result(0, "done")
        if "clone" in argv:
            # Only the disposable committed repository is visible to the node fixture.
            argv = ["git", "clone", "--no-local", "--branch", "main", str(source), "."]
        child = subprocess.run(
            argv, cwd=cwd, env=env, input=stdin, text=True, capture_output=True, timeout=timeout
        )
        return Result(child.returncode, child.stdout, child.stderr)

    def factory(_state, jobs_root):
        sandbox = Sandbox(platform="linux", which=lambda tool: f"/bin/{tool}")
        isolation = Isolation(str(jobs_root), lambda _ns: True, lambda _ns: None)
        return NodeJob(isolation, sandbox, step)

    return factory, seen


def stage_switch(gate_dir, monkeypatch, *, on):
    """The agent's switch, staged for the gate as a start of the gate does it."""
    home = gate_dir.parent / "agent"
    home.mkdir()
    (home / "config.toml").write_text(f"[features]\nremote_sessions = {json.dumps(on)}\n")
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setattr(model_gate, "GATE_DIR", gate_dir)
    model_gate.ModelGate.write_remote_session_features()


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
@pytest.mark.parametrize("mode", ["on", "off", "default", "unapplicable"])
def test_cloud_task_starting_diff(tmp_path, monkeypatch, starting_checkout, mode):
    source, git, starting_patch = starting_checkout
    primary = tmp_path / "primary"
    primary.mkdir()
    (primary / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    if mode != "default":
        stage_switch(primary, monkeypatch, on=mode != "off")
    # Not a source of the switch, though a file of that name was one.
    other = "true" if mode in {"off", "default"} else "false"
    (primary / "config.toml").write_text(f"[features]\nremote_sessions = {other}\n")
    tasks = CloudTasks(str(primary))
    env = tasks.add_environment("fixture", REPO)
    patch = (
        starting_patch if mode != "unapplicable" else starting_patch.replace("-committed", "-wrong")
    )
    prompt = "Append to the fixture."
    request = {
        "new_task": {"environment_id": env, "branch": "main"},
        "input_items": [
            {
                "type": "message",
                "role": "user",
                "content": [{"content_type": "text", "text": prompt}],
            },
            {"type": "pre_apply_patch", "output_diff": {"diff": patch}},
        ],
    }
    code, created = tasks.answer("fixture", "POST", "wham/tasks", {}, json.dumps(request).encode())
    enabled = mode in {"on", "unapplicable"}
    if not enabled:
        # The changes are never left out in silence: nothing is queued, and the answer says why.
        assert (code, created["error"]["message"]) == (400, mgc.STARTING_DIFF_OFF)
        assert tasks.load()["tasks"] == {}
        del request["input_items"][1]
        body_bytes = json.dumps(request).encode()
        code, created = tasks.answer("fixture", "POST", "wham/tasks", {}, body_bytes)
    assert code == 200
    task_id = created["id"]

    started_units = install_fake_units(monkeypatch, tmp_path)
    secondary = tmp_path / "secondary"
    write_secondary_state(secondary)

    async def place(_user):
        return "sec-1"

    async def launch(_node, job):
        return CloudTasks(str(secondary)).spool(job)

    assert run(tasks.dispatch("fixture", task_id, place, launch))
    assert "starting_diff" not in tasks.load()["tasks"][task_id]

    def send(_state, envelope):
        return tasks.report("sec-1", task_id, envelope["secret"], envelope["report"])[0]

    factory, seen = starting_diff_node(source)
    set_unit_seams(factory, send)
    spaces = tmp_path / "spaces"
    consumer = CloudJobConsumer(secondary, jobs_root=spaces, admin_bin="/bin/true", sender=send)
    assert consumer.tick()["started"] == 1
    (admin_id,) = started_units
    queued = AdminJobs.read(admin_id)
    assert queued["inputs"].get("starting_diff") == (SECRET_PLACEHOLDER if enabled else None)
    AdminRunner.execute_job(admin_id)
    code, details = tasks.answer("fixture", "GET", f"wham/tasks/{task_id}", {}, b"")
    assert code == 200
    assert list(spaces.iterdir()) == []

    check_starting_diff_result(source, git, seen, details, mode)


def check_starting_diff_result(source, git, seen, details, mode):
    if mode == "unapplicable":
        assert seen == []
        assert details["current_diff_task_turn"] is None
        assert details["current_assistant_turn"]["error"]["message"] == (
            "The starting patch could not be applied."
        )
        return

    ((cwd, initial, seen_prompt),) = seen
    assert cwd.is_relative_to(source.parent / "spaces")
    assert seen_prompt == "Append to the fixture."
    assert initial == ("local change\n" if mode == "on" else "committed\n")
    turn = details["current_diff_task_turn"]
    assert turn["turn_status"] == "completed"
    diff_item = turn["output_items"][-1]
    assert diff_item["type"] == "pr"
    result = diff_item["output_diff"]["diff"]
    file = source / "fixture.txt"
    if mode != "on":
        file.write_text("committed\n")
    git("apply", "--check", "-", stdin=result)
    git("add", "fixture.txt")  # --3way expects the index and worktree to agree.
    git("apply", "--3way", "-", stdin=result)
    assert file.read_text() == initial + "task change\n"


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_report_waits_on_node_while_primary_is_down_and_delivers_on_retry(tmp_path, monkeypatch):
    started_units = install_fake_units(monkeypatch, tmp_path)
    state_dir = tmp_path / "gate"
    write_secondary_state(state_dir)
    secret = "wait-secret-" + "y" * 30
    assert CloudTasks(str(state_dir)).spool(sample_job("task_offline", secret))

    primary_status = [200]  # it lets the job start
    attempts: list[str] = []

    def sender(_sd: Path, env: dict) -> int:
        word = env["report"]["status"]
        attempts.append(word)
        # It goes away while the task runs: without its word the task would not begin.
        return 200 if word == mgc.STARTED else primary_status[0]

    set_unit_seams(fake_node_job, sender)
    consumer = CloudJobConsumer(
        state_dir,
        jobs_root=tmp_path / "spaces",
        admin_bin="/bin/true",
        sender=sender,
    )
    assert consumer.tick()["started"] == 1
    attempts.clear()
    primary_status[0] = 0  # unreachable
    assert AdminRunner.execute_job(started_units[0]) == 0

    held_file = state_dir / REPORTS_DIR / "task_offline.json"
    assert held_file.exists()
    assert stat.S_IMODE(held_file.stat().st_mode) == 0o600
    assert attempts == [mgc.STARTED, "completed"]

    # Still unavailable (503): report keeps waiting on the node.
    primary_status[0] = 503
    assert consumer.tick() == {"started": 0, "delivered": 0}
    assert held_file.exists()

    # Primary comes back (200): report is delivered and cleaned up.
    primary_status[0] = 200
    assert consumer.tick() == {"started": 0, "delivered": 1}
    assert not held_file.exists()


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_terminal_rejection_and_expiry_clean_up_held_reports(tmp_path):
    state_dir = tmp_path / "gate"
    write_secondary_state(state_dir)
    now = [10_000.0]
    assert persist_report(state_dir, "task_old", "s" * 32, {"status": "completed"}, now=1000.0)
    assert persist_report(state_dir, "task_stale", "s" * 32, {"status": "completed"}, now=now[0])
    now[0] += cjc.REPORT_KEEP_S + 10.0
    assert persist_report(state_dir, "task_conflict", "s" * 32, {"status": "completed"}, now=now[0])

    consumer = CloudJobConsumer(
        state_dir,
        admin_bin="/bin/true",
        sender=lambda _sd, _env: 409,
        clock=lambda: now[0],
    )
    assert consumer.tick() == {"started": 0, "delivered": 0}
    assert list((state_dir / REPORTS_DIR).glob("*.json")) == []


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_report_the_primary_answers_401_is_kept_for_the_next_round(tmp_path):
    """A newer primary refuses a node without the signed digest; the report waits for the update."""
    state_dir = tmp_path / "gate"
    write_secondary_state(state_dir)
    assert persist_report(state_dir, "task_wait", "s" * 32, {"status": "completed"}, now=1000.0)
    answers = [401, 200]
    consumer = CloudJobConsumer(
        state_dir,
        admin_bin="/bin/true",
        sender=lambda _sd, _env: answers.pop(0),
        clock=lambda: 1001.0,
    )
    assert consumer.tick() == {"started": 0, "delivered": 0}
    assert [f.name for f in (state_dir / REPORTS_DIR).glob("*.json")] == ["task_wait.json"]
    assert consumer.tick() == {"started": 0, "delivered": 1}
    assert list((state_dir / REPORTS_DIR).glob("*.json")) == []


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_failed_unit_start_queues_failure_report_for_primary(tmp_path, monkeypatch):
    install_fake_units(monkeypatch, tmp_path, start_rc=1)
    state_dir = tmp_path / "gate"
    write_secondary_state(state_dir)
    assert CloudTasks(str(state_dir)).spool(sample_job("task_nostart", "z" * 36))

    reports: list[dict] = []
    consumer = CloudJobConsumer(
        state_dir,
        admin_bin="/bin/true",
        sender=lambda _sd, env: reports.append(env) or 200,
    )
    assert consumer.tick() == {"started": 0, "delivered": 0}
    assert [envelope["report"]["status"] for envelope in reports] == [mgc.STARTING, "failed"]
    assert reports[1]["task_id"] == "task_nostart"
    assert "unit" in reports[1]["report"]["error"]


def test_symlinked_spool_or_reports_folder_is_refused(tmp_path):
    if not hasattr(os, "symlink"):
        pytest.skip("symlinks unavailable")
    state_dir = tmp_path / "gate"
    write_secondary_state(state_dir)
    outside = tmp_path / "outside"
    outside.mkdir(mode=0o700)
    (state_dir / REPORTS_DIR).symlink_to(outside)
    assert not persist_report(state_dir, "task_sym", "s" * 32, {"status": "completed"})


def test_expiry_pauses_while_placed_node_is_away_and_across_primary_restart(tmp_path):
    now = [1000.0]
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    tasks = CloudTasks(str(tmp_path), clock=lambda: now[0])
    env_id = tasks.add_environment("acme", REPO)
    assert env_id is not None

    body_bytes = json.dumps(
        {
            "new_task": {"environment_id": env_id, "branch": "main", "qa_mode": False},
            "input_items": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [{"content_type": "text", "text": "fix"}],
                }
            ],
        }
    ).encode()

    captured: list[dict] = []

    async def launch(_node: str, job: dict) -> bool:
        captured.append(job)
        return True

    async def place(_user: str) -> str:
        return "sec-1"

    task_id = tasks.answer("alice", "POST", "wham/tasks", {}, body_bytes)[1]["id"]
    assert asyncio.run(tasks.dispatch("alice", task_id, place, launch))
    secret = captured[0]["report_secret"]

    # Online for 500s, then node drops out until t = 6000 (wall clock 5000s > 3600s).
    now[0] = 1500.0
    tasks.sync_away(set())
    now[0] = 5500.0
    tasks.sync_away({"sec-1"})
    _, listing = tasks.answer("alice", "GET", "wham/tasks/list", {}, b"")
    assert listing["items"][0]["task_status_display"]["latest_turn_status_display"][
        "turn_status"
    ] == ("in_progress")

    # Node returns at t = 6000 and reports: 500s active < 3600s, accepted!
    now[0] = 6000.0
    good = {
        "status": "completed",
        "turns": [{"role": "assistant", "text": "ok"}],
        "diff": DIFF,
        "error": None,
    }
    code, _ = tasks.report("sec-1", task_id, secret, good)
    assert code == 200

    # Second task: node returns without reporting, then hangs online past the remaining budget.
    task2 = tasks.answer("alice", "POST", "wham/tasks", {}, body_bytes)[1]["id"]
    assert asyncio.run(tasks.dispatch("alice", task2, place, launch))
    now[0] = 6500.0
    tasks.sync_away(set())
    now[0] = 11_000.0
    tasks.sync_away({"sec-1"})
    now[0] = 12_000.0
    tasks.sync_away(set())  # 500s active so far; 3100s budget left
    now[0] = 15_101.0
    _, detail2 = tasks.answer("alice", "GET", f"wham/tasks/{task2}", {}, b"")
    assert detail2["current_assistant_turn"]["turn_status"] == "failed"

    # Third task: primary restarts before outage; held report after 5000s outage is still accepted.
    task3 = tasks.answer("alice", "POST", "wham/tasks", {}, body_bytes)[1]["id"]
    assert asyncio.run(tasks.dispatch("alice", task3, place, launch))
    secret3 = captured[-1]["report_secret"]
    tasks.note_restart()
    now[0] += 5000.0
    assert tasks.report("sec-1", task3, secret3, good)[0] == 200


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_two_gates_end_to_end_spool_unit_hold_while_down_and_deliver_on_return(
    tmp_path, monkeypatch
):
    started_units = install_fake_units(monkeypatch, tmp_path)
    set_unit_seams(fake_node_job, None)  # real TLS default_report_sender!

    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            created = await create_task(c, ALICE)
            assert status(created) == 200
            task_id = json.loads(body(created))["id"]

            consumer = CloudJobConsumer(
                c.nodes["S"]["state"],
                jobs_root=tmp_path / "sec-spaces",
                admin_bin="/bin/true",
            )
            # Claim spooled job into AdminJobs unit.
            assert await asyncio.to_thread(consumer.tick) == {"started": 1, "delivered": 0}
            unit_id = started_units.pop()

            # Simulate primary unreachable on the network when the unit finishes on S:
            # S gets ConnectionRefusedError and keeps the finished result in cloud-reports/ (S24).
            placement_file = c.nodes["S"]["state"] / "placement.json"
            good_placement = placement_file.read_text()
            down_doc = json.loads(good_placement)
            down_doc["primary"]["port"] = 1

            def goes_down(state_dir: Path, jobs_root: Path) -> NodeJob:
                node_job = fake_node_job(state_dir, jobs_root)
                work = node_job.run

                def run_cut_off(job, send):
                    placement_file.write_text(json.dumps(down_doc))
                    return work(job, send)

                node_job.run = run_cut_off
                return node_job

            set_unit_seams(goes_down, None)
            rc = await asyncio.to_thread(AdminRunner.execute_job, unit_id)
            assert rc == 0
            held = c.nodes["S"]["state"] / REPORTS_DIR / f"{task_id}.json"
            assert held.exists()

            # Primary comes back on the network and S flushes its waiting report over TLS.
            placement_file.write_text(good_placement)
            flushed = await asyncio.to_thread(consumer.tick)
            assert flushed == {"started": 0, "delivered": 1}
            assert not held.exists()

            listed = await user_call(c, "GET", "/backend-api/wham/tasks/list", ALICE)
            fetched = await user_call(c, "GET", f"/backend-api/wham/tasks/{task_id}", ALICE)
            return listed, fetched

    listed, fetched = run(go())
    assert status(listed) == 200 and status(fetched) == 200
    items = json.loads(body(listed))["items"]
    assert len(items) == 1
    assert (
        items[0]["task_status_display"]["latest_turn_status_display"]["turn_status"] == "completed"
    )
    detail = json.loads(body(fetched))
    assert detail["current_diff_task_turn"]["output_items"][-1]["output_diff"]["diff"] == DIFF
    assert (
        detail["current_assistant_turn"]["output_items"][0]["content"][0]["text"]
        == "Fixed the flaky assertion.\n"
    )


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
@pytest.mark.parametrize("store", [True, False])
@pytest.mark.parametrize("placement", [True, False])
def test_the_primary_works_its_own_task_and_the_user_reads_the_result(
    tmp_path, monkeypatch, store, placement
):
    """With nodes and on a single box, with a store folder beside the gate and without one."""
    started_units = install_fake_units(monkeypatch, tmp_path)
    set_unit_seams(fake_node_job, None)
    # The stand-in job needs no container; tests/test_cloud_task_endings.py has the check itself.
    monkeypatch.setattr(cjc, "before_claim", lambda: ("", None))

    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            state = c.nodes["P"]["state"]
            if store:
                (state / mgc.STORE_DIR).mkdir(mode=0o700)
            if not placement:
                (state / "placement.json").unlink()
            task_id = json.loads(body(await create_task(c, ALICE, held_by=None)))["id"]
            consumer = CloudJobConsumer(
                state, jobs_root=tmp_path / "own-spaces", admin_bin="/bin/true"
            )
            assert consumer.tick()["started"] == 1
            assert await asyncio.to_thread(AdminRunner.execute_job, started_units.pop()) == 0
            return await user_call(c, "GET", f"/backend-api/wham/tasks/{task_id}", ALICE)

    turn = json.loads(body(run(go())))["current_assistant_turn"]
    assert turn["turn_status"] == "completed"
    assert turn["output_items"][0]["content"][0]["text"] == "Fixed the flaky assertion.\n"


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_two_gates_node_away_pauses_expiry_on_primary_until_secondary_returns(
    tmp_path, monkeypatch
):
    started_units = install_fake_units(monkeypatch, tmp_path)
    set_unit_seams(fake_node_job, None)

    async def go():
        async with cluster(tmp_path) as c:
            now = [1000.0]
            c.nodes["P"]["gate"].cloud.clock = lambda: now[0]
            turn_on(c, "P", "S")
            created = await create_task(c, ALICE)
            task_id = json.loads(body(created))["id"]

            consumer = CloudJobConsumer(
                c.nodes["S"]["state"],
                jobs_root=tmp_path / "away-spaces",
                admin_bin="/bin/true",
            )
            assert (await asyncio.to_thread(consumer.tick))["started"] == 1
            unit_id = started_units.pop()

            # Secondary drops off the overlay (P cannot reach S's port), and 5000s (> 3600s) pass.
            pri_placement = c.nodes["P"]["state"] / "placement.json"
            good_pri = pri_placement.read_text()
            broken_pri = json.loads(good_pri)
            broken_pri["peers"][0]["port"] = 1
            pri_placement.write_text(json.dumps(broken_pri))

            now[0] = 6000.0
            c.nodes["P"]["gate"].placement.reports.clear()
            mid_list = await user_call(c, "GET", "/backend-api/wham/tasks/list", ALICE)

            # Secondary comes back at t = 6500 and its unit reports over TLS.
            pri_placement.write_text(good_pri)
            c.nodes["P"]["gate"].placement.reports.clear()
            now[0] = 6500.0
            rc = await asyncio.to_thread(AdminRunner.execute_job, unit_id)
            assert rc == 0
            final_get = await user_call(c, "GET", f"/backend-api/wham/tasks/{task_id}", ALICE)
            return mid_list, final_get

    mid_list, final_get = run(go())
    assert status(mid_list) == 200 and status(final_get) == 200
    mid_status = json.loads(body(mid_list))["items"][0]["task_status_display"][
        "latest_turn_status_display"
    ]["turn_status"]
    assert mid_status == "in_progress"
    assert json.loads(body(final_get))["current_assistant_turn"]["turn_status"] == "completed"


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="cloud_job_consumer.py:439-453 acquires the POSIX spool lock via a directory descriptor",
)
def test_consumer_lock_lets_an_oserror_from_the_tick_body_through(tmp_path):
    consumer = CloudJobConsumer(tmp_path, sender=lambda *_: 200)
    with pytest.raises(OSError, match="disk gone"), consumer._locked() as held:
        assert held
        raise OSError("disk gone")
