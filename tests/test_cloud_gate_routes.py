"""Cloud tasks wired into the gate (remote sessions RS4 follow-up, spec 7.5, RS-1).

Two real gates on loopback with test certificates (the placement tests' cluster): a primary `P` and a
secondary `S`. The user routes, the primary's placement and the signed node-to-node routes run for
real; the node's runner is a stand-in (the test plays the node and reports by a signed call). No
network beyond loopback, no account, no model, no container.
"""

import asyncio
import hashlib
import json
import os
import stat
import sys
import time
from unittest.mock import AsyncMock

import pytest
from test_model_gate_placement import ALICE, BOB, KEY, OTHER_KEY, cluster, node_call, run
from test_model_gate_router_wiring import set_rules
from test_model_gate_session_ws import body, status

from dreamference.remote.cloud_job_consumer import default_report_sender
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_cloud import CloudTasks
from dreamference.vllm_server.model_gate_service import ModelGateService

SPOOL_POSIX = (
    "a secondary keeps its spool with fcntl and directory descriptors, which Windows lacks"
)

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


@pytest.mark.parametrize(
    ("rule", "group", "expected"),
    [
        ({"reservedUser": "other"}, None, "free"),
        ({"reservedUser": "member"}, None, "preferred"),
        ({"reservedGroup": "render"}, None, "free"),
        ({"reservedGroup": "render"}, "render", "preferred"),
        ({"accepts": False, "reservedGroup": "render"}, "render", "free"),
        ({"reservedUser": "other", "reservedGroup": "render"}, "render", "free"),
    ],
)
def test_cloud_placement_ranks_only_eligible_secondaries(
    tmp_path, monkeypatch, rule, group, expected
):
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}', encoding="utf-8")
    gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))
    config = mgp.Config("primary", mgp.PRIMARY, 12, rules={"preferred": rule})
    views = [
        mgp.View("primary", True, True, True, 0.0, None),
        mgp.View("preferred", False, True, True, 0.1, None),
        mgp.View("free", False, True, True, 0.5, None),
    ]
    monkeypatch.setattr(gate.placement, "config", lambda: config)
    monkeypatch.setattr(gate.placement, "views", AsyncMock(return_value=views))
    monkeypatch.setattr(gate.placement, "last_table", lambda: {"member": "preferred"})
    requested = {"group": group} if group else {}
    assert run(gate.cloud_place("member", **requested)) == expected


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_cloud_submission_uses_the_authenticated_placement_group(tmp_path, monkeypatch):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            set_rules(c, {"S": {"reservedUser": "alice", "reservedGroup": "render"}})
            gate = c.nodes["P"]["gate"]
            original = gate.auth.fetch
            group_lookups = []

            async def fetch(path, bearer=None):
                if path == "/oauth/userinfo?include=placement_group":
                    group_lookups.append(path)
                    status, info = await original("/oauth/userinfo", bearer)
                    return status, {**info, "placement_group": "render"}
                return await original(path, bearer)

            monkeypatch.setattr(gate.auth, "fetch", fetch)
            await gate.auth.lookup(ALICE)  # Normal authentication has no placement group.
            made = await create_task(c)
            assert len(group_lookups) == 1
            return json.loads(body(made))["id"], spooled(c)

    identifier, jobs = run(go())
    assert [job["task_id"] for job in jobs] == [identifier]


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


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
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
@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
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


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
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


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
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


# -- red-team fixes (D5 spool, D7, D8, D9, D10) -------------------------------------------------


def plain_cloud(tmp_path):
    (tmp_path / "cloud.json").write_text('{"enabled": true}')
    return CloudTasks(str(tmp_path))


JOB = {
    "repo_url": REPO,
    "branch": "main",
    "setup_script": "",
    "prompt": "p",
    "report_secret": "s" * 30,
}


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_job_call_replayed_after_the_runner_took_the_file_is_not_spooled_again(tmp_path):
    c = plain_cloud(tmp_path)
    job = {**JOB, "task_id": "t9"}
    assert c.spool(job)
    (tmp_path / mgc.SPOOL_DIR / "t9.json").unlink()  # the runner took it
    assert not c.spool(job)
    assert c.spool({**JOB, "task_id": "t10"})


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_spool_marker_is_dropped_once_the_task_cannot_be_alive(tmp_path):
    now = [1000.0]
    c = plain_cloud(tmp_path)
    c.clock = lambda: now[0]
    assert c.spool({**JOB, "task_id": "t1"})
    marker = tmp_path / mgc.SPOOL_DIR / "t1.seen"
    os.utime(marker, (now[0] - mgc.JOB_LIMIT_S - 5, now[0] - mgc.JOB_LIMIT_S - 5))
    assert c.spool({**JOB, "task_id": "t2"})
    assert not marker.exists()


