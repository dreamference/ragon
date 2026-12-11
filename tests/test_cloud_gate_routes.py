"""Cloud tasks wired into the gate (remote sessions RS4 follow-up, spec 7.5, RS-1).

Two real gates on loopback with test certificates (the placement tests' cluster): a primary `P` and a
secondary `S`. The user routes, the primary's placement and the signed node-to-node routes run for
real; the node's runner is a stand-in (the test plays the node and reports by a signed call). No
network beyond loopback, no account, no model, no container.
"""

import asyncio
import json
import os
import stat
import time

import pytest
from test_model_gate_placement import ALICE, BOB, KEY, OTHER_KEY, cluster, node_call, run
from test_model_gate_session_ws import body, status

from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

REPO = "https://forge.example/acme/repo.git"
DIFF = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1,2 @@\n x\n+y\n"
GOOD = {"status": "completed", "turns": [{"role": "assistant", "text": "ok"}], "diff": DIFF}
CREATE = {
    "new_task": {"environment_id": "", "branch": "main"},
    "input_items": [
        {"type": "message", "role": "user", "content": [{"content_type": "text", "text": "add y"}]}
    ],
}


def turn_on(c, *names):
    for name in names:
        (c.nodes[name]["state"] / mgc.CLOUD_FILE).write_text('{"enabled": true}')


def environment(c):
    return CloudTasks(str(c.nodes["P"]["state"])).add_environment("acme", REPO)


async def user_call(c, method, path, bearer=ALICE, doc=None, head=""):
    """One plain-HTTP call from a user on this machine to the primary."""
    data = json.dumps(doc).encode() if doc is not None else b""
    lines = [f"{method} {path} HTTP/1.1", "Host: localhost"]
    if bearer:
        lines.append(f"Authorization: Bearer {bearer}")
    lines += [f"Content-Length: {len(data)}", "Connection: close"]
    reader, writer = await asyncio.open_connection("127.0.0.1", c.nodes["P"]["port"])
    writer.write(("\r\n".join(lines) + head + "\r\n\r\n").encode() + data)
    await writer.drain()
    answer = await asyncio.wait_for(reader.read(), 10)
    writer.close()
    return answer


async def create_task(c, bearer=ALICE):
    doc = json.loads(json.dumps(CREATE))
    doc["new_task"]["environment_id"] = environment(c)
    answer = await user_call(c, "POST", "/backend-api/wham/tasks", bearer, doc)
    await asyncio.gather(*c.nodes["P"]["gate"].cloud_jobs)  # the dispatch the create started
    return answer


def spooled(c):
    folder = c.nodes["S"]["state"] / mgc.SPOOL_DIR
    return (
        [json.loads(f.read_text()) for f in sorted(folder.glob("*.json"))]
        if folder.exists()
        else []
    )


def report_doc(job, report=GOOD, **over):
    return {"task_id": job["task_id"], "secret": job["report_secret"], "report": report, **over}


