"""Remote control under ruling S23: who drives, who watches, and what a watch may carry.

specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4 (row RS3). The method lists are read from the
spec's Appendix A, so a protocol method the allow-lists do not name is checked as refused. No
socket, no account service: the audit hooks are in-memory fakes. Without the change none of this
exists, so each test fails on the parent commit.
"""

import asyncio
import re
from pathlib import Path

import pytest

from dreamference.vllm_server import model_gate_control_access as mca

SPEC = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_REMOTE_SESSIONS.md"
KINDS = "client request|server request|notification server->client|notification client->server"
ROW = re.compile(rf"^\| `?([A-Za-z][A-Za-z0-9_/]*)`? \| ({KINDS}) \|")
RECORD = mca.WatchRecord("u-admin", "admin", "u-owner", "host-1", "client-1/stream-1", "cli")


def run(coroutine):
    return asyncio.run(asyncio.wait_for(coroutine, 30))


def spec_methods(kind: str) -> set[str]:
    found = set()
    for line in SPEC.read_text(encoding="utf-8").splitlines():
        match = ROW.match(line)
        if match and match.group(2) == kind:
            found.add(match.group(1))
    return found


CLIENT_REQUESTS = spec_methods("client request")
SERVER_REQUESTS = spec_methods("server request")
SERVER_NOTIFICATIONS = spec_methods("notification server->client")


def test_the_spec_lists_are_read():
    assert len(CLIENT_REQUESTS) > 100
    assert {"turn/start", "fs/writeFile", "command/exec"} <= CLIENT_REQUESTS
    assert "item/commandExecution/requestApproval" in SERVER_REQUESTS
    assert "turn/completed" in SERVER_NOTIFICATIONS


def test_the_allow_lists_name_only_methods_of_the_protocol():
    assert mca.WATCHER_REQUESTS - {"initialize"} <= CLIENT_REQUESTS
    assert mca.WATCHED_NOTIFICATIONS <= SERVER_NOTIFICATIONS


@pytest.mark.parametrize(
    ("owner", "account", "watch", "expected"),
    [
        ("u-owner", "u-owner", False, mca.DRIVE),
        ("u-owner", "u-owner", True, mca.DRIVE),
        ("u-owner", "u-other", False, mca.REFUSE),
        ("u-owner", "u-other", True, mca.WATCH),
        ("u-owner", None, True, mca.REFUSE),
        (None, "u-other", True, mca.REFUSE),
        ("u-owner", "-", True, mca.REFUSE),
        ("-", "-", False, mca.REFUSE),
        ("", "", False, mca.REFUSE),
        ("u-owner", 7, True, mca.REFUSE),
    ],
)
def test_only_the_hosts_own_account_drives_and_another_may_only_ask_to_watch(
    owner, account, watch, expected
):
    assert mca.ControlAccess.decide(owner, account, watch=watch) == expected


@pytest.mark.parametrize("method", sorted(CLIENT_REQUESTS - mca.WATCHER_REQUESTS))
def test_every_other_request_is_answered_here_and_never_reaches_the_host(method):
    verdict = mca.WatchFilter().from_watcher({"id": 4, "method": method, "params": {}})
    assert verdict.forward is None
    assert not verdict.close
    assert verdict.reply == {
        "id": 4,
        "error": {
            "code": mca.INVALID_REQUEST,
            "message": mca.READ_ONLY_MESSAGE.format(method=method),
        },
    }


@pytest.mark.parametrize("method", sorted(mca.WATCHER_REQUESTS - {"thread/resume"}))
def test_reading_requests_pass_with_their_params(method):
    message = {"id": "r1", "method": method, "params": {"threadId": "t1", "limit": 5}}
    verdict = mca.WatchFilter().from_watcher(message)
    assert verdict.forward is message
    assert verdict.reply is None


def loaded(watch, *thread_ids, request_id="loaded-1"):
    assert watch.from_watcher({"id": request_id, "method": "thread/loaded/list"}).forward
    watch.to_watcher({"id": request_id, "result": {"data": list(thread_ids), "nextCursor": None}})