def test_ids_and_branches_with_a_trailing_newline_are_refused(tmp_path):
    c = plain_cloud(tmp_path)
    for name in ("abc\n", "abc\r\n"):
        assert not mgc.ID_RE.fullmatch(name)
        assert not mgc.ID_RE.match(name)
        assert c.spool({**JOB, "task_id": name}) is False
    assert not mgc.BRANCH_RE.fullmatch("main\n")
    assert not mgc.BRANCH_RE.match("main\n")
    assert c.spool({**JOB, "task_id": "t1", "branch": "main\n"}) is False
    assert not mgc.repo_url_ok("https://forge.example/a/b.git\n")
    assert not mgc.repo_url_ok("git@forge.example:a/b.git\n")


def test_a_report_with_a_task_id_that_is_not_text_is_refused_not_raised(tmp_path):
    c = plain_cloud(tmp_path)
    for bad in (5, ["a"], {"a": 1}, 1.5, True, None):
        raw = json.dumps({"task_id": bad, "secret": "x" * 30, "report": {}}).encode()
        assert c.report_call("S1", raw)[0] in (400, 404)


def task_body(env):
    item = {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}
    return json.dumps({"new_task": {"environment_id": env}, "input_items": [item]}).encode()


def test_finished_tasks_make_way_so_a_user_is_never_locked_out(tmp_path):
    c = plain_cloud(tmp_path)
    env = c.add_environment("repo", REPO)
    state = c.load()
    for i in range(mgc.TASKS_PER_USER):
        state["tasks"][f"t{i}"] = {
            "id": f"t{i}",
            "user": "alice",
            "status": mgc.COMPLETED,
            "created_at": 100.0 + i,
            "environment_id": env,
        }
    state["tasks"]["bob1"] = {"id": "bob1", "user": "bob", "status": mgc.COMPLETED, "created_at": 1}
    c.save(state)
    code, doc = c.create("alice", c.load(), task_body(env))
    assert code == 200, doc
    after = c.load()["tasks"]
    mine = [t for t in after.values() if t["user"] == "alice"]
    assert len(mine) == mgc.TASKS_PER_USER and "t0" not in after and "t1" in after
    assert "bob1" in after


def test_unfinished_tasks_are_never_dropped_to_make_room(tmp_path):
    c = plain_cloud(tmp_path)
    env = c.add_environment("repo", REPO)
    state = c.load()
    for i in range(mgc.TASKS_PER_USER):
        state["tasks"][f"t{i}"] = {
            "id": f"t{i}",
            "user": "alice",
            "status": mgc.RUNNING,
            "created_at": 100.0 + i,
            "environment_id": env,
        }
    c.save(state)
    code, _ = c.create("alice", c.load(), task_body(env))
    assert code == mgc.HTTP_TOO_MANY
    assert len(c.load()["tasks"]) == mgc.TASKS_PER_USER


def test_deeply_nested_json_is_a_bad_request_not_a_crash(tmp_path):
    c = plain_cloud(tmp_path)
    deep = b"[" * 100_000
    assert c.create("alice", c.load(), deep)[0] == 400
    assert c.report_call("S1", deep)[0] == 400


def test_a_refused_task_request_drops_no_history(tmp_path):
    c = plain_cloud(tmp_path)
    env = c.add_environment("repo", REPO)
    state = c.load()
    for i in range(mgc.ACTIVE_PER_USER):
        state["tasks"][f"a{i}"] = {
            "id": f"a{i}",
            "user": "alice",
            "status": mgc.RUNNING,
            "created_at": 500.0 + i,
        }
    for i in range(mgc.TASKS_PER_USER - mgc.ACTIVE_PER_USER):
        state["tasks"][f"d{i}"] = {
            "id": f"d{i}",
            "user": "alice",
            "status": mgc.COMPLETED,
            "created_at": 100.0 + i,
        }
    c.save(state)
    code, _ = c.create("alice", c.load(), task_body(env))
    assert code == mgc.HTTP_TOO_MANY
    assert len(c.load()["tasks"]) == mgc.TASKS_PER_USER


