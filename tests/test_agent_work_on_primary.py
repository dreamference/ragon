"""Agent work runs on the primary only; a node only computes the model (FrontDoor R48, #1099).

With a node paired: a session, a cloud task and a Night Shift task each run on the primary, and a
request to place one on the node is refused with the reason. A plain admin job on a node still works
(OP32). The two gates are the placement tests' cluster (a primary `P`, a node `S`); the Night Shift
tests carry the pairing's requests in this process. Automations are in Rust:
`ragon-rs/web/tests/automations_primary.rs`.
"""

import asyncio
import base64
import json
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path

import pytest
from test_cloud_gate_routes import (
    CREATE,
    GOOD,
    environment,
    set_remote_sessions,
    turn_on,
    user_call,
)
from test_model_gate_placement import (
    ALICE,
    TEXT,
    attach_at,
    body,
    cluster,
    fixed_memory,  # noqa: F401 - autouse: a fixed MemAvailable
    node_call,
    run,
    say,
    status,
)
from test_night_shift import fake_host, git, queue, setup, two_nodes  # noqa: F401 - fixtures
from test_node import job_node, job_request  # noqa: F401 - fixture

from dreamference.night_shift import (
    NightShiftAutofill,
    NightShiftQueue,
    NightShiftRecurring,
    NightShiftRemote,
    NightShiftRunner,
    NightShiftSettings,
)
from dreamference.node import NodeJob, NodePairing, NodeServe, NodeSettings
from dreamference.remote import cloud_task_platform as plat
from dreamference.remote.cloud_job_consumer import default_report_sender
from dreamference.vllm_server.model_gate_cloud import LINUX_ONLY, NO_SANDBOX

WHY = "nodes only compute the model"


@pytest.fixture(autouse=True)
def primary_name(monkeypatch):
    """The primary's name as a node finds it on the network, without the search."""
    monkeypatch.setattr(NodeSettings, "primary_name", classmethod(lambda cls: "spark-one"))


def set_role(role):
    """This machine as a node of a primary, or as the primary, by the file that says so."""
    path = Path("~/.config/dreamference/node-advertise.json").expanduser()
    path.parent.mkdir(parents=True, exist_ok=True)
    pinned = {"primary": "spark-1"} if role == "node" else {"auth": "primary"}
    path.write_text(json.dumps(pinned), encoding="utf-8")


@pytest.mark.parametrize("entry", ["P", "S"])
def test_a_session_runs_on_the_primary_also_when_the_node_was_used_last(tmp_path, entry):
    async def go():
        async with cluster(tmp_path) as c:
            c.nodes["P"]["gate"].placement.remember_last("alice", "S")
            reader, writer, head = await attach_at(c.nodes[entry], ALICE)
            await say(reader, writer, b"work")
            writer.close()
            return head, c.frames("P"), c.frames("S")

    head, primary, node = run(go())
    assert status(head) == 101 and primary == [(TEXT, b"work")] and node == []