def test_resume_subscribes_to_a_loaded_thread_with_the_thread_id_only():
    watch = mca.WatchFilter()
    loaded(watch, "t1")
    ok = {"id": 1, "method": "thread/resume", "params": {"threadId": "t1"}}
    assert watch.from_watcher(ok).forward is ok
    for params in (
        {"threadId": "t1", "history": []},
        {"threadId": "t1", "path": "/tmp/rollout.jsonl"},
        {"threadId": "t1", "model": "m", "cwd": "/"},
        {"threadId": "t1", "approvalPolicy": "never", "sandbox": "danger-full-access"},
        {"threadId": ""},
        {"threadId": 3},
        {},
        None,
        ["t1"],
    ):
        verdict = watch.from_watcher({"id": 2, "method": "thread/resume", "params": params})
        assert verdict.forward is None
        assert verdict.reply["error"]["code"] == mca.INVALID_REQUEST


def test_resume_never_loads_a_thread_on_the_host():
    watch = mca.WatchFilter()
    resume = {"id": 1, "method": "thread/resume", "params": {"threadId": "t2"}}
    assert watch.from_watcher(resume).forward is None
    # Ids from other answers, from answers nobody asked for, or of other shapes teach nothing.
    assert watch.from_watcher({"id": "l", "method": "thread/list"}).forward
    watch.to_watcher({"id": "l", "result": {"data": ["t2"], "nextCursor": None}})
    watch.to_watcher({"id": "never-asked", "result": {"data": ["t2"]}})
    loaded(watch, None, 5, "", request_id="x")
    assert watch.loaded == set()
    assert watch.from_watcher(resume).forward is None
    loaded(watch, "t2", request_id="y")
    assert watch.from_watcher(resume).forward is resume


def test_a_watcher_never_answers_a_server_request():
    watch = mca.WatchFilter()
    for answer in (
        {"id": 0, "result": {"decision": "accept"}},
        {"id": "srv-1", "result": {"decision": "acceptForSession"}},
        {"id": 9, "error": {"code": -1, "message": "no"}},
    ):
        verdict = watch.from_watcher(answer)
        assert verdict.forward is None
        assert verdict.reply is None
        assert not verdict.close


def test_only_initialized_is_a_notification_a_watcher_sends():
    watch = mca.WatchFilter()
    message = {"method": "initialized"}
    assert watch.from_watcher(message).forward is message
    for dropped in (
        {"method": "initialized", "params": {}, "extra": 1},
        {"method": "turn/interrupt"},
        {"method": "thread/queue/add", "params": {"threadId": "t1"}},
    ):
        verdict = watch.from_watcher(dropped)
        assert verdict.forward is None
        assert verdict.reply is None


@pytest.mark.parametrize(
    "frame",
    [
        [{"id": 1, "method": "thread/list"}],
        "thread/list",
        3,
        None,
        {"id": True, "method": "thread/list"},
        {"id": 1.5, "method": "thread/list"},
        {"id": {"a": 1}, "method": "thread/list"},
        {"id": None, "method": "thread/list"},
        {"id": 1, "method": 5},
    ],
)
def test_a_frame_outside_the_protocol_ends_the_watch(frame):
    verdict = mca.WatchFilter().from_watcher(frame)
    assert verdict.close
    assert verdict.forward is None


def test_a_repeated_id_and_too_many_waiting_requests_are_refused():
    watch = mca.WatchFilter()
    assert watch.from_watcher({"id": 1, "method": "thread/list"}).forward is not None
    again = watch.from_watcher({"id": 1, "method": "thread/read", "params": {"threadId": "t"}})
    assert again.forward is None and again.reply["error"]["code"] == mca.INVALID_REQUEST
    for number in range(2, mca.MAX_PENDING + 1):
        assert watch.from_watcher({"id": number, "method": "thread/list"}).forward is not None
    full = watch.from_watcher({"id": "late", "method": "thread/list"})
    assert full.forward is None and full.reply["error"]["code"] == mca.OVERLOADED


@pytest.mark.parametrize("method", sorted(SERVER_REQUESTS))
def test_server_requests_never_reach_a_watcher_even_with_a_waiting_id(method):
    watch = mca.WatchFilter()
    watch.from_watcher({"id": 7, "method": "thread/list"})
    assert watch.to_watcher({"id": 7, "method": method, "params": {}}) is None
    assert watch.to_watcher({"id": 99, "method": method, "params": {}}) is None
    assert 7 in watch.pending


def test_answers_reach_the_watcher_once_and_only_for_its_own_requests():
    watch = mca.WatchFilter()
    watch.from_watcher({"id": "a", "method": "thread/list"})
    answer = {"id": "a", "result": {"data": []}}
    assert watch.to_watcher(answer) is answer
    assert watch.to_watcher(answer) is None
    assert watch.to_watcher({"id": "b", "result": {}}) is None
    assert watch.to_watcher([answer]) is None
    assert watch.pending == {}