def test_the_regexes_themselves_refuse_a_trailing_newline():
    from dreamference.remote import cloud_task_rules as rules

    for name in ("ID_RE", "BRANCH_RE"):
        assert not getattr(rules, name).match("abc\n")
    assert not rules.SCP_RE.match("git@h.example:a/b.git\n")
    assert not rules.URL_RE.match("https://h.example/a/b.git\n")


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_failed_spool_write_leaves_no_marker_so_the_retry_is_taken(tmp_path, monkeypatch):
    c = plain_cloud(tmp_path)
    real = os.link

    def broken(*args, **kwargs):
        raise OSError("disk full")

    monkeypatch.setattr(os, "link", broken)
    assert c.spool({**JOB, "task_id": "t1"}) is False
    assert not (tmp_path / mgc.SPOOL_DIR / "t1.seen").exists()
    monkeypatch.setattr(os, "link", real)
    assert c.spool({**JOB, "task_id": "t1"}) is True


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_cleanup_failure_after_the_final_link_keeps_the_marker_and_the_job(tmp_path, monkeypatch):
    c = plain_cloud(tmp_path)
    real = os.unlink

    def failing(path, *args, **kwargs):
        if str(path).endswith(".tmp"):
            raise OSError("cleanup failed")
        return real(path, *args, **kwargs)

    monkeypatch.setattr(mgc.os, "unlink", failing)
    assert c.spool({**JOB, "task_id": "t1"}) is True  # the link was the publication
    spool = tmp_path / mgc.SPOOL_DIR
    assert (spool / "t1.json").exists()
    assert (spool / "t1.seen").exists()
    monkeypatch.setattr(mgc.os, "unlink", real)
    for leftover in spool.glob("*.tmp"):  # cleanup recovered; only the replay marker will remain
        leftover.unlink()
    (spool / "t1.json").unlink()  # the runner took the job
    assert c.spool({**JOB, "task_id": "t1"}) is False  # the replay is still refused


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


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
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
    assert sorted(entry.name for entry in original.iterdir()) == ["task_x.json", "task_x.seen"]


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
@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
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


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_full_marker_table_refuses_the_spool_and_nothing_is_written(tmp_path, monkeypatch):
    c = plain_cloud(tmp_path)
    monkeypatch.setattr(mgc, "SEEN_MAX", 2)
    assert c.spool({**JOB, "task_id": "a1"})
    assert c.spool({**JOB, "task_id": "a2"})
    assert not c.spool({**JOB, "task_id": "a3"})
    assert not (tmp_path / mgc.SPOOL_DIR / "a3.json").exists()


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_planted_symlink_marker_is_never_followed(tmp_path):
    c = plain_cloud(tmp_path)
    assert c.spool({**JOB, "task_id": "a0"})  # makes the folder
    spool = tmp_path / mgc.SPOOL_DIR
    target = tmp_path / "victim"
    target.write_text("keep")
    (spool / "a1.seen").symlink_to(target)
    assert not c.spool({**JOB, "task_id": "a1"})
    assert target.read_text() == "keep" and not (spool / "a1.json").exists()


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
@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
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


# -- the caller is checked before its body is read -----------------------------------------------


async def head_then_wait(c, to, path, how):
    """Sends a node call's head that announces the largest body, and `how["sent"]` of that body.

    Returns the whole answer: a gate that waits for the rest of the body does not answer in time.
    """
    limit = mgc.REPORT_BODY_LIMIT if path == mgc.REPORT_PATH else mgc.JOB_BODY_LIMIT
    lines = [f"POST {path} HTTP/1.1", "Host: localhost", f"Content-Length: {limit}"]
    signed = mgp.NodeCall.headers(
        how.get("key", KEY), how["caller"], "POST", how.get("signed_path", path), b"{}", how["now"]
    )
    lines += [f"{n}: {v}" for n, v in signed if n not in how.get("without", ())]
    lines += how.get("extra", [])
    port = c.nodes[to]["port"]
    if how.get("plain"):
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
    else:
        target = mgp.Target(to, "127.0.0.1", port, c.cas[to], "localhost")
        reader, writer = await asyncio.open_connection(
            "127.0.0.1", port, ssl=target.context(), server_hostname="localhost"
        )
    try:
        writer.write(("\r\n".join(lines) + "\r\n\r\n").encode() + how.get("sent", b""))
        await writer.drain()
        return await asyncio.wait_for(reader.read(), 5)
    finally:
        writer.close()