def test_cloud_routes_need_a_signed_in_user_and_stay_404_without_the_file(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            off = await user_call(c, "GET", "/backend-api/wham/tasks/list")
            turn_on(c, "P")
            anonymous = await user_call(c, "GET", "/backend-api/wham/tasks/list", bearer=None)
            stranger = await user_call(c, "GET", "/backend-api/wham/tasks/list", "sk-ragon-nobody")
            signed = await user_call(c, "GET", "/backend-api/wham/tasks/list", ALICE)
            return off, anonymous, stranger, signed

    off, anonymous, stranger, signed = run(go())
    assert status(off) == 404 and json.loads(body(off))["error"]["code"] == "not_found"
    assert status(anonymous) == 401 and status(stranger) == 401
    assert status(signed) == 200 and json.loads(body(signed))["items"] == []


def test_a_task_is_placed_on_the_secondary_and_the_signed_report_finishes_it(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            made = await create_task(c)
            identifier = json.loads(body(made))["id"]
            (job,) = spooled(c)
            running = await user_call(c, "GET", f"/backend-api/wham/tasks/{identifier}")
            args = {"caller": "S", "key": KEY}
            first = await node_call(c, "P", "POST", mgc.REPORT_PATH, report_doc(job), **args)
            again = await node_call(c, "P", "POST", mgc.REPORT_PATH, report_doc(job), **args)
            done = await user_call(c, "GET", f"/backend-api/wham/tasks/{identifier}")
            other = await user_call(c, "GET", f"/backend-api/wham/tasks/{identifier}", BOB)
            return identifier, job, running, (first, again), done, other, c

    identifier, job, running, (first, again), done, other, c = run(go())
    assert status(running) == 200
    assert job["task_id"] == identifier and job["repo_url"] == REPO and job["prompt"] == "add y"
    assert status(first) == 200 and status(again) == 409  # once only
    assert (
        DIFF in json.dumps(json.loads(body(done)))
        or DIFF.replace("\n", "\\n") in body(done).decode()
    )
    assert status(other) == 404  # private to its creator
    file = c.nodes["S"]["state"] / mgc.SPOOL_DIR / f"{identifier}.json"
    assert stat.S_IMODE(file.stat().st_mode) == 0o600
    assert stat.S_IMODE(file.parent.stat().st_mode) == 0o700
    # The primary dropped the secret after the hand-over; only its digest stays.
    saved = json.loads((c.nodes["P"]["state"] / mgc.STATE_FILE).read_text())
    assert saved["tasks"][identifier]["secret"] is None


@pytest.mark.parametrize(
    "case", ["unsigned", "wrong_key", "stale", "stranger", "wrong_secret", "wrong_task", "junk"]
)
def test_a_report_is_refused_unless_signed_by_the_placed_node_with_the_tasks_secret(tmp_path, case):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            made = await create_task(c)
            (job,) = spooled(c)
            doc, how = report_doc(job), {"caller": "S", "key": KEY}
            if case == "unsigned":
                how["sign"] = False
            elif case == "wrong_key":
                how["key"] = OTHER_KEY
            elif case == "stale":
                how["stamp"] = time.time() - 120
            elif case == "stranger":
                how["caller"] = "Z"
            elif case == "wrong_secret":
                doc["secret"] = "x" * 30
            elif case == "wrong_task":
                doc["task_id"] = "task_nope"
            else:
                doc = {"task_id": job["task_id"], "report": GOOD, "extra": 1}
            answer = await node_call(c, "P", "POST", mgc.REPORT_PATH, doc, **how)
            after = await user_call(
                c, "GET", f"/backend-api/wham/tasks/{json.loads(body(made))['id']}"
            )
            return answer, after

    answer, after = run(go())
    assert status(answer) in (400, 401, 404)
    assert DIFF.replace("\n", "\\n") not in body(after).decode()  # nothing was stored


def test_the_node_routes_exist_for_their_role_only_and_only_with_cloud_on(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            doc = {"task_id": "t", "secret": "s", "report": GOOD}
            off = await node_call(c, "P", "POST", mgc.REPORT_PATH, doc, caller="S")
            turn_on(c, "P", "S")
            job_at_primary = await node_call(c, "P", "POST", mgc.JOB_PATH, {}, caller="S")
            report_at_secondary = await node_call(c, "S", "POST", mgc.REPORT_PATH, doc, caller="P")
            wrong_method = await node_call(c, "P", "GET", mgc.REPORT_PATH, caller="S")
            return off, job_at_primary, report_at_secondary, wrong_method

    off, job_at_primary, report_at_secondary, wrong_method = run(go())
    assert [status(x) for x in (off, job_at_primary, report_at_secondary)] == [404, 404, 404]
    assert status(wrong_method) == 405


def valid_job():
    return {
        "task_id": "task_x",
        "repo_url": REPO,
        "branch": "main",
        "setup_script": "",
        "prompt": "p",
        "report_secret": "s" * 30,
    }


def test_a_secondary_keeps_a_job_only_from_its_primary_and_only_a_good_one(tmp_path):
    job = valid_job()

    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "S")

            def send(doc, **how):
                return node_call(c, "S", "POST", mgc.JOB_PATH, doc, **{"caller": "P", **how})

            kept = await send(job)
            twice = await send(job)
            bad = [
                await send({**job, "task_id": "task_y", "repo_url": "/etc"}),
                await send({**job, "task_id": "task_z", "extra": 1}),
                await send({**job, "task_id": "../x"}),
                await send({**job, "task_id": "task_w", "report_secret": "short"}),
            ]
            unsigned = await send(job, sign=False)
            stranger = await send({**job, "task_id": "task_s"}, caller="Z")
            return kept, twice, bad, unsigned, stranger, c

    kept, twice, bad, unsigned, stranger, c = run(go())
    assert status(kept) == 200 and json.loads(body(kept)) == {"accepted": True}
    assert status(twice) == 400  # a task id is used once
    assert [status(x) for x in bad] == [400] * 4
    assert status(unsigned) == 401 and status(stranger) == 401
    assert [j["task_id"] for j in spooled(c)] == ["task_x"]


def test_a_secondary_without_the_cloud_file_does_not_take_the_job_and_the_task_fails(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P")
            await create_task(c)
            return c

    c = run(go())
    saved = json.loads((c.nodes["P"]["state"] / mgc.STATE_FILE).read_text())
    (task,) = saved["tasks"].values()
    assert spooled(c) == []
    assert task["status"] == "failed" and task["error"] == "No node took the job."
    assert task["secret"] is None


def test_a_primary_with_no_secondary_fails_the_task_and_never_runs_it_itself(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            (c.nodes["P"]["state"] / "placement.json").unlink()
            made = await create_task(c)
            return made, c

    made, c = run(go())
    saved = json.loads((c.nodes["P"]["state"] / mgc.STATE_FILE).read_text())
    (task,) = saved["tasks"].values()
    assert status(made) == 200 and task["status"] == "failed" and task["secret"] is None
    assert spooled(c) == []


def test_a_chunked_or_oversize_create_is_refused_unread(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            chunked = await user_call(
                c,
                "POST",
                "/backend-api/wham/tasks",
                doc={"x": 1},
                head="\r\nTransfer-Encoding: chunked",
            )
            big = await user_call(
                c, "POST", "/backend-api/wham/tasks", doc={"x": "y" * (mgc.CREATE_BODY_LIMIT + 1)}
            )
            return chunked, big, c

    chunked, big, c = run(go())
    assert status(chunked) == 400 and status(big) == 400
    assert not (c.nodes["P"]["state"] / mgc.STATE_FILE).exists()


@pytest.mark.parametrize("kind", ["symlink", "oversize", "deep"])
def test_cloud_switch_requires_a_bounded_regular_file(tmp_path, kind):
    switch = tmp_path / mgc.CLOUD_FILE
    value = '{"enabled":true}'
    if kind == "symlink":
        (tmp_path / "other").write_text(value)
        switch.symlink_to(tmp_path / "other")
    else:
        switch.write_text(" " * 65536 + value if kind == "oversize" else "[" * 1100 + "]" * 1100)
    assert not CloudTasks(str(tmp_path)).enabled()


def test_spool_checks_capacity_under_an_exclusive_directory_lock(tmp_path):
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled":true}')
    folder = tmp_path / mgc.SPOOL_DIR
    folder.mkdir(mode=0o700)
    fcntl = pytest.importorskip("fcntl")
    descriptor = os.open(folder, os.O_RDONLY)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        assert not CloudTasks(str(tmp_path)).spool(valid_job())
        assert not list(folder.iterdir())
    finally:
        os.close(descriptor)


def test_spool_publication_stays_in_the_checked_directory(tmp_path, monkeypatch):
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled":true}')
    folder = tmp_path / mgc.SPOOL_DIR
    original = tmp_path / "original"
    other = tmp_path / "other"
    other.mkdir(mode=0o700)
    link = os.link

    def move_before_publish(*args, **kwargs):
        folder.rename(original)
        folder.symlink_to(other, target_is_directory=True)
        return link(*args, **kwargs)

    monkeypatch.setattr(mgc.os, "link", move_before_publish)
    assert CloudTasks(str(tmp_path)).spool(valid_job())
    assert not list(other.iterdir())
    assert [entry.name for entry in original.iterdir()] == ["task_x.json"]


def test_a_disabled_primary_neither_selects_nor_dispatches(tmp_path, monkeypatch):
    async def go():
        async with cluster(tmp_path) as c:
            gate = c.nodes["P"]["gate"]

            async def never_called(*args):
                pytest.fail("disabled primary contacted a secondary")

            monkeypatch.setattr(gate.placement, "views", never_called)
            monkeypatch.setattr(gate.placement, "call", never_called)
            assert await gate.cloud_place("user") is None
            assert not await gate.cloud_launch("S", valid_job())

    run(go())


@pytest.mark.parametrize("lengths", [[b"2", b"2"], [b"+2"], [b"0_2"]])
def test_ambiguous_body_framing_is_refused_before_reading(tmp_path, lengths):
    async def go():
        async with cluster(tmp_path) as c:
            reader = asyncio.StreamReader()
            reader.feed_data(b"{}")
            reader.feed_eof()
            headers = [(b"content-length", value) for value in lengths]
            assert await c.nodes["P"]["gate"].read_capped_body(reader, headers, 20) is None
            assert await reader.read() == b"{}"

    run(go())


@pytest.mark.parametrize("field", ["branch", "task_id"])
def test_a_job_identifier_must_match_through_the_last_character(tmp_path, field):
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled":true}')
    job = valid_job()
    job[field] += "\n"
    assert not CloudTasks(str(tmp_path)).spool(job)
    assert not (tmp_path / mgc.SPOOL_DIR).exists()


def test_malformed_report_identity_is_refused_before_reading_state(tmp_path):
    cloud = CloudTasks(str(tmp_path))
    code, _ = cloud.report_call(
        "S", json.dumps(report_doc({**valid_job(), "task_id": ["x"]})).encode()
    )
    assert code == 404 and not (tmp_path / mgc.STATE_FILE).exists()


@pytest.mark.parametrize("case", ["capacity", "foreign", "directory-link", "occupied-file"])
def test_spool_refuses_an_unusable_destination_without_writing(tmp_path, monkeypatch, case):
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled":true}')
    folder = tmp_path / mgc.SPOOL_DIR
    target = tmp_path / "target"
    target.mkdir(mode=0o700)
    if case == "directory-link":
        folder.symlink_to(target, target_is_directory=True)
    else:
        folder.mkdir(mode=0o700)
    if case == "capacity":
        for i in range(mgc.SPOOL_MAX):
            (folder / f"{i}.tmp").touch()
    if case == "foreign":
        monkeypatch.setattr(mgc.os, "geteuid", lambda: folder.stat().st_uid + 1)
    if case == "occupied-file":
        (folder / "task_x.json").symlink_to(target / "absent")
    before = set(folder.iterdir())
    assert not CloudTasks(str(tmp_path)).spool(valid_job())
    assert set(folder.iterdir()) == before and not list(target.iterdir())


@pytest.mark.parametrize("case", ["environment", "whitespace", "branch"])
def test_malformed_task_input_creates_no_task(tmp_path, case):
    store = CloudTasks(str(tmp_path))
    identifier = store.add_environment("acme", REPO)
    request = json.loads(json.dumps(CREATE))
    request["new_task"]["environment_id"] = [] if case == "environment" else identifier
    if case == "whitespace":
        request["input_items"][0]["content"][0]["text"] = " "
    if case == "branch":
        request["new_task"]["branch"] = "main\n"
    code, _ = store.answer("user", "POST", "wham/tasks", {}, json.dumps(request).encode())
    assert code == 400
    assert store.load()["tasks"] == {}


EMOJI = "\U0001f600"  # four UTF-8 bytes in one character
HOSTILE_PROMPTS = {
    "over-bytes": EMOJI * 20000,  # 20000 characters but 80000 bytes
    "lone-surrogate": "add y \ud800",
}


def task_with_prompt(store, prompt):
    request = json.loads(json.dumps(CREATE))
    request["new_task"]["environment_id"] = store.add_environment("acme", REPO)
    request["input_items"][0]["content"][0]["text"] = prompt
    return store.answer("user", "POST", "wham/tasks", {}, json.dumps(request).encode())


@pytest.mark.parametrize("case", sorted(HOSTILE_PROMPTS))
def test_a_prompt_over_the_byte_bound_or_not_utf8_creates_no_task(tmp_path, case):
    store = CloudTasks(str(tmp_path))
    code, _ = task_with_prompt(store, HOSTILE_PROMPTS[case])
    assert code == 400
    assert store.load()["tasks"] == {}


def test_a_prompt_exactly_at_the_byte_bound_is_still_accepted(tmp_path):
    store = CloudTasks(str(tmp_path))
    code, _ = task_with_prompt(store, EMOJI * (mgc.PROMPT_LIMIT // 4))
    assert code != 400
    assert len(store.load()["tasks"]) == 1


@pytest.mark.parametrize("case", sorted(HOSTILE_PROMPTS))
def test_a_secondary_refuses_a_job_whose_prompt_is_over_the_byte_bound(tmp_path, case):
    job = {**valid_job(), "prompt": HOSTILE_PROMPTS[case]}
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    assert CloudTasks(str(tmp_path)).spool(
        valid_job()
    )  # control: the gate is on and takes a good job
    assert not CloudTasks.job_ok(job)
    assert not CloudTasks(str(tmp_path)).spool({**job, "task_id": "task_y"})
    kept = {f.stem for f in (tmp_path / mgc.SPOOL_DIR).iterdir()}
    assert kept == {"task_x"}  # the control job only: nothing was written for the hostile one