@pytest.mark.parametrize("method", sorted(SERVER_NOTIFICATIONS))
def test_notifications_reach_a_watcher_only_from_the_allow_list(method):
    message = {"method": method, "params": {"threadId": "t1"}}
    passed = mca.WatchFilter().to_watcher(message)
    if method in mca.WATCHED_NOTIFICATIONS:
        assert passed is message
    else:
        assert passed is None


def test_account_files_and_commands_are_not_watched():
    for method in (
        "account/updated",
        "fs/changed",
        "command/exec/outputDelta",
        "process/outputDelta",
        "mcpServer/oauthLogin/completed",
        "remoteControl/status/changed",
    ):
        assert method not in mca.WATCHED_NOTIFICATIONS


class Hooks:
    def __init__(self, start_answer="audit-1", allowed=True, end_failures=0):
        self.events: list[tuple] = []
        self.start_answer = start_answer
        self.allowed = allowed
        self.end_failures = end_failures

    async def start(self, record):
        self.events.append(("start", record))
        if isinstance(self.start_answer, Exception):
            raise self.start_answer
        return self.start_answer

    async def end(self, audit_id, record, reason):
        self.events.append(("end", audit_id, reason))
        if self.end_failures:
            self.end_failures -= 1
            raise OSError("accounts service unreachable")

    async def still_allowed(self, record):
        self.events.append(("check",))
        if isinstance(self.allowed, Exception):
            raise self.allowed
        return self.allowed

    def all(self):
        return (self.start, self.end, self.still_allowed)


@pytest.mark.parametrize("answer", [None, "", 5, OSError("down"), ValueError("bad")])
def test_no_start_line_means_no_watch(answer):
    hooks = Hooks(start_answer=answer)
    carried = []

    async def body():
        carried.append(True)
        return mca.END_CLOSED

    assert run(mca.Watch.run(RECORD, hooks.all(), body)) is None
    assert carried == []
    assert [event[0] for event in hooks.events] == ["start"]


def test_the_start_line_comes_before_the_first_frame_and_the_end_line_names_it():
    hooks = Hooks()

    async def body():
        hooks.events.append(("frames",))
        return mca.END_CLOSED

    assert run(mca.Watch.run(RECORD, hooks.all(), body)) == mca.END_CLOSED
    assert hooks.events == [("start", RECORD), ("frames",), ("end", "audit-1", mca.END_CLOSED)]


def test_a_failing_body_still_writes_the_end_line():
    hooks = Hooks()

    async def body():
        raise ConnectionError("host gone")

    assert run(mca.Watch.run(RECORD, hooks.all(), body)) == mca.END_ERROR
    assert hooks.events[-1] == ("end", "audit-1", mca.END_ERROR)


@pytest.mark.parametrize("allowed", [False, OSError("down")])
def test_a_lost_admin_role_ends_the_watch_as_revoked(allowed):
    hooks = Hooks(allowed=allowed)
    cancelled = []

    async def body():
        try:
            await asyncio.sleep(10)
        except asyncio.CancelledError:
            cancelled.append(True)
            raise
        return mca.END_CLOSED

    assert run(mca.Watch.run(RECORD, hooks.all(), body, recheck_s=0.01)) == mca.END_REVOKED
    assert cancelled == [True]
    assert hooks.events[-1] == ("end", "audit-1", mca.END_REVOKED)


def test_the_end_line_is_retried_and_a_last_failure_is_raised(monkeypatch):
    monkeypatch.setattr(mca, "END_RETRY_S", 0)

    async def body():
        return mca.END_CLOSED

    hooks = Hooks(end_failures=mca.END_TRIES - 1)
    assert run(mca.Watch.run(RECORD, hooks.all(), body)) == mca.END_CLOSED
    assert [event[0] for event in hooks.events].count("end") == mca.END_TRIES
    hooks = Hooks(end_failures=mca.END_TRIES)
    with pytest.raises(OSError, match="audit end line"):
        run(mca.Watch.run(RECORD, hooks.all(), body))


def test_a_cancelled_watch_still_writes_the_end_line():
    hooks = Hooks()

    async def body():
        await asyncio.sleep(10)
        return mca.END_CLOSED

    async def scenario():
        task = asyncio.ensure_future(mca.Watch.run(RECORD, hooks.all(), body))
        await asyncio.sleep(0.05)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task

    run(scenario())
    assert hooks.events[-1] == ("end", "audit-1", mca.END_ERROR)