DIGEST = mgp.DIGEST_HEADER.decode()
UNREAD = {
    "unsigned": {
        "without": tuple(
            h.decode()
            for h in (mgp.NODE_HEADER, mgp.TIME_HEADER, mgp.MAC_HEADER, mgp.DIGEST_HEADER)
        )
    },
    "no_digest": {"without": (DIGEST,)},
    "another_digest": {"without": (DIGEST,), "extra": [f"{DIGEST}: {'0' * 64}"]},
    "digest_not_hex": {"without": (DIGEST,), "extra": [f"{DIGEST}: {'z' * 64}"]},
    "wrong_key": {"key": OTHER_KEY},
    "stranger": {"caller": "Z"},
    "stale": {"age": 120},
    "another_route": {"signed_path": mgp.PLACE_PATH},
    "plain_http": {"plain": True},
    "sends_some": {"key": OTHER_KEY, "sent": b"x" * 200_000},
}


@pytest.mark.parametrize("case", sorted(UNREAD))
@pytest.mark.parametrize("to", ["P", "S"])
def test_a_node_call_is_refused_before_its_body_is_read(tmp_path, monkeypatch, to, case):
    path, caller = (mgc.REPORT_PATH, "S") if to == "P" else (mgc.JOB_PATH, "P")
    reads = []

    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            gate = c.nodes[to]["gate"]
            real = gate.read_capped_body

            def watched(*args):
                reads.append(args)
                return real(*args)

            monkeypatch.setattr(gate, "read_capped_body", watched)
            how = {"caller": caller, **UNREAD[case]}
            how["now"] = time.time() - how.get("age", 0)
            return await head_then_wait(c, to, path, how)

    assert status(run(go())) == 401
    assert reads == []


@pytest.mark.parametrize("sent", [b"", b"x" * 200_000], ids=["head_only", "sends_some"])
@pytest.mark.parametrize("path", [mgc.REPORT_PATH, mgc.JOB_PATH])
@pytest.mark.parametrize("to", ["P", "S"])
def test_plain_http_from_another_machine_is_refused_before_the_body(
    tmp_path, monkeypatch, to, path, sent
):
    """The dispatcher's own HTTPS rule answers first there, and it must not wait for the body."""
    drained = []

    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            gate = c.nodes[to]["gate"]
            monkeypatch.setattr(gate, "is_loopback", lambda peer: False)
            real = gate.drain

            def watched(*args):
                drained.append(args)
                return real(*args)

            monkeypatch.setattr(gate, "drain", watched)
            monkeypatch.setattr(gate, "read_capped_body", None)
            caller = "S" if to == "P" else "P"
            how = {"caller": caller, "now": time.time(), "plain": True, "sent": sent}
            return await head_then_wait(c, to, path, how)

    answer = run(go())  # `head_then_wait` gives the whole exchange 5 s; the old drain took 30 s
    assert status(answer) == 403
    assert json.loads(body(answer))["error"]["code"] == "https_required"
    assert drained == []