def test_a_session_on_the_node_is_refused_with_the_reason(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            path = "/ragon/v1/sessions/placement"
            answer = await node_call(c, "P", "POST", path, {"node": "S"}, ALICE, sign=False)
            reader, writer, _ = await attach_at(c.nodes["P"], ALICE)
            await say(reader, writer, b"work")
            writer.close()
            return answer, c.frames("S")

    answer, node = run(go())
    assert status(answer) == 409 and WHY in json.loads(body(answer))["error"]["message"]
    assert node == []


def spooled(c, name):
    folder = c.nodes[name]["state"] / "cloud-jobs"
    return [json.loads(f.read_text()) for f in folder.glob("*.json")] if folder.is_dir() else []


async def create(c):
    doc = json.loads(json.dumps(CREATE))
    doc["new_task"]["environment_id"] = environment(c)
    made = await user_call(c, "POST", "/backend-api/wham/tasks", ALICE, doc)
    await asyncio.gather(*c.nodes["P"]["gate"].cloud_jobs)
    return json.loads(body(made))["id"]


@pytest.mark.skipif(sys.platform == "win32", reason="the spool needs fcntl and folder descriptors")
def test_a_cloud_task_runs_on_the_primary_and_its_result_reaches_the_user(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            (c.nodes["P"]["state"] / "cloud-store").mkdir(mode=0o700)
            task = await create(c)
            on_primary, on_node = spooled(c, "P"), spooled(c, "S")
            assert on_node == [] and [job["task_id"] for job in on_primary] == [task]
            report = {
                "report": GOOD,
                "task_id": task,
                "secret": on_primary[0]["report_secret"],
                "created_at": time.time(),
            }
            await asyncio.to_thread(default_report_sender, c.nodes["P"]["state"], report)
            return await user_call(c, "GET", f"/backend-api/wham/tasks/{task}")

    turn = json.loads(body(run(go())))["current_assistant_turn"]
    assert turn["turn_status"] == "completed"


@pytest.mark.skipif(sys.platform == "win32", reason="the spool needs fcntl and folder descriptors")
def test_every_attempt_of_a_cloud_task_runs_on_the_primary(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            set_remote_sessions(c.nodes["P"]["state"], True)
            payload = json.loads(json.dumps(CREATE))
            payload["new_task"]["environment_id"] = environment(c)
            payload["metadata"] = {"best_of_n": 3}
            answer = await user_call(c, "POST", "/backend-api/wham/tasks", ALICE, payload)
            await asyncio.gather(*c.nodes["P"]["gate"].cloud_jobs)
            tasks = c.nodes["P"]["gate"].cloud.load()["tasks"].values()
            return answer, spooled(c, "P"), spooled(c, "S"), {task["node_id"] for task in tasks}

    answer, on_primary, on_node, placed = run(go())
    assert status(answer) == 200 and placed == {"P"}
    assert len(on_primary) == 3 and on_node == []


@pytest.mark.skipif(sys.platform == "win32", reason="the spool needs fcntl and folder descriptors")
def test_a_cloud_task_sent_to_the_node_is_refused_with_the_reason(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            await create(c)
            (job,) = spooled(c, "P") or spooled(c, "S")
            for name in ("P", "S"):  # as if no node held it
                for file in (c.nodes[name]["state"] / "cloud-jobs").glob("*.json"):
                    file.unlink()
            path = "/ragon/v1/cloud/job"
            return await node_call(c, "S", "POST", path, job, caller="P"), spooled(c, "S")

    answer, node = run(go())
    message = json.loads(body(answer))["error"]["message"]
    assert status(answer) == 409 and WHY in message and "the primary, P." in message
    assert node == []


def test_a_user_who_sends_a_cloud_task_to_the_node_is_told_the_primary(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "S")
            port, c.nodes["P"]["port"] = c.nodes["P"]["port"], c.nodes["S"]["port"]
            try:
                return await user_call(c, "POST", "/backend-api/wham/tasks", ALICE, CREATE)
            finally:
                c.nodes["P"]["port"] = port

    answer = run(go())
    message = json.loads(body(answer))["error"]["message"]
    assert status(answer) == 409 and "Send it to the primary, P." in message


@pytest.mark.parametrize("host", ["darwin", "win32"])
def test_a_primary_on_macos_or_windows_refuses_a_cloud_task_when_it_is_sent(tmp_path, host):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", host=host)
            doc = json.loads(json.dumps(CREATE))
            doc["new_task"]["environment_id"] = environment(c)
            made = await user_call(c, "POST", "/backend-api/wham/tasks", ALICE, doc)
            return made, await user_call(c, "GET", "/backend-api/wham/tasks/list")

    made, listed = run(go())
    assert status(made) == 409
    assert json.loads(body(made))["error"]["message"] == LINUX_ONLY
    assert json.loads(body(listed))["items"] == []  # refused, not a failed task
    page = Path(__file__).parent.parent / "docs/nodes/remote-sessions.md"
    assert LINUX_ONLY in page.read_text(encoding="utf-8")


def test_the_platforms_that_refuse_a_cloud_task_are_the_ones_without_a_proven_sandbox():
    # When a proof lands there, NO_SANDBOX loses that platform too.
    proven = {"darwin": plat.MACOS_SANDBOX_PROVEN, "win32": plat.WINDOWS_NETWORK_DENIAL_PROVEN}
    assert {name for name, done in proven.items() if not done} == NO_SANDBOX


def on_node(nodes, task_id):
    """A task queued with the node's name, as before agent work was the primary's own."""
    queue(nodes["night"], nodes["repo"], task_id=task_id)
    path = nodes["night"] / "tasks" / f"{task_id}.json"
    path.write_text(json.dumps({**json.loads(path.read_text()), "on": "spark-2"}))
    return NightShiftQueue.read(nodes["night"], task_id)


def test_a_night_shift_task_runs_on_the_primary_also_when_queued_for_the_node(two_nodes):  # noqa: F811
    set_role("primary")
    task, notes = on_node(two_nodes, "20151001-0100-f01"), []
    assert NightShiftRemote.hand_off(two_nodes["night"], [task], notes) == []
    # The node was asked once whether it holds the task, and got no new one.
    assert two_nodes["requests"] == [f"night-status {task['id']}"]
    kept = NightShiftQueue.read(two_nodes["night"], task["id"])
    # Without a node name the night's runner works it here, and the report says why.
    assert kept["status"] == "queued" and not kept.get("on") and not task["on"]
    assert WHY in notes[0] and "spark-2" in notes[0]


@pytest.mark.parametrize("role", ["primary", None])
def test_a_night_shift_task_for_a_name_of_two_nodes_waits_and_both_are_named(two_nodes, role):  # noqa: F811
    """#1964: the first of the two was asked, or got the task."""
    if role:
        set_role(role)
    [first] = NodePairing.paired()
    twin = "99999999-2222-4333-8444-555555555555"
    NodePairing._save({**first, "node": twin})
    task, notes = on_node(two_nodes, "20151001-0100-f07"), []
    before = NightShiftQueue.read(two_nodes["night"], task["id"])
    assert NightShiftRemote.hand_off(two_nodes["night"], [task], notes) == []
    assert NightShiftQueue.read(two_nodes["night"], task["id"]) == before
    assert two_nodes["requests"] == []
    assert len(notes) == 1 and first["node"] in notes[0] and twin in notes[0]


def test_a_task_the_node_took_while_its_answer_was_lost_is_fetched_and_not_run_twice(
    two_nodes,  # noqa: F811
    monkeypatch,
):
    task, notes = on_node(two_nodes, "20151001-0100-f04"), []
    serve = NodePairing.run

    def lost(record, request, **more):
        serve(record, request, **more)
        return subprocess.CompletedProcess([], 255, "", "connection closed")

    with monkeypatch.context() as patched:
        patched.setattr(NodePairing, "run", lost)
        assert NightShiftRemote.hand_off(two_nodes["night"], [task], notes) == []  # before the rule
    assert NightShiftQueue.read(two_nodes["night"], task["id"])["status"] == "queued"
    assert NightShiftRemote.status(task["id"])["status"] == "queued"  # the node has it

    set_role("primary")
    (held,) = NightShiftRemote.hand_off(two_nodes["night"], [task], notes)
    kept = NightShiftQueue.read(two_nodes["night"], task["id"])
    assert held["id"] == task["id"] and kept["status"] == "sent" and kept["on"] == "spark-2"
    assert task["on"]  # so the night's runner does not work it here

    done = {"last_message": "worked on the node"}
    NightShiftQueue.transition(NightShiftQueue.night_dir(), task["id"], "no-change", result=done)
    NightShiftRemote.collect(two_nodes["night"], [held], datetime.now().astimezone(), notes, False)
    fetched = NightShiftQueue.read(two_nodes["night"], task["id"])
    assert fetched["status"] == "no-change" and fetched["result"]["node"] == "spark-2"


@pytest.mark.parametrize(
    ("answer", "why"),
    [
        ((255, ""), "spark-2 did not answer"),
        ((2, ""), "spark-2 did not answer"),
        ((1, "Traceback"), "spark-2 did not answer"),
        (None, "spark-2 is no longer paired"),
    ],
)
def test_a_task_whose_node_cannot_be_asked_waits_and_the_report_says_why(
    two_nodes,  # noqa: F811
    monkeypatch,
    answer,
    why,
):
    set_role("primary")
    task, notes = on_node(two_nodes, "20151001-0100-f05"), []
    if answer is None:
        monkeypatch.setattr(NodePairing, "find", lambda *_args, **_more: None)
    else:
        reply = subprocess.CompletedProcess([], answer[0], answer[1], "")
        monkeypatch.setattr(NodePairing, "run", lambda *_args, **_more: reply)
    assert NightShiftRemote.hand_off(two_nodes["night"], [task], notes) == []
    kept = NightShiftQueue.read(two_nodes["night"], task["id"])
    assert kept["status"] == "queued" and kept["on"] == task["on"] == "spark-2"
    assert len(notes) == 1 and why in notes[0] and "the task waits" in notes[0]


@pytest.mark.parametrize("role", ["node", "primary"])
def test_a_night_on_a_node_queues_no_repeating_task_and_works_off_what_it_holds(
    setup,  # noqa: F811
    fake_host,  # noqa: F811
    monkeypatch,
    role,
):
    set_role(role)
    queue(setup["night"], setup["repo"])
    NightShiftRecurring.add(setup["night"], setup["repo"], "Update the changelog", "daily")
    asked = []
    monkeypatch.setattr(
        NightShiftRecurring,
        "queue_due",
        classmethod(lambda cls, *args: asked.append("repeating") or []),
    )
    monkeypatch.setattr(
        NightShiftAutofill,
        "for_run",
        classmethod(lambda cls, *args: asked.append("autofill") or []),
    )
    code = NightShiftRunner.run(
        minutes=5,
        idle_minutes=0,
        night_dir=setup["night"],
        ragon_bin=setup["ragon"],
        vllm_host="http://x",
        settings=NightShiftSettings({}),
    )
    assert code == 0
    assert asked == ([] if role == "node" else ["repeating", "autofill"])
    (template,) = NightShiftRecurring.templates(setup["night"])
    assert template["last_queued"] is None and template["last_error"] is None
    report = next((setup["night"] / "reports").glob("*.md")).read_text(encoding="utf-8")
    assert ("Create them on the primary, spark-one." in report) == (role == "node")
    # The task that was there is worked in both cases.
    assert NightShiftQueue.read(setup["night"], "20151001-0100-abc")["status"] != "queued"


def night_request(nodes, task_id):
    commit = git(nodes["repo"], "rev-parse", "HEAD").stdout.strip()
    request = {"id": task_id, "repo": "repo-0123456789", "base": commit, "task": "Add hello.txt"}
    repo = NodeJob.repo_path(request["repo"])
    repo.parent.mkdir(parents=True, exist_ok=True)
    git(nodes["repo"], "clone", "-q", "--bare", str(nodes["repo"]), str(repo))
    return "night-submit " + base64.urlsafe_b64encode(json.dumps(request).encode()).decode()


def test_a_night_shift_task_sent_to_the_node_is_refused_with_the_reason(two_nodes, capsys):  # noqa: F811
    set_role("node")
    assert NodeServe.serve(night_request(two_nodes, "20151001-0100-f02")) == 2
    refused = json.loads(capsys.readouterr().out.splitlines()[-1])["error"]
    assert WHY in refused and "queue it on the primary, spark-one" in refused
    assert NightShiftQueue.read(NightShiftQueue.night_dir(), "20151001-0100-f02") is None


def test_a_night_shift_task_the_node_already_holds_is_still_answered(two_nodes, capsys):  # noqa: F811
    request = night_request(two_nodes, "20151001-0100-f03")
    assert NodeServe.serve(request) == 0  # taken before the machine became a node
    set_role("node")
    capsys.readouterr()
    assert NodeServe.serve(request) == 0
    assert "error" not in json.loads(capsys.readouterr().out.splitlines()[-1])
    assert NodeServe.serve("night-status 20151001-0100-f03") == 0


def test_a_plain_admin_job_on_the_node_still_runs(job_node, monkeypatch, capsys):  # noqa: F811
    set_role("node")
    monkeypatch.setattr(
        NodeJob, "follow", classmethod(lambda cls, job, *_args, **_kwargs: NodeJob.execute(job))
    )
    request = job_request(commit=job_node["commit"], command=["true"])
    encoded = base64.urlsafe_b64encode(json.dumps(request).encode()).decode()
    assert NodeServe.serve(f"job-submit {encoded}") == 0
    assert "started" in capsys.readouterr().out
    assert [job["status"] for job in NodeJob.records()] == ["done"]
