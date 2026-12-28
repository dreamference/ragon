"""The sign-in of one cloud task (tracker #1337): good for its model calls, here, while it runs.

Two real gates on loopback (the placement tests' cluster). Each attack takes a token that works and
changes one thing: the task ended, the time ran out, another task's, another machine, another route.
"""

import asyncio
import json

import pytest
from test_cloud_gate_routes import (
    CREATE,
    GOOD,
    create_task,
    environment,
    set_remote_sessions,
    spooled,
    turn_on,
    user_call,
)
from test_model_gate_placement import ALICE, cluster, run
from test_model_gate_session_ws import body, status

from dreamference.node.group_endpoint.forward_request import ForwardRequest
from dreamference.remote.cloud_task_relay import START_CALLS
from dreamference.vllm_server import model_gate_auth as auth
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

ASK = {"model": "qwen", "input": "hello"}
CALL = ("POST", "/v1/responses")
OTHER_ROUTES = [
    ("GET", "/backend-api/wham/tasks/list"),
    ("POST", "/backend-api/wham/tasks"),
    ("GET", "/backend-api/wham/environments"),
    ("GET", "/backend-api/wham/usage"),
    ("GET", "/oauth/userinfo"),
    ("POST", "/v1/messages"),
    ("POST", "/v1/embeddings"),
    ("POST", "/v1/responses/compact"),
    ("POST", "/v1/responses//"),
    ("GET", "/v1/responses/"),
    ("POST", "/v1/embeddings/"),
    ("POST", "/v1//responses"),
    ("GET", "/v1/responses"),
    ("DELETE", "/v1/responses"),
    ("POST", "/v1/load_lora_adapter"),
    ("POST", "/v1/responses?api_key=x"),
]


class Engine:
    """Records what the gate lets through."""

    def __init__(self):
        self.calls = []

    async def serve(self, reader, writer):
        head = (await reader.readuntil(b"\r\n\r\n")).decode()
        self.calls.append(tuple(head.split(" ")[:2]))
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
        await writer.drain()
        writer.close()


class Rig:
    """The primary with one running task of its own, and an engine behind it."""

    def __init__(self, c, engine):
        self.c, self.engine = c, engine
        self.gate = c.nodes["P"]["gate"]
        self.state = c.nodes["P"]["state"]
        self.store = CloudTasks(str(self.state))

    async def task(self):
        """A new running task: its job as the runner gets it."""
        known = {job["task_id"] for job in spooled(self.c, "P")}
        assert status(await create_task(self.c, held_by=None)) == 200
        (job,) = [job for job in spooled(self.c, "P") if job["task_id"] not in known]
        return job

    async def ask(self, token, call=CALL, head=""):
        return await user_call(self.c, *call, token, ASK, head)


def on_rig(tmp_path, attack):
    async def go():
        async with cluster(tmp_path) as c:
            engine = Engine()
            server = await asyncio.start_server(engine.serve, "127.0.0.1", 0)
            c.nodes["P"]["gate"].upstream = server.sockets[0].getsockname()[:2]
            turn_on(c, "P")
            try:
                await attack(Rig(c, engine))
            finally:
                server.close()

    run(go())


def test_a_running_tasks_token_asks_the_model_for_its_sender(tmp_path):
    async def attack(rig):
        lines = []
        rig.gate.log = lines.append
        token = (await rig.task())[mgc.MODEL_TOKEN]
        assert status(await rig.ask(token)) == 200
        assert status(await rig.ask(token, ("POST", "/v1/chat/completions"))) == 200
        # One slash at the end is the same route: the gate drops it before it judges the call.
        assert status(await rig.ask(token, ("POST", "/v1/responses/"))) == 200
        assert [path for _, path in rig.engine.calls] == [
            "/v1/responses",
            "/v1/chat/completions",
            "/v1/responses",
        ]
        assert any("user=alice" in line and "/v1/responses" in line for line in lines)
        assert token not in "\n".join(lines)
        caller = rig.store.model_caller(token, {"P"})
        assert caller == {"user": "alice", "account": "id-alice"}

    on_rig(tmp_path, attack)


@pytest.mark.parametrize("report", [GOOD, {"status": "failed", "error": "no"}])
def test_a_token_ends_with_its_task(tmp_path, report):
    async def attack(rig):
        job = await rig.task()
        token = job[mgc.MODEL_TOKEN]
        assert status(await rig.ask(token)) == 200
        done = rig.store.report("P", job["task_id"], job["report_secret"], report)
        assert done[0] == 200
        assert status(await rig.ask(token)) == 401
        assert len(rig.engine.calls) == 1

    on_rig(tmp_path, attack)