def test_a_signed_node_call_with_another_body_is_refused_and_a_replayed_head_is_not_read(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "S")
            gate, config = c.nodes["S"]["gate"], c.nodes["S"]["gate"].placement.config()
            data = json.dumps(valid_job()).encode()
            signed = mgp.NodeCall.headers(KEY, "P", "POST", mgc.JOB_PATH, data, time.time())
            headers = [(n.encode(), v.encode()) for n, v in signed]
            headers.append((b"content-length", str(len(data)).encode()))
            assert dict(headers)[mgp.DIGEST_HEADER].decode() == hashlib.sha256(data).hexdigest()

            class Tls:
                def get_extra_info(self, name):
                    return object() if name == "ssl_object" else None

            async def read(sent):
                reader = asyncio.StreamReader()
                reader.feed_data(sent)
                reader.feed_eof()
                request = ("POST", mgc.JOB_PATH, headers)
                return await gate.read_signed_body(reader, Tls(), request, config), reader

            other, _ = await read(b"y" * len(data))
            replayed, reader = await read(data)
            left = await reader.read()
            gate.placement.seen.clear()
            good, _ = await read(data)
            return other, replayed, left == data, good == ("P", data)

    assert run(go()) == (None, None, True, True)


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_a_report_at_the_size_limit_from_the_placed_node_is_still_read_whole(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            await create_task(c)
            (job,) = spooled(c)
            raw = json.dumps(report_doc(job)).encode()
            raw += b" " * (mgc.REPORT_BODY_LIMIT - len(raw))
            return await node_call(c, "P", "POST", mgc.REPORT_PATH, caller="S", raw=raw)

    assert status(run(go())) == 200


# -- nodes of two versions, while they are updated one after the other -----------------------------


def make_older(c, monkeypatch, *names):
    """Makes these nodes speak as before 0.9.12: no digest sent, none named, none looked at."""
    real = mgp.NodeCall.headers

    def headers(key, caller, *rest):
        sent = real(key, caller, *rest)
        return [(n, v) for n, v in sent if n != DIGEST] if caller in names else sent

    monkeypatch.setattr(mgp.NodeCall, "headers", staticmethod(headers))
    for name in names:
        gate = c.nodes[name]["gate"]

        def status_document(*args, gate=gate, real=gate.placement.status_document, **more):
            document = real(*args, **more)
            document.pop("signed_digest", None)
            return document

        async def read_signed_body(reader, writer, request, config, gate=gate):
            method, route, sent = request
            reporting = route == mgc.REPORT_PATH
            limit = mgc.REPORT_BODY_LIMIT if reporting else mgc.JOB_BODY_LIMIT
            data = await gate.read_capped_body(reader, sent, limit)
            if data is None or writer.get_extra_info("ssl_object") is None:
                return None
            caller = gate.placement.verify_call(config, (method, route, data), dict(sent))
            return None if caller is None else (caller, data)

        monkeypatch.setattr(gate.placement, "status_document", status_document)
        monkeypatch.setattr(gate, "read_signed_body", read_signed_body)


@pytest.mark.parametrize("to", ["P", "S"])
def test_a_known_legacy_node_is_refused_before_its_body_is_read(tmp_path, monkeypatch, to):
    path, caller = (mgc.REPORT_PATH, "S") if to == "P" else (mgc.JOB_PATH, "P")
    reads = []

    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            make_older(c, monkeypatch, caller)
            primary = c.nodes["P"]["gate"].placement
            await primary.views(primary.config())  # warm the status cache over pinned TLS
            gate = c.nodes[to]["gate"]
            read = gate.read_capped_body

            async def watched(*args):
                reads.append(args)
                return await read(*args)

            monkeypatch.setattr(gate, "read_capped_body", watched)
            return await node_call(c, to, "POST", path, caller=caller, raw=b"{}")

    answer = run(go())
    assert reads == []
    assert status(answer) == 401


@pytest.mark.parametrize(
    ("older", "report_status", "task_status"),
    [
        ("", 200, "completed"),
        ("P", None, "failed"),
        ("S", 401, "in_progress"),
        ("PS", 200, "completed"),
    ],
    ids=["neither", "primary", "secondary", "both"],
)
@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_cloud_calls_between_old_and_updated_nodes(
    tmp_path, monkeypatch, older, report_status, task_status
):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            primary = CloudTasks(str(c.nodes["P"]["state"]))
            sent = None
            with monkeypatch.context() as legacy:
                make_older(c, legacy, *older)
                await create_task(c)
                jobs = spooled(c)
                assert len(jobs) == (0 if report_status is None else 1)
                if jobs:
                    state = c.nodes["S"]["state"]
                    doc = report_doc(jobs[0])
                    sent = await asyncio.to_thread(default_report_sender, state, doc)
                (task,) = primary.load()["tasks"].values()
                assert (sent, task["status"]) == (report_status, task_status)
            if report_status == 401:
                # Retry the same report once the secondary sends the signed digest.
                assert await asyncio.to_thread(default_report_sender, state, doc) == 200
                (task,) = primary.load()["tasks"].values()
                assert task["status"] == "completed"

    run(go())


# -- a node call before its body ---------------------------------------------------------------


async def announce(c, headers, *, tls=True, length=mgc.REPORT_BODY_LIMIT, wait=3):
    """Send a report call's head and no body; the gate's answer, or b"" when it waits for it."""
    node = c.nodes["P"]
    target = mgp.Target("P", "127.0.0.1", node["port"], c.cas["P"], "localhost")
    over = {"ssl": target.context(), "server_hostname": "localhost"} if tls else {}
    reader, writer = await asyncio.open_connection("127.0.0.1", node["port"], **over)
    lines = [f"POST {mgc.REPORT_PATH} HTTP/1.1", "Host: localhost"]
    lines += [f"{n}: {v}" for n, v in headers]
    lines += [f"Content-Length: {length}", "Connection: close"]
    writer.write(("\r\n".join(lines) + "\r\n\r\n").encode())
    await writer.drain()
    try:
        return await asyncio.wait_for(reader.read(200), wait), writer
    except TimeoutError:
        return b"", writer


def signed(caller="S", stamp=None):
    return mgp.NodeCall.headers(KEY, caller, "POST", mgc.REPORT_PATH, b"", stamp or time.time())


@pytest.mark.parametrize("case", ["unsigned", "stranger", "stale", "plain"])
def test_a_report_body_is_not_read_for_a_caller_that_cannot_be_a_node(tmp_path, case):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P")
            headers = {
                "unsigned": [],
                "stranger": signed("Z"),
                "stale": signed(stamp=time.time() - 120),
                "plain": signed(),
            }[case]
            answer, writer = await announce(c, headers, tls=case != "plain")
            writer.close()
            return answer

    answer = run(go())
    assert answer and status(answer) == 401


def test_only_a_few_report_bodies_are_held_at_once(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P")
            held = [await announce(c, signed(stamp=time.time() + i), wait=0.3) for i in range(2)]
            third = await announce(c, signed(stamp=time.time() + 2))
            for _, writer in [*held, third]:
                writer.close()
            return [a for a, _ in held], third[0]

    held, third = run(go())
    assert held == [b"", b""]
    assert third and status(third) == 503


# -- the per-node rules ------------------------------------------------------------------------


def set_rule(c, rule):
    path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
    data = json.loads(path.read_text())
    data["rules"] = {"S": rule}
    path.write_text(json.dumps(data))


RULES = [{"accepts": False}, {"reservedUser": "bob"}, {"reservedGroup": "ops"}]


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
@pytest.mark.parametrize("rule", RULES)
def test_a_task_is_not_placed_on_a_node_the_rules_keep_from_the_member(tmp_path, rule):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            set_rule(c, rule)
            made = await create_task(c)
            path = f"/backend-api/wham/tasks/{json.loads(body(made))['id']}"
            return await user_call(c, "GET", path, ALICE), spooled(c)

    after, jobs = run(go())
    assert jobs == [] and b"No node took the job." in after


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
@pytest.mark.parametrize("change", ["rule", "maintenance"])
def test_the_rules_are_applied_again_when_the_task_is_handed_over(tmp_path, change):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            gate = c.nodes["P"]["gate"]
            place = gate.cloud_place

            async def place_then_change(user, **asked):
                node = await place(user, **asked)
                assert node == "S"
                if change == "rule":
                    set_rule(c, {"accepts": False})
                else:
                    (c.nodes["P"]["state"] / mgp.MAINTENANCE_FILE).write_text('{"active": true}')
                return node

            gate.cloud_place = place_then_change
            await create_task(c)
            return spooled(c)

    assert run(go()) == []


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_no_task_is_placed_while_the_primary_is_under_maintenance(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            (c.nodes["P"]["state"] / mgp.MAINTENANCE_FILE).write_text('{"active": true}')
            return await c.nodes["P"]["gate"].cloud_place("alice")

    assert run(go()) is None


def set_remote_sessions(state, enabled):
    (state / mgc.FEATURES_FILE).write_text(
        f"[features]\nremote_sessions = {str(enabled).lower()}\n", encoding="utf-8"
    )


@pytest.mark.skipif(sys.platform == "win32", reason=SPOOL_POSIX)
def test_requested_attempts_finish_independently_under_one_cloud_task(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            turn_on(c, "P", "S")
            set_remote_sessions(c.nodes["P"]["state"], True)
            payload = {**CREATE, "new_task": {"environment_id": environment(c)}}
            payload["metadata"] = {"best_of_n": 2}
            path = "/backend-api/wham/tasks"
            made = await user_call(c, "POST", path, doc=payload)
            assert status(made) == 200
            identifier = json.loads(body(made))["id"]
            await asyncio.gather(*c.nodes["P"]["gate"].cloud_jobs)
            main, sibling = sorted(spooled(c), key=lambda job: job["task_id"] != identifier)
            assert main["task_id"] == identifier != sibling["task_id"]

            async def get(url, bearer=ALICE):
                result = await user_call(c, "GET", url, bearer)
                assert status(result) == 200
                return json.loads(body(result))

            detail_url = f"{path}/{identifier}"
            pending = (await get(detail_url))["current_assistant_turn"]
            sibling_url = f"{detail_url}/turns/{pending['id']}/sibling_turns"
            (other,) = (await get(sibling_url))["sibling_turns"]
            assert pending["sibling_turn_ids"] == [other["id"]]
            assert (pending["attempt_placement"], other["attempt_placement"]) == (0, 1)
            assert pending["turn_status"] == other["turn_status"] == mgc.RUNNING
            assert status(await user_call(c, "GET", sibling_url, BOB)) == 404

            async def finish(job, result):
                return await node_call(c, "P", "POST", mgc.REPORT_PATH, result, caller="S", key=KEY)

            alternate = {**GOOD, "diff": DIFF.replace("+y", "+second")}
            assert status(await finish(sibling, report_doc(sibling, alternate))) == 200
            after_sibling = (await get(detail_url))["current_assistant_turn"]
            assert after_sibling == pending
            (completed_sibling,) = (await get(sibling_url))["sibling_turns"]
            assert completed_sibling["id"] == other["id"]
            assert completed_sibling["turn_status"] == mgc.COMPLETED
            assert completed_sibling["output_items"][-1]["output_diff"]["diff"] == alternate["diff"]
            assert status(await finish(main, report_doc(main, GOOD))) == 200

            done = await get(detail_url)
            assert done["current_assistant_turn"]["id"] == pending["id"]
            assert done["current_assistant_turn"]["turn_status"] == mgc.COMPLETED
            assert done["current_diff_task_turn"]["output_items"][-1]["output_diff"]["diff"] == DIFF
            assert (await get(sibling_url))["sibling_turns"] == [completed_sibling]
            (listed,) = (await get(f"{path}/list"))["items"]
            assert listed["id"] == identifier
            assert listed["task_status_display"]["latest_turn_status_display"][
                "sibling_turn_ids"
            ] == [other["id"]]

    run(go())


def test_the_attempts_of_a_task_are_browsed_from_any_of_them_and_only_with_the_switch(tmp_path):
    cloud = plain_cloud(tmp_path)
    set_remote_sessions(tmp_path, True)
    request = json.loads(task_body(cloud.add_environment("repo", REPO)))
    request["metadata"] = {"best_of_n": 3}
    _, made = cloud.answer("alice", "POST", "wham/tasks", {}, json.dumps(request).encode())
    detail = f"wham/tasks/{made['id']}"

    def read(route, user="alice"):
        return cloud.answer(user, "GET", route, {}, b"")

    def shown():
        (listed,) = read("wham/tasks/list")[1]["items"]
        display = listed["task_status_display"]["latest_turn_status_display"]
        main = read(detail)[1]["current_assistant_turn"]
        assert display["sibling_turn_ids"] == main["sibling_turn_ids"]
        return [main["id"], *main["sibling_turn_ids"]]

    turns = shown()
    assert len(turns) == 3
    for turn in turns:
        route = f"{detail}/turns/{turn}/sibling_turns"
        code, answer = read(route)
        assert code == 200
        assert [row["id"] for row in answer["sibling_turns"]] == [t for t in turns if t != turn]
        assert read(route, "bob")[0] == 404
    assert read(f"{detail}/turns/unknown/sibling_turns")[0] == 404

    set_remote_sessions(tmp_path, False)
    assert shown() == turns[:1]
    for turn in turns:
        assert read(f"{detail}/turns/{turn}/sibling_turns") == (200, {"sibling_turns": []})
    set_remote_sessions(tmp_path, True)
    assert shown() == turns


@pytest.mark.parametrize("first", [mgc.RUNNING, mgc.FAILED, mgc.COMPLETED])
def test_an_attempt_keeps_its_number_when_an_earlier_one_has_no_patch(tmp_path, first):
    """Patch 0054 counts every attempt the gate lists, so the gate must list the patchless ones."""
    cloud = plain_cloud(tmp_path)
    set_remote_sessions(tmp_path, True)
    request = json.loads(task_body(cloud.add_environment("repo", REPO)))
    request["metadata"] = {"best_of_n": 3}
    _, made = cloud.answer("alice", "POST", "wham/tasks", {}, json.dumps(request).encode())
    state = cloud.load()
    root = state["tasks"][made["id"]]
    second, third = (state["tasks"][job] for job in root["sibling_job_ids"])
    root["status"] = first
    second.update(status=mgc.FAILED, error="no node took it")
    third.update(status=mgc.COMPLETED, diff=DIFF)
    cloud.save(state)

    detail = f"wham/tasks/{made['id']}"
    _, details = cloud.answer("alice", "GET", detail, {}, b"")
    main = details["current_assistant_turn"]
    assert details["current_diff_task_turn"] is None
    _, answer = cloud.answer("alice", "GET", f"{detail}/turns/{main['id']}/sibling_turns", {}, b"")
    turns = [main, *answer["sibling_turns"]]
    assert [turn["attempt_placement"] for turn in turns] == [0, 1, 2]
    patches = [[i for i in turn["output_items"] if i["type"] == "pr"] for turn in turns]
    assert [len(patch) for patch in patches] == [0, 0, 1]
    assert patches[2][0]["output_diff"]["diff"] == DIFF


@pytest.mark.parametrize(
    ("enabled", "metadata", "count"),
    [
        (True, {}, 1),
        (True, {"best_of_n": 1}, 1),
        (True, {"best_of_n": 2}, 2),
        (True, {"best_of_n": 3}, 3),
        (True, {"best_of_n": 4}, 4),
        (True, {"best_of_n": 0}, 0),
        (True, {"best_of_n": 5}, 0),
        (True, {"best_of_n": True}, 0),
        (True, {"best_of_n": "2"}, 0),
        (None, {"best_of_n": 2}, 1),
        (False, {"best_of_n": 2}, 1),
    ],
)
def test_cloud_attempt_count_respects_switch_and_limits(tmp_path, enabled, metadata, count):
    cloud = plain_cloud(tmp_path)
    if enabled is not None:
        set_remote_sessions(tmp_path, enabled)
    env = cloud.add_environment("repo", REPO)
    request = json.loads(task_body(env))
    if metadata:
        request["metadata"] = metadata
    code, response = cloud.answer("alice", "POST", "wham/tasks", {}, json.dumps(request).encode())
    assert code == (200 if count else 400)
    assert len(cloud.load()["tasks"]) == count
    if count == 1:
        path = f"wham/tasks/{response['id']}"
        _, details = cloud.answer("alice", "GET", path, {}, b"")
        assert details["current_assistant_turn"]["sibling_turn_ids"] == []


def test_cloud_attempt_admission_never_saves_a_partial_group(tmp_path):
    cloud = plain_cloud(tmp_path)
    env = cloud.add_environment("repo", REPO)
    first, _ = cloud.create("alice", cloud.load(), task_body(env))
    assert first == 200
    before = cloud.load()
    set_remote_sessions(tmp_path, True)
    request = json.loads(task_body(env))
    request["metadata"] = {"best_of_n": 4}
    code, _ = cloud.create("alice", cloud.load(), json.dumps(request).encode())
    assert code == mgc.HTTP_TOO_MANY
    assert cloud.load() == before
