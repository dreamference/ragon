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
import sys
import time
from pathlib import Path

import pytest
from test_cloud_gate_routes import CREATE, GOOD, environment, turn_on, user_call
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

from dreamference.night_shift import NightShiftQueue, NightShiftRemote
from dreamference.node import NodeJob, NodeServe
from dreamference.remote.cloud_job_consumer import default_report_sender

WHY = "nodes only compute the model"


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
    assert status(answer) == 409 and WHY in json.loads(body(answer))["error"]["message"]
    assert node == []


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
    assert two_nodes["requests"] == []  # nothing was asked of the node
    kept = NightShiftQueue.read(two_nodes["night"], task["id"])
    # Without a node name the night's runner works it here, and the report says why.
    assert kept["status"] == "queued" and not kept.get("on") and not task["on"]
    assert WHY in notes[0] and "spark-2" in notes[0]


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
    assert WHY in json.loads(capsys.readouterr().out.splitlines()[-1])["error"]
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