def test_a_token_ends_at_the_time_limit_though_nobody_has_looked_at_the_task(tmp_path):
    async def attack(rig):
        token = (await rig.task())[mgc.MODEL_TOKEN]
        now = rig.gate.cloud.clock()
        rig.gate.cloud.clock = lambda: now + mgc.JOB_LIMIT_S - 60
        assert status(await rig.ask(token)) == 200
        rig.gate.cloud.clock = lambda: now + mgc.JOB_LIMIT_S + 1
        assert status(await rig.ask(token)) == 401
        assert next(iter(rig.store.load()["tasks"].values()))["status"] == mgc.RUNNING

    on_rig(tmp_path, attack)


def test_one_tasks_end_leaves_the_others_token_and_no_token_opens_another(tmp_path):
    async def attack(rig):
        first, second = await rig.task(), await rig.task()
        assert first[mgc.MODEL_TOKEN] != second[mgc.MODEL_TOKEN]
        rig.store.report("P", first["task_id"], first["report_secret"], GOOD)
        assert status(await rig.ask(first[mgc.MODEL_TOKEN])) == 401
        assert status(await rig.ask(second[mgc.MODEL_TOKEN])) == 200
        # A token is no report secret and a report secret is no token, of any task.
        crossed = rig.store.report("P", second["task_id"], second[mgc.MODEL_TOKEN], GOOD)
        assert crossed[0] != 200
        assert status(await rig.ask(second["report_secret"])) == 401
        assert status(await rig.ask(mgc.MODEL_TOKEN_PREFIX + "x" * 43)) == 401

    on_rig(tmp_path, attack)


@pytest.mark.parametrize("change", ["pending", "elsewhere", "paused", "gone", "off"])
def test_a_task_that_does_not_run_here_has_no_token(tmp_path, change):
    async def attack(rig):
        job = await rig.task()
        token = job[mgc.MODEL_TOKEN]
        state = rig.store.load()
        task = state["tasks"][job["task_id"]]
        if change == "pending":
            task["status"] = mgc.PENDING
        elif change == "elsewhere":
            task["node_id"] = "S"
        elif change == "paused":
            task["paused_at"] = rig.store.clock()
        elif change == "gone":
            del state["tasks"][job["task_id"]]
        rig.store.save(state)
        if change == "off":
            (rig.state / mgc.CLOUD_FILE).unlink()
        assert status(await rig.ask(token)) == 401 and rig.engine.calls == []

    on_rig(tmp_path, attack)


class Writer:
    def get_extra_info(self, _name):
        return ("10.0.0.1", 8000)


def test_a_token_is_no_good_from_another_machine_or_at_another_gate(tmp_path):
    async def attack(rig):
        token = (await rig.task())[mgc.MODEL_TOKEN]
        # A relay on the node that speaks for a browser elsewhere.
        assert status(await rig.ask(token, head="\r\nX-Ragon-Peer: 10.0.0.9")) == 401
        assert rig.engine.calls == []
        # A direct call from the network: the gate goes by the connection's own address.
        head = f"POST /v1/responses HTTP/1.1\r\nAuthorization: Bearer {token}\r\n\r\n".encode()
        headers = [(b"authorization", f"Bearer {token}".encode())]
        asked = {
            peer: rig.gate.cloud_task_caller(Writer(), (*CALL, peer, head, headers))
            for peer in ("127.0.0.1", "10.0.0.1", "10.0.0.9", "")
        }
        assert asked["127.0.0.1"] and asked["10.0.0.1"]  # this machine, by either address
        assert asked["10.0.0.9"] is None and asked[""] is None
        assert (await rig.gate.auth.check(head, *CALL, headers))["verdict"] != auth.SERVE
        # The other node's gate, which has the same switch on, knows no such token.
        turn_on(rig.c, "S")
        rig.c.nodes["P"], here = rig.c.nodes["S"], rig.c.nodes["P"]
        try:
            assert status(await rig.ask(token)) == 401
        finally:
            rig.c.nodes["P"] = here

    on_rig(tmp_path, attack)


def test_a_token_opens_nothing_but_the_model_calls(tmp_path):
    async def attack(rig):
        token = (await rig.task())[mgc.MODEL_TOKEN]
        for call in OTHER_ROUTES:
            answer = await rig.ask(token, call)
            stub = call[1] == "/backend-api/wham/usage"  # a fixed document, the same for anybody
            assert status(answer) in ((200,) if stub else (400, 401, 403, 404, 405)), (call, answer)
            assert token.encode() not in answer
        assert rig.engine.calls == []
        checked = await rig.gate.auth.check_credential(token, [], placement_group=True)
        assert checked["verdict"] != auth.SERVE  # what the session and account routes ask

    on_rig(tmp_path, attack)


def test_the_plain_token_is_handed_over_once_and_is_in_no_record_or_answer(tmp_path):
    async def attack(rig):
        job = await rig.task()
        token = job[mgc.MODEL_TOKEN]
        path = f"/backend-api/wham/tasks/{job['task_id']}"
        shown = body(await user_call(rig.c, "GET", path, ALICE))
        listed = body(await user_call(rig.c, "GET", "/backend-api/wham/tasks/list", ALICE))
        assert token.encode() not in shown + listed
        record = json.dumps(rig.store.load())
        assert token not in record and mgc.digest(token) in record
        (rig.state / mgc.SPOOL_DIR / f"{job['task_id']}.json").unlink()  # the runner takes it
        rig.store.report("P", job["task_id"], job["report_secret"], GOOD)
        kept = [f for f in rig.state.rglob("*") if f.is_file() and token.encode() in f.read_bytes()]
        assert kept == []

    on_rig(tmp_path, attack)


def test_each_attempt_of_a_task_has_a_token_that_ends_with_that_attempt(tmp_path):
    async def attack(rig):
        (rig.state / mgc.STORE_DIR).mkdir(mode=0o700)
        rig.store = CloudTasks(str(rig.state))
        set_remote_sessions(rig.state, True)
        payload = {**CREATE, "new_task": {"environment_id": environment(rig.c)}}
        payload["metadata"] = {"best_of_n": 2}
        made = await user_call(rig.c, "POST", "/backend-api/wham/tasks", doc=payload)
        assert status(made) == 200
        await asyncio.gather(*rig.gate.cloud_jobs)
        first, second = spooled(rig.c, "P")
        for job in (first, second):
            assert status(await rig.ask(job[mgc.MODEL_TOKEN])) == 200
            caller = rig.store.model_caller(job[mgc.MODEL_TOKEN], {"P"})
            assert caller == {"user": "alice", "account": "id-alice"}
        done = rig.store.report("P", first["task_id"], first["report_secret"], GOOD)
        assert done[0] == 200
        assert status(await rig.ask(first[mgc.MODEL_TOKEN])) == 401
        assert status(await rig.ask(second[mgc.MODEL_TOKEN])) == 200

    on_rig(tmp_path, attack)


def test_what_a_task_asks_without_its_token_does_not_depend_on_where_it_asks_from(
    tmp_path, monkeypatch
):
    """The relay calls from this machine: no such call may count as one of its owner's."""

    async def attack(rig):
        def asked(*_args):
            raise AssertionError("a start call asked whether its caller is on this machine")

        monkeypatch.setattr(rig.gate, "on_this_machine", asked)
        monkeypatch.setattr(rig.gate, "relayed_local", asked)
        for call in sorted(START_CALLS):
            assert status(await rig.ask(None, call)) == 200, call

    on_rig(tmp_path, attack)


def test_a_model_call_that_goes_on_to_another_node_leaves_the_token_here():
    token = mgc.MODEL_TOKEN_PREFIX + "x" * 43
    headers = [(b"authorization", f"Bearer {token}".encode()), (b"accept", b"text/event-stream")]
    body = json.dumps({"model": "m", "input": "hi"}).encode()
    sent = ForwardRequest.build("/v1/responses", headers, body, None, None)
    assert ("accept", "text/event-stream") in [(k.lower(), v) for k, v in sent.headers]
    assert token not in repr(sent)


def test_a_job_with_a_token_of_another_shape_is_refused():
    assert mgc.model_token_ok("ragon-task-" + "a" * 43)
    for bad in (None, 7, "", "sk-ragon-" + "a" * 43, "ragon-task-", "ragon-task-" + "a b" * 15,
                "ragon-task-" + "a" * 43 + "\n", "ragon-task-" + "a" * 4096):  # fmt: skip
        assert not mgc.model_token_ok(bad)
