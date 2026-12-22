"""Cloud tasks as node jobs (remote sessions RS4, spec 7.5, RS-1): the whole flow on stand-ins."""

import asyncio
import contextlib
import ipaddress
import itertools
import json
import os
import secrets
import shutil
import socket
import stat
import subprocess
import sys
import threading
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final

import pytest

from dreamference.remote import cloud_task_platform as plat
from dreamference.remote.cloud_node_job import NodeJob
from dreamference.remote.cloud_task_egress import TaskEgress
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_outcome import Outcome
from dreamference.remote.cloud_task_result import Result
from dreamference.remote.cloud_task_rules import IMAGE, repo_url_ok
from dreamference.remote.cloud_task_sandbox import Sandbox
from dreamference.vllm_server.model_gate_cloud import CloudTasks

REPO = "https://forge.example/acme/repo.git"
DIFF = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1,2 @@\n x\n+y\n"


class Namespaces:
    """Stand-in for `ip netns`: records what exists."""

    def __init__(self, fail: bool = False) -> None:
        self.live: set[str] = set()
        self.made: list[str] = []
        self.fail = fail

    def create(self, name: str) -> bool:
        if self.fail or name in self.live:
            return False
        self.live.add(name)
        self.made.append(name)
        return True

    def remove(self, name: str) -> None:
        self.live.discard(name)


class Runner:
    """Stand-in process runner that records every call and answers by the command."""

    def __init__(self, fail_on: str = "", diff: str = DIFF) -> None:
        self.calls: list[dict] = []
        self.fail_on = fail_on
        self.diff = diff

    def __call__(self, argv, *, cwd, env, stdin, timeout):
        self.calls.append({"argv": argv, "cwd": cwd, "env": env, "stdin": stdin})
        text = " ".join(argv)
        if self.fail_on and self.fail_on in text:
            return Result(1, "", "boom")
        if "rev-parse" in argv:
            return Result(0, "a" * 40 + "\n")
        if "diff" in argv:
            return Result(0, self.diff)
        if "exec" in argv:
            return Result(0, "done: added y")
        return Result(0)


def job(task_id="task_a", **over):
    document = {
        "task_id": task_id,
        "repo_url": REPO,
        "branch": "main",
        "setup_script": "make deps",
        "prompt": "add y",
        "report_secret": "s3cret",
    }
    document.update(over)
    return document


@pytest.fixture(autouse=True)
def proven_windows(monkeypatch):
    """Stand-in for the recorded box proof; without it Windows stays refused."""
    monkeypatch.setattr(plat, "WINDOWS_NETWORK_DENIAL_PROVEN", True)


def node(tmp_path, platform="linux", runner=None, namespaces=None):
    spaces = namespaces or Namespaces()
    runner = runner or Runner()
    sandbox = Sandbox(
        platform,
        {"RAGON_API_BASE": "https://primary:8000", "AWS_TOKEN": "x"},
        ragon="C:/tools/ragon.exe" if platform == "win32" else "ragon",
        exists=lambda path: True,
        which=lambda tool: f"/bin/{tool}",
        windows_verified=True,
    )
    return (
        NodeJob(Isolation(str(tmp_path / "jobs"), spaces.create, spaces.remove), sandbox, runner),
        runner,
        spaces,
    )


# -- RS-1: isolation ------------------------------------------------------------------------


def test_two_tasks_share_no_worktree_home_or_namespace(tmp_path):
    jobs, _, _ = node(tmp_path)
    first = jobs.isolation.create("task_a")
    second = jobs.isolation.create("task_b")
    assert first and second
    assert len({first.work, second.work}) == 2
    assert len({first.home, second.home}) == 2
    assert len({first.netns, second.netns}) == 2
    for one, other in ((first, second), (second, first)):
        for mine in (one.work, one.home):
            assert other.root not in mine.parents
            assert one.root in mine.parents
    assert first.work.parent != first.home.parent or first.work != first.home
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(first.work)
    else:
        assert stat.S_IMODE(first.work.stat().st_mode) == 0o700


def test_a_task_id_is_used_once_and_bad_ids_are_refused(tmp_path):
    jobs, _, _ = node(tmp_path)
    assert jobs.isolation.create("task_a")
    assert jobs.isolation.create("task_a") is None  # in use
    for bad in ("", "..", "../x", "a/b", "a b", "x" * 65, None, 7):
        assert jobs.isolation.create(bad) is None
    (jobs.isolation.root / "task_old").mkdir()  # left from a crashed run: never adopted
    sentinel = jobs.isolation.root / "task_old" / "existing"
    sentinel.write_bytes(b"keep")
    assert jobs.isolation.create("task_old") is None
    assert sentinel.read_bytes() == b"keep"


def test_a_failed_namespace_leaves_no_folder(tmp_path):
    jobs, _, _ = node(tmp_path, namespaces=Namespaces(fail=True))
    assert jobs.isolation.create("task_a") is None
    assert not (jobs.isolation.root / "task_a").exists()


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes")
def test_a_shared_or_foreign_jobs_root_is_refused(tmp_path):
    jobs, _, _ = node(tmp_path)
    jobs.isolation.root.mkdir(mode=0o755)
    Path(jobs.isolation.root).chmod(0o755)
    assert jobs.isolation.create("task_a") is None  # group/world readable: not private
    Path(jobs.isolation.root).chmod(0o700)
    assert jobs.isolation.create("task_a")


def test_the_container_gets_only_the_task_folders_and_its_own_namespace(tmp_path):
    jobs, runner, spaces = node(tmp_path)
    jobs.run(job("task_a"), lambda doc: True)
    jobs.run(job("task_b"), lambda doc: True)
    boxed = [c["argv"] for c in runner.calls if c["argv"][0] == "podman"]
    assert boxed
    for argv in boxed:
        mounts = [argv[i + 1] for i, a in enumerate(argv) if a == "--volume"]
        assert len(mounts) == 2
        assert all(
            m.startswith((f"{jobs.isolation.root}/", f"{jobs.isolation.root}\\")) for m in mounts
        )
        assert "--cap-drop=all" in argv and "--rm" in argv
        assert any(a.startswith("--network=ns:/run/netns/ragon-task-") for a in argv)
        assert "--privileged" not in argv and "--network=host" not in argv
    nets = {a for argv in boxed for a in argv if a.startswith("--network=")}
    assert len(nets) == 2 and spaces.made == ["ragon-task-task_a", "ragon-task-task_b"]
    assert spaces.live == set()
    assert not list(jobs.isolation.root.iterdir())


def test_the_environment_is_scrubbed_and_homes_differ(tmp_path, monkeypatch):
    monkeypatch.setenv("RAGON_NODE_TOKEN", "node-secret")
    monkeypatch.setenv("HOME", "/the/nodes/home")
    jobs, runner, _ = node(tmp_path)
    jobs.run(job("task_a"), lambda doc: True)
    jobs.run(job("task_b"), lambda doc: True)
    homes = {c["env"]["HOME"] for c in runner.calls}
    assert len(homes) == 2 and "/the/nodes/home" not in homes
    for call in runner.calls:
        assert "RAGON_NODE_TOKEN" not in call["env"] and "AWS_TOKEN" not in call["env"]
        assert call["env"]["RAGON_API_BASE"] == "https://primary:8000"
        assert "node-secret" not in json.dumps(call["argv"])
        assert "s3cret" not in json.dumps(call)  # the report secret never reaches a task process


@pytest.mark.parametrize("platform", ["darwin", "win32", "aix"])
def test_a_node_without_a_ready_sandbox_refuses_the_job_before_anything_runs(tmp_path, platform):
    spaces, runner = Namespaces(), Runner()
    sandbox = Sandbox(platform, {}, exists=lambda path: False)  # no sandbox-exec; Windows unproven
    jobs = NodeJob(Isolation(str(tmp_path / "jobs"), spaces.create, spaces.remove), sandbox, runner)
    sent = []
    outcome = jobs.run(job(), lambda doc: sent.append(doc) or True)
    assert outcome.status == "failed" and sent[0]["status"] == "failed"
    assert runner.calls == [] and spaces.made == []  # nothing ran, no space was made


def test_the_container_home_is_not_a_home_path(tmp_path):
    jobs, runner, _ = node(tmp_path)
    jobs.run(job(), lambda doc: True)
    assert not any("/home/" in a for c in runner.calls for a in c["argv"])


# -- the job ----------------------------------------------------------------------------------


def test_the_job_clones_sets_up_runs_and_reports_the_diff(tmp_path):
    jobs, runner, _ = node(tmp_path)
    sent = []
    outcome = jobs.run(job(), lambda doc: sent.append(doc) or True)
    assert outcome.status == "completed" and sent[0]["diff"] == DIFF
    assert sent[0]["turns"] == [
        {"role": "user", "text": "add y"},
        {"role": "assistant", "text": "done: added y"},
    ]
    clone = runner.calls[0]["argv"]
    assert clone[0] == "git" and clone[-3:] == ["--", REPO, "."] and "--no-local" in clone
    assert "core.hooksPath=/dev/null" in clone
    assert runner.calls[2]["stdin"] == "make deps"  # the script goes on stdin, never into an argv
    assert runner.calls[3]["stdin"] == "add y" and runner.calls[3]["argv"][-3:] == [
        "ragon",
        "exec",
        "-",
    ]


@pytest.mark.parametrize("fail_on", ["clone", "sh -s", "ragon exec", "add -A", "diff"])
def test_every_failing_step_reports_failed_and_cleans_up(tmp_path, fail_on):
    jobs, _, spaces = node(tmp_path, runner=Runner(fail_on=fail_on))
    sent = []
    outcome = jobs.run(job(), lambda doc: sent.append(doc) or True)
    assert outcome.status == "failed" and sent[0]["status"] == "failed" and sent[0]["error"]
    assert spaces.live == set() and not list(jobs.isolation.root.iterdir())


@pytest.mark.parametrize(
    "url",
    [
        "/etc",
        "file:///etc",
        "ext::sh -c id",
        "-uevil",
        "../x",
        "http://plain",
        "https://h/a b",
        "https://h/../x",
        "",
        None,
        "ftp://h/r",
        "git+ssh://h/r",
        "https://h/r\n",
    ],
)
def test_a_url_a_node_may_not_clone_is_refused_on_both_sides(tmp_path, url):
    assert not repo_url_ok(url)
    state = tmp_path / "gate"
    state.mkdir()
    assert CloudTasks(str(state)).add_environment("e", url) is None
    jobs, runner, _ = node(tmp_path)
    outcome = jobs.run(job(repo_url=url), lambda doc: True)
    assert outcome.status == "failed" and runner.calls == []


def test_good_urls_pass():
    for url in (
        REPO,
        "ssh://git@forge/acme/r",
        "git://forge/acme/r",
        "git@forge.example:acme/r.git",
    ):
        assert repo_url_ok(url)


@pytest.mark.parametrize(
    "over",
    [
        {"branch": "-x"},
        {"branch": "a..b"},
        {"branch": ""},
        {"prompt": ""},
        {"task_id": "../x"},
        {"prompt": "x" * 70000},
        {"setup_script": "x" * 20000},
        {"setup_script": 5},
    ],
)
def test_a_malformed_job_runs_nothing(tmp_path, over):
    jobs, runner, spaces = node(tmp_path)
    assert jobs.run(job(**over), lambda doc: True).status == "failed"
    assert runner.calls == [] and spaces.made == []


def test_a_crashing_runner_is_a_failed_step_and_an_oversize_diff_fails(tmp_path):
    def crash(*a, **k):
        raise OSError("gone")

    jobs, _, spaces = node(tmp_path, runner=crash)
    assert jobs.run(job(), lambda doc: True).status == "failed" and spaces.live == set()
    jobs, _, _ = node(tmp_path, runner=Runner(diff="x" * (8 * 1024 * 1024 + 1)))
    assert jobs.run(job("task_c"), lambda doc: True).error == "The diff is too large."


# -- the primary ------------------------------------------------------------------------------


def make_tasks(tmp_path, clock=None):
    state = tmp_path / "gate"
    state.mkdir(exist_ok=True)
    tasks = CloudTasks(str(state), clock or (lambda: 1000.0))
    return tasks, state


def create_body(env_id, prompt="add y", branch="main"):
    return json.dumps(
        {
            "new_task": {
                "environment_id": env_id,
                "branch": branch,
                "run_environment_in_qa_mode": False,
            },
            "input_items": [
                {
                    "type": "message",
                    "role": "user",
                    "content": [{"content_type": "text", "text": prompt}],
                }
            ],
        }
    ).encode()


async def never(user):
    return None


def test_cloud_is_off_without_its_file_so_the_old_answers_stay(tmp_path):
    tasks, state = make_tasks(tmp_path)
    assert not tasks.enabled() and not tasks.handles("wham/tasks/list")
    (state / "cloud.json").write_text('{"enabled": "yes"}', encoding="utf-8")
    assert not tasks.enabled()
    (state / "cloud.json").write_text("not json", encoding="utf-8")
    assert not tasks.enabled()
    (state / "cloud.json").write_text('{"enabled": true}', encoding="utf-8")
    assert tasks.enabled() and tasks.handles("wham/tasks/list") and tasks.handles("api/codex/tasks")
    assert not tasks.handles("wham/usage")


def test_a_task_runs_as_a_node_job_and_list_status_and_diff_read_it(tmp_path):
    tasks, state = make_tasks(tmp_path)
    (state / "cloud.json").write_text('{"enabled": true}', encoding="utf-8")
    env = tasks.add_environment("acme", REPO, "make deps")
    status, created = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))
    assert status == 200 and created["task"]["id"].startswith("task_")
    task_id = created["id"]
    handed = []

    async def place(user):
        return "node-2"

    async def launch(node_id, document):
        handed.append((node_id, document))
        return True

    assert asyncio.run(tasks.dispatch("alice", task_id, place, launch))
    node_id, document = handed[0]
    assert (
        node_id == "node-2"
        and document["repo_url"] == REPO
        and document["setup_script"] == "make deps"
    )
    secret = document["report_secret"]
    # The node runs it (stand-in runner), reports it back.
    jobs, _, _ = node(tmp_path)
    reports = []

    def send(doc):
        reports.append(doc)
        return tasks.report("node-2", task_id, secret, doc)[0] == 200

    assert jobs.run(document, send).status == "completed"
    code, listing = tasks.answer("alice", "GET", "wham/tasks/list", {"limit": "5"}, b"")
    item = listing["items"][0]
    assert code == 200 and item["id"] == task_id and listing["cursor"] is None
    display = item["task_status_display"]
    assert display["latest_turn_status_display"]["turn_status"] == "completed"
    assert display["latest_turn_status_display"]["diff_stats"] == {
        "files_modified": 1,
        "lines_added": 1,
        "lines_removed": 0,
    }
    code, detail = tasks.answer("alice", "GET", f"wham/tasks/{task_id}", {}, b"")
    assert detail["current_diff_task_turn"]["output_items"][-1]["output_diff"]["diff"] == DIFF
    assert detail["current_user_turn"]["input_items"][0]["content"][0]["text"] == "add y"
    code, siblings = tasks.answer(
        "alice", "GET", f"wham/tasks/{task_id}/turns/x/sibling_turns", {}, b""
    )
    assert siblings == {"sibling_turns": []}
    code, envs = tasks.answer("alice", "GET", "wham/environments", {}, b"")
    assert envs[0]["task_count"] == 1 and envs[0]["internet_access"] == "node default"
    assert "repo_url" not in envs[0] and "setup_script" not in envs[0]
    code, by_repo = tasks.answer(
        "alice", "GET", "api/codex/environments/by-repo/github/acme/repo", {}, b""
    )
    assert code == 200 and by_repo == []  # the provider is not in the URL: no match
    code, by_repo = tasks.answer(
        "alice", "GET", "wham/environments/by-repo/forge/acme/repo", {}, b""
    )
    assert [e["id"] for e in by_repo] == [env]


def test_tasks_are_private_to_their_owner(tmp_path):
    tasks, _ = make_tasks(tmp_path)
    env = tasks.add_environment("acme", REPO)
    _, created = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))
    task_id = created["id"]
    for user in ("bob", "", "-"):
        assert tasks.answer(user, "GET", f"wham/tasks/{task_id}", {}, b"")[0] == 404
        assert (
            tasks.answer(user, "GET", f"wham/tasks/{task_id}/turns/t/sibling_turns", {}, b"")[0]
            == 404
        )
    assert tasks.answer("bob", "GET", "wham/tasks/list", {}, b"")[1]["items"] == []
    foreign = tasks.answer("bob", "GET", f"wham/tasks/{task_id}", {}, b"")
    unknown = tasks.answer("bob", "GET", "wham/tasks/task_zzzz", {}, b"")
    assert foreign[0] == unknown[0] == 404
    assert foreign[1]["error"]["code"] == unknown[1]["error"]["code"]
    assert tasks.answer("alice", "GET", "wham/tasks/..%2f..", {}, b"")[0] == 404


@pytest.mark.parametrize(
    "mutate",
    [
        lambda b: b"{",
        lambda b: json.dumps(
            {"new_task": {"environment_id": "env_nope", "branch": "main"}, "input_items": []}
        ).encode(),
        lambda b: create_body("ENV", branch="-x"),
        lambda b: create_body("ENV", branch="a..b"),
        lambda b: create_body("ENV", prompt=""),
        lambda b: create_body("ENV", prompt="x" * 70000),
        lambda b: b"[]",
    ],
)
def test_bad_create_requests_store_nothing(tmp_path, mutate):
    tasks, _ = make_tasks(tmp_path)
    env = tasks.add_environment("acme", REPO)
    body = mutate(b"")
    body = body.replace(b"ENV", env.encode()) if b"ENV" in body else body
    assert tasks.answer("alice", "POST", "wham/tasks", {}, body)[0] == 400
    assert tasks.answer("alice", "GET", "wham/tasks/list", {}, b"")[1]["items"] == []


def test_active_task_cap(tmp_path):
    tasks, _ = make_tasks(tmp_path)
    env = tasks.add_environment("acme", REPO)
    codes = [tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))[0] for _ in range(5)]
    assert codes == [200, 200, 200, 200, 429]


def test_no_node_means_failed_not_silently_local(tmp_path):
    tasks, _ = make_tasks(tmp_path)
    env = tasks.add_environment("acme", REPO)
    task_id = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))[1]["id"]

    async def launch(node_id, document):
        raise AssertionError("must not launch")

    assert not asyncio.run(tasks.dispatch("alice", task_id, never, launch))
    detail = tasks.answer("alice", "GET", f"wham/tasks/{task_id}", {}, b"")[1]
    assert detail["current_assistant_turn"]["turn_status"] == "failed"
    assert detail["current_assistant_turn"]["error"]["message"] == "No node took the job."


def test_a_node_that_refuses_the_job_or_a_bad_node_id_fails_it(tmp_path):
    tasks, _ = make_tasks(tmp_path)
    env = tasks.add_environment("acme", REPO)

    async def refuse(node_id, document):
        return False

    async def place_bad(user):
        return "../evil"

    for place, launch in ((lambda u: _node("n1"), refuse), (place_bad, refuse)):
        task_id = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))[1]["id"]
        assert not asyncio.run(tasks.dispatch("alice", task_id, place, launch))


async def _node(name):
    return name


def started(tmp_path, clock=None):
    tasks, state = make_tasks(tmp_path, clock)
    env = tasks.add_environment("acme", REPO)
    task_id = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))[1]["id"]
    got = {}

    async def launch(node_id, document):
        got.update(document)
        return True

    asyncio.run(tasks.dispatch("alice", task_id, lambda u: _node("node-2"), launch))
    return tasks, task_id, got["report_secret"], state


GOOD = {"status": "completed", "turns": [{"role": "assistant", "text": "ok"}], "diff": DIFF}


def test_a_report_needs_the_placed_node_and_the_task_secret_and_counts_once(tmp_path):
    tasks, task_id, secret, _ = started(tmp_path)
    for node_id, secret_in, doc in (
        ("node-3", secret, GOOD),
        ("node-2", "wrong", GOOD),
        ("node-2", "", GOOD),
        ("node-2", secret, "x"),
    ):
        assert tasks.report(node_id, task_id, secret_in, doc)[0] in (400, 404)
    assert (
        tasks.answer("alice", "GET", f"wham/tasks/{task_id}", {}, b"")[1]["current_assistant_turn"][
            "turn_status"
        ]
        == "in_progress"
    )
    assert tasks.report("node-2", task_id, secret, GOOD)[0] == 200
    assert (
        tasks.report("node-2", task_id, secret, dict(GOOD, diff="evil"))[0] == 409
    )  # no second report
    assert tasks.report("node-2", "task_other", secret, GOOD)[0] == 404
    assert tasks.report("node-2", "../x", secret, GOOD)[0] == 404


@pytest.mark.parametrize(
    "doc",
    [
        {"status": "weird"},
        {"status": "completed", "diff": 5},
        {"status": "completed", "turns": "x"},
        {"status": "completed", "turns": [{"role": "root", "text": "x"}]},
        {"status": "completed", "turns": [{"role": "user", "text": 1}]},
        {"status": "completed", "diff": "x" * (8 * 1024 * 1024 + 1)},
        {"status": "completed", "turns": [{"role": "user", "text": "x"}] * 201},
        {"status": "failed", "error": 3},
    ],
)
def test_malformed_or_oversize_reports_change_nothing(tmp_path, doc):
    tasks, task_id, secret, _ = started(tmp_path)
    assert tasks.report("node-2", task_id, secret, doc)[0] == 400
    assert (
        tasks.report("node-2", task_id, secret, GOOD)[0] == 200
    )  # the task still takes a good one


def test_a_job_past_its_limit_ends_as_an_error_and_a_late_report_is_refused(tmp_path):
    now = [1000.0]
    tasks, task_id, secret, _ = started(tmp_path, lambda: now[0])
    now[0] += 3601
    assert tasks.report("node-2", task_id, secret, GOOD)[0] == 409  # no read ran first
    detail = tasks.answer("alice", "GET", f"wham/tasks/{task_id}", {}, b"")[1]
    assert detail["current_assistant_turn"]["turn_status"] == "failed"
    assert detail["current_diff_task_turn"] is None


def test_a_create_saved_while_dispatch_waits_is_not_lost(tmp_path):
    tasks, _ = make_tasks(tmp_path)
    env = tasks.add_environment("acme", REPO)
    first = tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))[1]["id"]
    made = []

    async def place(user):
        made.append(tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))[1]["id"])
        return "node-2"

    async def launch(node_id, document):
        # the node reports at once, before dispatch returns
        assert tasks.report(node_id, first, document["report_secret"], GOOD)[0] == 200
        return True

    assert asyncio.run(tasks.dispatch("alice", first, place, launch))
    items = tasks.answer("alice", "GET", "wham/tasks/list", {}, b"")[1]["items"]
    assert {i["id"] for i in items} == {first, made[0]}
    detail = tasks.answer("alice", "GET", f"wham/tasks/{first}", {}, b"")[1]
    assert detail["current_assistant_turn"]["turn_status"] == "completed"  # not reset to running
    assert (
        "secret" not in tasks.load()["tasks"][first]
        or tasks.load()["tasks"][first]["secret"] is None
    )


def test_the_secret_is_never_served_and_dropped_after_hand_over(tmp_path):
    tasks, task_id, secret, state = started(tmp_path)
    saved = (state / "cloud-state.json").read_text(encoding="utf-8")
    assert secret not in saved
    assert (
        stat.S_IMODE((state / "cloud-state.json").stat().st_mode) == 0o600
        or sys.platform == "win32"
    )
    for route in (f"wham/tasks/{task_id}", "wham/tasks/list"):
        assert secret not in json.dumps(tasks.answer("alice", "GET", route, {}, b"")[1])


def test_unusable_state_answers_503_and_never_empty_success(tmp_path):
    tasks, state = make_tasks(tmp_path)
    (state / "cloud-state.json").write_text("garbage", encoding="utf-8")
    assert tasks.answer("alice", "GET", "wham/tasks/list", {}, b"")[0] == 503
    assert tasks.report("node-2", "task_a", "s", GOOD)[0] == 503


def test_listing_pages_newest_first(tmp_path):
    now = [1000.0]
    tasks, _ = make_tasks(tmp_path, lambda: now[0])
    env = tasks.add_environment("acme", REPO)
    ids = []
    for _ in range(4):
        now[0] += 1
        ids.append(tasks.answer("alice", "POST", "wham/tasks", {}, create_body(env))[1]["id"])
        s = tasks.load()
        s["tasks"][ids[-1]]["status"] = "completed"
        tasks.save(s)
    _, first = tasks.answer("alice", "GET", "wham/tasks/list", {"limit": "3"}, b"")
    assert [i["id"] for i in first["items"]] == ids[::-1][:3] and first["cursor"] == "3"
    _, rest = tasks.answer("alice", "GET", "wham/tasks/list", {"limit": "3", "cursor": "3"}, b"")
    assert [i["id"] for i in rest["items"]] == ids[:1] and rest["cursor"] is None
    for query in ({"limit": "x"}, {"cursor": "-1"}):
        assert tasks.answer("alice", "GET", "wham/tasks/list", query, b"")[0] == 400


def test_only_get_and_the_one_post_are_routes(tmp_path):
    tasks, _ = make_tasks(tmp_path)
    for method in ("DELETE", "PUT", "PATCH"):
        assert tasks.answer("alice", method, "wham/tasks/list", {}, b"")[0] == 404
    assert tasks.answer("alice", "POST", "wham/environments", {}, b"")[0] == 404


def test_collision_and_stale_release_preserve_another_workspace(tmp_path):
    first, _, shared = node(tmp_path)
    second, _, _ = node(tmp_path, namespaces=shared)
    original = first.isolation.create("shared")
    marker = original.work / "active"
    marker.write_text("first", encoding="utf-8")
    assert second.isolation.create("shared") is None
    assert marker.read_text(encoding="utf-8") == "first"
    first.isolation.release(original)
    replacement = second.isolation.create("shared")
    marker.write_text("second", encoding="utf-8")
    first.isolation.release(original)
    assert marker.read_text(encoding="utf-8") == "second" and replacement.netns in shared.live
    second.isolation.release(replacement)


@pytest.mark.parametrize("when", ["before", "during"])
def test_dispatch_refuses_deadline_before_handover(tmp_path, when):
    now = [1000.0]
    tasks, _ = make_tasks(tmp_path, lambda: now[0])
    env = tasks.add_environment("acme", REPO)
    task_id = tasks.answer("owner", "POST", "wham/tasks", {}, create_body(env))[1]["id"]
    placed, launched = [], []

    async def place(user):
        placed.append(user)
        now[0] += 3600
        return "node-2"

    async def launch(node_id, document):
        launched.append(node_id)
        return True

    if when == "before":
        now[0] += 3600
    assert not asyncio.run(tasks.dispatch("owner", task_id, place, launch))
    assert placed == ([] if when == "before" else ["owner"])
    assert not launched
    saved = tasks.load()["tasks"][task_id]
    assert saved["status"] == "failed" and saved["secret"] is None


def test_diff_includes_committed_and_pending_changes(tmp_path):
    import subprocess

    def runner(argv, *, cwd, **kwargs):
        def git(*args):
            ran = subprocess.run(
                [
                    "git",
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    *args,
                ],
                cwd=cwd,
                capture_output=True,
                text=True,
                check=True,
            )
            return Result(0, ran.stdout)

        if "clone" in argv:
            git("init", "--quiet")
            (Path(cwd) / "base").write_text("unchanged", encoding="utf-8")
            git("add", "base")
            return git("commit", "-qm", "base")
        if "sh" in argv:
            (Path(cwd) / "committed").write_text("from setup", encoding="utf-8")
            git("add", "committed")
            return git("commit", "-qm", "setup")
        if "exec" in argv:
            (Path(cwd) / "pending").write_text("from job", encoding="utf-8")
            return Result(0)
        return git(*argv[argv.index("git") + 1 :])

    jobs, _, _ = node(tmp_path, runner=runner)
    outcome = jobs.run(job(), lambda doc: True)
    assert outcome.status == "completed"
    assert "+from setup" in outcome.diff and "+from job" in outcome.diff
    assert "unchanged" not in outcome.diff


def test_missing_baseline_never_starts_setup_or_job(tmp_path):
    jobs, runner, _ = node(tmp_path, runner=Runner(fail_on="rev-parse"))
    assert jobs.run(job(), lambda doc: True).status == "failed"
    assert not any("sh" in call["argv"] or "exec" in call["argv"] for call in runner.calls)


def test_symlinked_cloud_files_are_refused(tmp_path):
    tasks, state = make_tasks(tmp_path)
    tasks.add_environment("acme", REPO)
    target = tmp_path / "external"
    path = state / "cloud-state.json"
    path.rename(target)
    path.symlink_to(target)
    original = target.read_bytes()
    assert tasks.answer("owner", "GET", "wham/tasks/list", {}, b"")[0] == 503
    assert target.read_bytes() == original and path.is_symlink()
    switch = tmp_path / "switch"
    switch.write_text('{"enabled":true}', encoding="utf-8")
    (state / "cloud.json").symlink_to(switch)
    assert not tasks.enabled()


def test_bounded_cloud_state_preserves_last_good_file(tmp_path, monkeypatch):
    from dreamference.vllm_server import model_gate_cloud

    tasks, state = make_tasks(tmp_path)
    tasks.add_environment("acme", REPO)
    path = state / "cloud-state.json"
    original = path.read_bytes()
    monkeypatch.setattr(model_gate_cloud, "STATE_LIMIT", len(original))
    with pytest.raises(ValueError):
        tasks.add_environment("next", REPO)
    assert path.read_bytes() == original and list(state.iterdir()) == [path]
    with path.open("ab") as stream:
        stream.write(b" ")
    assert tasks.answer("owner", "GET", "wham/tasks/list", {}, b"")[0] == 503


def test_overlong_request_body_does_not_create_task(tmp_path):
    tasks, _ = make_tasks(tmp_path)
    env = tasks.add_environment("acme", REPO)
    code, _ = tasks.answer("owner", "POST", "wham/tasks", {}, create_body(env) + b" " * (1 << 20))
    assert code == 400 and not tasks.load()["tasks"]


@pytest.mark.parametrize("oid", ["HEAD", "a" * 39, "a" * 40 + "\nextra"])
def test_unusable_checkout_identity_stops_before_setup(tmp_path, oid):
    calls = []

    def runner(argv, **kwargs):
        calls.append(argv)
        return Result(0, oid) if "rev-parse" in argv else Result(0)

    jobs, _, _ = node(tmp_path, runner=runner)
    assert jobs.run(job(), lambda doc: True).status == "failed"
    assert not any("sh" in argv or "exec" in argv for argv in calls)


def test_stage_failure_skips_diff(tmp_path):
    jobs, runner, _ = node(tmp_path, runner=Runner(fail_on="add -A"))
    assert jobs.run(job(), lambda doc: True).status == "failed"
    assert not any("diff" in call["argv"] for call in runner.calls)


def test_multibyte_diff_exceeding_byte_budget_is_refused(tmp_path, monkeypatch):
    from dreamference.remote import cloud_node_job

    monkeypatch.setattr(cloud_node_job, "DIFF_LIMIT", 4)
    jobs, _, _ = node(tmp_path, runner=Runner(diff="界界"))
    assert jobs.run(job(), lambda doc: True).status == "failed"


def test_primary_refuses_multibyte_report_over_limit(tmp_path, monkeypatch):
    from dreamference.vllm_server import model_gate_cloud

    tasks, task_id, secret, _ = started(tmp_path)
    monkeypatch.setattr(model_gate_cloud, "DIFF_LIMIT", 4)
    state = tasks.load()
    assert tasks.report("node-2", task_id, secret, dict(GOOD, diff="界界"))[0] == 400
    assert tasks.load() == state


def test_overlong_command_output_never_yields_a_completed_report(tmp_path, monkeypatch):
    from dreamference.remote import cloud_node_job

    monkeypatch.setattr(cloud_node_job, "TURN_LIMIT", 4)
    jobs, runner, _ = node(tmp_path)
    assert jobs.run(job(), lambda doc: True).status == "failed"
    assert not any("diff" in call["argv"] for call in runner.calls)


def test_the_node_runner_refuses_an_id_or_branch_with_a_trailing_newline(tmp_path):
    jobs, runner, spaces = node(tmp_path)
    assert jobs.isolation.create("task_a\n") is None
    assert jobs.isolation.create("task_a\r\n") is None
    for over in ({"task_id": "task_b\n"}, {"branch": "main\n"}):
        assert jobs.run(job(**over), lambda doc: True).status == "failed"
    assert runner.calls == [] and spaces.made == []


def test_a_folder_that_cannot_be_removed_still_reports_the_finished_task(tmp_path, monkeypatch):
    """A task that leaves a read-only tree makes the clean-up fail: the primary still gets the report."""
    jobs, _, _ = node(tmp_path)

    def refuse(space):
        raise PermissionError(13, "Permission denied", "f")

    monkeypatch.setattr(jobs.isolation, "release", refuse)
    sent: list[dict] = []
    outcome = jobs.run(job(), lambda document: sent.append(document) or True)
    assert sent == [outcome.document()]
    assert outcome.document()["status"] == "completed"


# -- the real `ip netns` fence (TG160-1) ---------------------------------------------------------
# Live kernel tests require explicit opt-in (`RAGON_NETNS_FENCE_TESTS=1`) and fail closed (never
# silently skip) when opted in or under `RAGON_RELEASE_GATE=1`. All network traffic stays local to
# disposable kernel interfaces and namespaces (`10.200.x.y/30` task veth + `198.18.x.y/30` routed
# off-host peer veth), and every namespace, veth and nft table/rule is verified absent on teardown.

FENCE_OPT_IN_ENV: Final[str] = "RAGON_NETNS_FENCE_TESTS"
RELEASE_GATE_ENV: Final[str] = "RAGON_RELEASE_GATE"
FENCE_TOOLS: Final[tuple[str, ...]] = ("ip", "nft", "sysctl", "git")
PEER_SLOTS: Final[int] = 256
_PEER_SEQ = itertools.count()

# Exit codes:
#   0 -> TCP connect succeeded (and optional expected banner matched)
#   2 -> invalid host/port argument or unexpected non-refusal error
#   3 -> TCP connect refused / timed out / unreachable at `create_connection`
#   4 -> TCP connect succeeded, but post-connect banner read failed or mismatched
PROBE: Final[str] = (
    "import errno,ipaddress,socket,sys\n"
    "REFUSED={errno.EACCES,errno.ECONNREFUSED,errno.EHOSTDOWN,errno.EHOSTUNREACH,"
    "errno.ENETDOWN,errno.ENETUNREACH,errno.EPERM,errno.ETIMEDOUT}\n"
    "if len(sys.argv)<3:\n"
    "    sys.exit(2)\n"
    "try:\n"
    "    host=str(ipaddress.ip_address(sys.argv[1]))\n"
    "    port=int(sys.argv[2])\n"
    "except ValueError:\n"
    "    sys.exit(2)\n"
    "if not 1<=port<=65535:\n"
    "    sys.exit(2)\n"
    "expect=sys.argv[3] if len(sys.argv)>3 else ''\n"
    "try:\n"
    "    sock=socket.create_connection((host,port),timeout=1.5)\n"
    "except TimeoutError:\n"
    "    sys.exit(3)\n"
    "except OSError as exc:\n"
    "    sys.exit(3 if exc.errno in REFUSED else 2)\n"
    "with sock:\n"
    "    if not expect:\n"
    "        sys.exit(0)\n"
    "    try:\n"
    "        banner=sock.recv(64).decode('utf-8',errors='replace').strip()\n"
    "    except OSError:\n"
    "        sys.exit(4)\n"
    "    if banner!=expect:\n"
    "        sys.exit(4)\n"
    "    sys.stdout.write(banner+'\\n')\n"
)

PEER_SERVER: Final[str] = (
    "import socket,sys\n"
    "banner=sys.argv[2].encode('utf-8')+b'\\n' if len(sys.argv)>2 else None\n"
    "srv=socket.socket()\n"
    "srv.bind((sys.argv[1],0))\n"
    "srv.listen(16)\n"
    "sys.stdout.write(f'{srv.getsockname()[1]}\\n')\n"
    "sys.stdout.flush()\n"
    "held=[]\n"
    "while True:\n"
    "    conn,_=srv.accept()\n"
    "    if banner is not None:\n"
    "        try:\n"
    "            conn.sendall(banner)\n"
    "        except OSError:\n"
    "            pass\n"
    "        conn.close()\n"
    "    else:\n"
    "        held.append(conn)\n"
    "        if len(held)>32:\n"
    "            held.pop(0).close()\n"
)

FAKE_CLOUD_TASK: Final[str] = (
    "import json,os,pathlib,subprocess,sys,urllib.parse\n"
    "PROBE=" + repr(PROBE) + "\n"
    "def run_probe(host,port,expect=''):\n"
    "    argv=[sys.executable,'-c',PROBE,str(host),str(port)]\n"
    "    if expect:\n"
    "        argv.append(expect)\n"
    "    ran=subprocess.run(argv,capture_output=True,text=True,timeout=15,check=False)\n"
    "    return [ran.returncode,ran.stdout.strip()]\n"
    "assert 'AWS_TOKEN' not in os.environ\n"
    "(pathlib.Path(os.environ['HOME'])/'.task_home_ok').write_text('ok\\n',encoding='utf-8')\n"
    "targets=json.loads(sys.stdin.read())\n"
    "api=urllib.parse.urlsplit(os.environ['RAGON_API_BASE'])\n"
    "seen={\n"
    "    'gate':run_probe(api.hostname,api.port,'gate'),\n"
    "    'non-gate':run_probe(targets['non_gate'][0],targets['non_gate'][1]),\n"
    "    'routed':run_probe(targets['routed'][0],targets['routed'][1]),\n"
    "}\n"
    "payload=json.dumps(seen,sort_keys=True)\n"
    "(pathlib.Path.cwd()/'probe.json').write_text(payload+'\\n',encoding='utf-8')\n"
    "sys.stdout.write(payload+'\\n')\n"
    "ok=seen['gate']==[0,'gate'] and seen['non-gate'][0]==3 and seen['routed'][0]==3\n"
    "sys.exit(0 if ok else 1)\n"
)


def _fence_missing(
    platform: str | None = None,
    euid: int | None = None,
    which: Callable[[str], str | None] = shutil.which,
    forward_file: Path = Path("/proc/sys/net/ipv4/ip_forward"),
) -> str:
    """Why the real `ip netns` fence cannot run here, or an empty string when ready."""
    active_platform = sys.platform if platform is None else platform
    if not active_platform.startswith("linux"):
        return "needs Linux"
    active_euid = getattr(os, "geteuid", lambda: -1)() if euid is None else euid
    if active_euid != 0:
        return "needs root for ip netns"
    missing = [tool for tool in FENCE_TOOLS if not which(tool)]
    if missing:
        return f"needs {', '.join(missing)}"
    try:
        if forward_file.read_text(encoding="ascii").strip() != "1":
            return "needs net.ipv4.ip_forward=1"
    except OSError:
        return f"needs {forward_file}"
    return ""


def _require_netns_fence(
    env: dict[str, str] | None = None,
    missing_reason: str | None = None,
) -> None:
    """Skip unless opted in; fail closed when opted in or under `RAGON_RELEASE_GATE=1`."""
    active_env = os.environ if env is None else env
    if active_env.get(FENCE_OPT_IN_ENV) != "1":
        if active_env.get(RELEASE_GATE_ENV) == "1":
            pytest.fail(
                f"{RELEASE_GATE_ENV}=1 but {FENCE_OPT_IN_ENV} is not 1: "
                "live ip netns fence tests would not run"
            )
        pytest.skip(f"set {FENCE_OPT_IN_ENV}=1 to run live ip netns fence tests")
    reason = _fence_missing() if missing_reason is None else missing_reason
    if reason:
        pytest.fail(f"{FENCE_OPT_IN_ENV}=1 cannot run live ip netns fence tests: {reason}")


@contextlib.contextmanager
def _tcp_listener(host: str, banner: bytes | None) -> Iterator[int]:
    """Bind a TCP listener on `host`; send `banner` on accept, or stay silent when `None`."""
    server = socket.socket()
    server.bind((host, 0))
    server.listen(16)
    held: list[socket.socket] = []

    def serve() -> None:
        while True:
            try:
                conn, _ = server.accept()
            except OSError:
                return
            if banner is None:
                held.append(conn)
            else:
                with conn, contextlib.suppress(OSError):
                    conn.sendall(banner)

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        yield server.getsockname()[1]
    finally:
        server.close()
        thread.join(timeout=2)
        for conn in held:
            with contextlib.suppress(OSError):
                conn.close()


def _run_probe(netns: str | None, address: str, port: int, expect: str = "") -> tuple[int, str]:
    argv = [sys.executable, "-c", PROBE, address, str(port)]
    if expect:
        argv.append(expect)
    if netns is not None:
        argv = ["ip", "netns", "exec", netns, *argv]
    ran = subprocess.run(argv, capture_output=True, text=True, timeout=15, check=False)
    return ran.returncode, ran.stdout.strip()


def _netns_names() -> set[str]:
    out = subprocess.run(
        ["ip", "-j", "netns", "list"], capture_output=True, text=True, check=True
    ).stdout
    rows = json.loads(out) if out.strip() else []
    return {
        row["name"] for row in rows if isinstance(row, dict) and isinstance(row.get("name"), str)
    }


def _link_ifindices() -> dict[str, int]:
    out = subprocess.run(
        ["ip", "-j", "link", "show"], capture_output=True, text=True, check=True
    ).stdout
    rows = json.loads(out) if out.strip() else []
    return {
        row["ifname"]: row["ifindex"]
        for row in rows
        if isinstance(row, dict)
        and isinstance(row.get("ifname"), str)
        and type(row.get("ifindex")) is int
    }


def _link_names() -> set[str]:
    return set(_link_ifindices())


def _nft_table_handles() -> dict[tuple[str, str], int]:
    out = subprocess.run(
        ["nft", "-j", "-a", "list", "tables"], capture_output=True, text=True, check=True
    ).stdout
    data = json.loads(out) if out.strip() else {}
    return {
        (row["table"]["family"], row["table"]["name"]): row["table"]["handle"]
        for row in data.get("nftables", [])
        if isinstance(row, dict)
        and isinstance(row.get("table"), dict)
        and isinstance(row["table"].get("family"), str)
        and isinstance(row["table"].get("name"), str)
        and type(row["table"].get("handle")) is int
    }


def _assert_owned_task_slot_released(
    expected_netns: str,
    slot: int,
    owned_ifindex: int,
    owned_table_handle: int,
) -> None:
    """Assert our task's namespace, veth ifindex and nft table handle are gone.

    Comparing kernel identities (`ifindex` and nft table `handle`) instead of bare slot-derived
    names (`rth<slot>`, `ragon_task_<slot>`) prevents false failures when a concurrent worker
    acquires the same slot number right after `TaskEgress.drop` releases the table, while still
    failing if our own veth or table leaked.
    """
    assert expected_netns not in _netns_names()
    host_dev, task_dev = TaskEgress.devices(slot)
    links = _link_ifindices()
    assert task_dev not in links
    assert links.get(host_dev) != owned_ifindex
    assert _nft_table_handles().get(("ip", f"ragon_task_{slot}")) != owned_table_handle


def _host_ipv4_networks() -> list[ipaddress.IPv4Network]:
    out = subprocess.run(
        ["ip", "-j", "-4", "route", "show"], capture_output=True, text=True, check=True
    ).stdout
    networks: list[ipaddress.IPv4Network] = []
    for row in json.loads(out) if out.strip() else []:
        dst = row.get("dst") if isinstance(row, dict) else None
        if not isinstance(dst, str) or dst == "default":
            continue
        with contextlib.suppress(ValueError):
            net = ipaddress.ip_network(dst if "/" in dst else f"{dst}/32", strict=False)
            if isinstance(net, ipaddress.IPv4Network):
                networks.append(net)
    return networks


def _claim_peer_slot() -> tuple[str, str, str, str, str]:
    existing = _host_ipv4_networks()
    start = (os.getpid() * 17 + next(_PEER_SEQ)) % PEER_SLOTS
    for offset in range(PEER_SLOTS):
        slot = (start + offset) % PEER_SLOTS
        head = f"198.18.{slot // 64}.{(slot % 64) * 4}"
        subnet = ipaddress.IPv4Network(f"{head}/30")
        if any(subnet.overlaps(net) for net in existing):
            continue
        peer_ns = f"ragon-peer-{slot}"
        added = subprocess.run(
            ["ip", "netns", "add", peer_ns], capture_output=True, text=True, check=False
        )
        if added.returncode == 0:
            host_addr = f"198.18.{slot // 64}.{(slot % 64) * 4 + 1}"
            peer_addr = f"198.18.{slot // 64}.{(slot % 64) * 4 + 2}"
            return peer_ns, f"rph{slot}", f"rpc{slot}", host_addr, peer_addr
    raise RuntimeError("no free routed peer slot in 198.18.0.0/16")


@contextlib.contextmanager
def _peer_forward_passthrough(host_veth: str) -> Iterator[None]:
    """Allow `host_veth` past any host-wide `filter FORWARD` drop (e.g. Docker) while active."""
    handles: list[tuple[str, str, str, int]] = []
    chains = (
        ("ip", "filter", "FORWARD"),
        ("ip", "filter", "forward"),
        ("inet", "filter", "FORWARD"),
        ("inet", "filter", "forward"),
    )
    try:
        for family, table, chain in chains:
            shown = subprocess.run(
                ["nft", "list", "chain", family, table, chain],
                capture_output=True,
                text=True,
                check=False,
            )
            if shown.returncode != 0 or "policy drop" not in shown.stdout:
                continue
            for direction in ("iifname", "oifname"):
                added = subprocess.run(
                    [
                        "nft",
                        "-e",
                        "-j",
                        "insert",
                        "rule",
                        family,
                        table,
                        chain,
                        direction,
                        host_veth,
                        "accept",
                    ],
                    capture_output=True,
                    text=True,
                    check=True,
                )
                handle = next(
                    row["insert"]["rule"]["handle"]
                    for row in json.loads(added.stdout)["nftables"]
                    if isinstance(row, dict) and "insert" in row
                )
                handles.append((family, table, chain, int(handle)))
        yield
    finally:
        owned_handles: dict[tuple[str, str, str], set[int]] = {}
        for family, table, chain, handle in reversed(handles):
            owned_handles.setdefault((family, table, chain), set()).add(handle)
            subprocess.run(
                ["nft", "delete", "rule", family, table, chain, "handle", str(handle)],
                check=False,
                capture_output=True,
            )
        for (family, table, chain), expected_gone in owned_handles.items():
            after = subprocess.run(
                ["nft", "-j", "-a", "list", "chain", family, table, chain],
                capture_output=True,
                text=True,
                check=True,
            ).stdout
            live_handles = {
                row["rule"]["handle"]
                for row in json.loads(after).get("nftables", [])
                if isinstance(row, dict)
                and isinstance(row.get("rule"), dict)
                and type(row["rule"].get("handle")) is int
            }
            assert not (live_handles & expected_gone)


@contextlib.contextmanager
def _routed_peer(
    fail_after_link_step: int | None = None,
) -> Iterator[tuple[str, int, str, int, int]]:
    """Create a disposable routed peer namespace + veth and verify unfenced reachability first.

    Returns `(peer_addr, gate_port, host_addr, other_port, routed_port)` so `TaskEgress` points at
    the routed `peer_addr:gate_port` endpoint (exercising production FORWARD allow + primary-only
    masquerade), while `host_addr:other_port` exercises host INPUT denial and
    `peer_addr:routed_port` exercises routed FORWARD denial.
    """
    peer_ns, host_veth, peer_veth, host_addr, peer_addr = _claim_peer_slot()
    gate_proc: subprocess.Popen[str] | None = None
    routed_proc: subprocess.Popen[str] | None = None
    owned_peer_ifindex: int | None = None
    cleanup_err: BaseException | None = None
    try:
        for index, argv in enumerate(
            (
                ["ip", "link", "add", host_veth, "type", "veth", "peer", "name", peer_veth],
                ["ip", "link", "set", peer_veth, "netns", peer_ns],
                ["ip", "addr", "add", f"{host_addr}/30", "dev", host_veth],
                ["sysctl", "-q", "-w", f"net.ipv6.conf.{host_veth}.disable_ipv6=1"],
                ["ip", "link", "set", host_veth, "up"],
                [
                    "ip",
                    "netns",
                    "exec",
                    peer_ns,
                    "ip",
                    "addr",
                    "add",
                    f"{peer_addr}/30",
                    "dev",
                    peer_veth,
                ],
                ["ip", "netns", "exec", peer_ns, "ip", "link", "set", "lo", "up"],
                ["ip", "netns", "exec", peer_ns, "ip", "link", "set", peer_veth, "up"],
                ["ip", "netns", "exec", peer_ns, "ip", "route", "add", "default", "via", host_addr],
            )
        ):
            subprocess.run(argv, check=True, capture_output=True, text=True)
            if index == 0:
                owned_peer_ifindex = _link_ifindices()[host_veth]
            if fail_after_link_step == index:
                raise RuntimeError(f"injected-peer-setup-error-{index}")
        with (
            _peer_forward_passthrough(host_veth),
            _tcp_listener(host_addr, b"other\n") as other_port,
        ):
            gate_proc = subprocess.Popen(
                [
                    "ip",
                    "netns",
                    "exec",
                    peer_ns,
                    sys.executable,
                    "-c",
                    PEER_SERVER,
                    peer_addr,
                    "gate",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            routed_proc = subprocess.Popen(
                ["ip", "netns", "exec", peer_ns, sys.executable, "-c", PEER_SERVER, peer_addr],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            assert gate_proc.stdout is not None and routed_proc.stdout is not None
            gate_port = int(gate_proc.stdout.readline().strip())
            routed_port = int(routed_proc.stdout.readline().strip())
            assert gate_port != routed_port
            # Unfenced host control: all three endpoints must answer before testing the fence.
            assert _run_probe(None, peer_addr, gate_port, "gate") == (0, "gate")
            assert _run_probe(None, host_addr, other_port) == (0, "")
            assert _run_probe(None, peer_addr, routed_port) == (0, "")
            yield peer_addr, gate_port, host_addr, other_port, routed_port
    except BaseException as exc:
        cleanup_err = exc
        raise
    finally:
        for proc in (gate_proc, routed_proc):
            if proc is not None:
                proc.kill()
                proc.wait(timeout=5)
        subprocess.run(["ip", "link", "delete", host_veth], capture_output=True, check=False)
        subprocess.run(["ip", "netns", "delete", peer_ns], capture_output=True, check=False)
        try:
            assert peer_ns not in _netns_names()
            links = _link_ifindices()
            assert peer_veth not in links
            if owned_peer_ifindex is not None:
                assert links.get(host_veth) != owned_peer_ifindex
            else:
                assert host_veth not in links
        except BaseException:
            if cleanup_err is None:
                raise


def _local_git_fixture(root: Path) -> Path:
    repo = root / "origin-repo"
    repo.mkdir(parents=True, exist_ok=True)
    if (repo / ".git").exists():
        return repo
    for argv in (
        ["git", "init", "-q", "-b", "main"],
        ["git", "config", "user.name", "test"],
        ["git", "config", "user.email", "test@example.invalid"],
    ):
        subprocess.run(argv, cwd=repo, check=True, capture_output=True, text=True)
    (repo / "README.md").write_text("cloud task fixture\n", encoding="utf-8")
    subprocess.run(["git", "add", "README.md"], cwd=repo, check=True, capture_output=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=repo, check=True, capture_output=True)
    return repo


def _delete_forward_gate_allow(slot: int, gate_addr: str, gate_port: int) -> None:
    """Delete only the primary-gate `accept` rule from `ragon_task_<slot>` chain `forward`."""
    table_name = f"ragon_task_{slot}"
    shown = subprocess.run(
        ["nft", "-a", "list", "chain", "ip", table_name, "forward"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    target_handles = [
        line.rsplit("handle ", 1)[1].strip()
        for line in shown.splitlines()
        if f"ip daddr {gate_addr}" in line
        and f"tcp dport {gate_port}" in line
        and "accept" in line
        and "handle " in line
    ]
    assert len(target_handles) == 1, shown
    subprocess.run(
        ["nft", "delete", "rule", "ip", table_name, "forward", "handle", target_handles[0]],
        check=True,
        capture_output=True,
        text=True,
    )


def _clone_fixture_repo(
    fixture_repo: Path, cwd: str, env: dict[str, str], timeout: float
) -> Result:
    cloned = subprocess.run(
        [
            "git",
            "-c",
            "core.hooksPath=/dev/null",
            "clone",
            "--quiet",
            "--branch",
            "main",
            str(fixture_repo),
            ".",
        ],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )
    return Result(cloned.returncode, cloned.stdout, cloned.stderr)


def _run_fenced_node_job(
    tmp_path: Path,
    endpoints: tuple[str, int, str, int, int],
    tamper: Callable[[str, int], object] | None = None,
    after_drop: Callable[[int], None] | None = None,
    fail_in_runner: bool = False,
) -> tuple[Outcome, dict[str, list[object]]]:
    """Execute one real `NodeJob.run` + `Isolation` + `Sandbox` + `TaskEgress` lifecycle."""
    gate_addr, gate_port, host_addr, other_port, routed_port = endpoints
    fixture_repo = _local_git_fixture(tmp_path)
    task_script = tmp_path / "fake_ragon_task.py"
    task_script.write_text(FAKE_CLOUD_TASK, encoding="utf-8")
    task_id = f"fence296_{os.getpid()}_{secrets.token_hex(4)}"
    expected_netns = f"ragon-task-{task_id}"
    api_base = f"http://{gate_addr}:{gate_port}/v1"
    jobs_root = tmp_path / f"jobs_{task_id}"
    egress = TaskEgress(gate_addr, gate_port)
    observed: list[tuple[int, int, int]] = []
    tampered = False

    def drop_and_hook(netns_name: str) -> None:
        egress.drop(netns_name)
        if after_drop is not None and observed:
            after_drop(observed[0][0])

    def runner(argv, *, cwd, env, stdin, timeout) -> Result:
        nonlocal tampered
        assert stat.S_IMODE(Path(cwd).stat().st_mode) == 0o700
        assert stat.S_IMODE(Path(env["HOME"]).stat().st_mode) == 0o700
        assert "AWS_TOKEN" not in env and env.get("RAGON_API_BASE") == api_base
        if argv[0] != "podman":
            assert "clone" in argv
            return _clone_fixture_repo(fixture_repo, cwd, env, timeout)
        assert f"--network=ns:/run/netns/{expected_netns}" in argv
        slot = egress.slots[expected_netns]
        if not observed:
            host_dev, _ = TaskEgress.devices(slot)
            observed.append(
                (
                    slot,
                    _link_ifindices()[host_dev],
                    _nft_table_handles()[("ip", f"ragon_task_{slot}")],
                )
            )
        if fail_in_runner:
            raise RuntimeError("injected-runner-crash")
        if tamper is not None and not tampered:
            tampered = True
            tamper(expected_netns, slot)
        inner = list(argv[argv.index(IMAGE) + 1 :])
        if inner == ["ragon", "exec", "-"]:
            inner = [sys.executable, str(task_script)]
        ran = subprocess.run(
            ["ip", "netns", "exec", expected_netns, *inner],
            cwd=cwd,
            env=env,
            input=stdin,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        return Result(ran.returncode, ran.stdout, ran.stderr)

    isolation = Isolation(str(jobs_root), egress.make, drop_and_hook)
    sandbox = Sandbox(
        "linux",
        {"RAGON_API_BASE": api_base, "AWS_TOKEN": "host-secret"},
        which=lambda tool: shutil.which("ip") if tool == "podman" else shutil.which(tool),
    )
    sent: list[dict[str, object]] = []
    prompt = json.dumps(
        {"non_gate": [host_addr, other_port], "routed": [gate_addr, routed_port]}, sort_keys=True
    )
    outcome = NodeJob(isolation, sandbox, runner).run(
        job(
            task_id=task_id,
            setup_script="test -f README.md && ip link show lo >/dev/null",
            prompt=prompt,
        ),
        lambda doc: sent.append(doc) is not False,  # type: ignore[func-returns-value]
    )
    assert sent == [outcome.document()]
    assert not (jobs_root / task_id).exists() and not isolation.live and not egress.slots
    assert len(observed) == 1
    _assert_owned_task_slot_released(expected_netns, *observed[0])
    return outcome, (json.loads(outcome.turns[-1]["text"]) if outcome.turns else {})


def test_netns_fence_opt_in_skips_by_default_and_fails_closed_when_gated(tmp_path: Path) -> None:
    forward_on = tmp_path / "ip_forward_on"
    forward_on.write_text("1\n", encoding="ascii")
    forward_off = tmp_path / "ip_forward_off"
    forward_off.write_text("0\n", encoding="ascii")
    all_tools = lambda tool: f"/sbin/{tool}"  # noqa: E731

    assert _fence_missing("darwin", 0, all_tools, forward_on) == "needs Linux"
    assert _fence_missing("linux", 1000, all_tools, forward_on) == "needs root for ip netns"
    assert (
        _fence_missing("linux", 0, lambda tool: None if tool == "nft" else "/bin/x", forward_on)
        == "needs nft"
    )
    assert _fence_missing("linux", 0, all_tools, forward_off) == "needs net.ipv4.ip_forward=1"
    assert _fence_missing("linux", 0, all_tools, tmp_path / "missing").startswith("needs ")
    assert _fence_missing("linux", 0, all_tools, forward_on) == ""

    # Unopted default skips even when root prerequisites are present (never mutates live host).
    with pytest.raises(pytest.skip.Exception, match=FENCE_OPT_IN_ENV):
        _require_netns_fence({}, missing_reason="")
    # Release-gate mode fails closed rather than skipping when opt-in is missing.
    with pytest.raises(pytest.fail.Exception, match=RELEASE_GATE_ENV):
        _require_netns_fence({RELEASE_GATE_ENV: "1"}, missing_reason="")
    # Explicit opt-in fails closed rather than skipping when prerequisites are missing.
    with pytest.raises(pytest.fail.Exception, match="needs root for ip netns"):
        _require_netns_fence({FENCE_OPT_IN_ENV: "1"}, missing_reason="needs root for ip netns")
    # Explicit opt-in with satisfied prerequisites proceeds.
    _require_netns_fence({FENCE_OPT_IN_ENV: "1", RELEASE_GATE_ENV: "1"}, missing_reason="")


def test_netns_fence_probe_separates_connect_refusal_from_post_connect_and_arg_errors() -> None:
    with socket.socket() as closed_sock:
        closed_sock.bind(("127.0.0.1", 0))
        closed_port = closed_sock.getsockname()[1]

    with (
        _tcp_listener("127.0.0.1", b"gate\n") as gate_port,
        _tcp_listener("127.0.0.1", b"other\n") as other_port,
        _tcp_listener("127.0.0.1", None) as silent_port,
    ):
        # Connect-only against a silent client-speaks-first server succeeds (0), never false-3.
        assert _run_probe(None, "127.0.0.1", silent_port) == (0, "")
        assert _run_probe(None, "127.0.0.1", gate_port, "gate") == (0, "gate")
        # Post-connect banner mismatch or read timeout exits 4 (non-0 and non-3).
        assert _run_probe(None, "127.0.0.1", other_port, "gate") == (4, "")
        assert _run_probe(None, "127.0.0.1", silent_port, "gate") == (4, "")
        # Genuine connect-level refusal exits 3.
        assert _run_probe(None, "127.0.0.1", closed_port) == (3, "")
        # Invalid host or port arguments exit 2, never 3.
        assert _run_probe(None, "256.256.256.256", 443) == (2, "")
        assert _run_probe(None, "127.0.0.1", 70000) == (2, "")


def test_task_runs_under_the_real_netns_fence(tmp_path: Path) -> None:
    _require_netns_fence()
    with _routed_peer() as endpoints:
        outcome, seen = _run_fenced_node_job(tmp_path, endpoints)
        assert outcome.status == "completed", outcome.document()
        assert "probe.json" in outcome.diff
        assert seen == {"gate": [0, "gate"], "non-gate": [3, ""], "routed": [3, ""]}

        # Defense-in-depth: even if inside-netns nft rules are flushed, host input+forward drop.
        outcome_host_only, seen_host_only = _run_fenced_node_job(
            tmp_path,
            endpoints,
            tamper=lambda netns, _slot: subprocess.run(
                ["ip", "netns", "exec", netns, "nft", "flush", "ruleset"], check=True
            ),
        )
        assert outcome_host_only.status == "completed", outcome_host_only.document()
        assert seen_host_only == {"gate": [0, "gate"], "non-gate": [3, ""], "routed": [3, ""]}


def test_the_fence_probe_fails_when_the_fence_is_not_applied(tmp_path: Path) -> None:
    _require_netns_fence()
    with _routed_peer() as endpoints:
        gate_addr, gate_port, _, _, _ = endpoints

        # 1. Both inside rules and host table flushed (with postrouting NAT kept so routed
        #    private-source replies return): BOTH non-gate (input) and routed (forward) must
        #    individually connect (exit 0), and NodeJob.run must fail closed and clean up.
        def flush_both(netns: str, slot: int) -> None:
            subprocess.run(["ip", "netns", "exec", netns, "nft", "flush", "ruleset"], check=True)
            subprocess.run(
                ["nft", "flush", "chain", "ip", f"ragon_task_{slot}", "input"], check=True
            )
            subprocess.run(
                ["nft", "flush", "chain", "ip", f"ragon_task_{slot}", "forward"], check=True
            )

        unfenced_outcome, unfenced_seen = _run_fenced_node_job(tmp_path, endpoints, flush_both)
        assert unfenced_outcome.status == "failed"
        assert unfenced_outcome.error == "ragon exec failed."
        assert unfenced_seen["gate"] == [0, "gate"], unfenced_seen
        assert unfenced_seen["non-gate"] == [0, ""], unfenced_seen
        assert unfenced_seen["routed"] == [0, ""], unfenced_seen

        # 2. Breaking only host `input` (with inside flushed) opens non-gate and fails the task.
        def flush_input_only(netns: str, slot: int) -> None:
            subprocess.run(["ip", "netns", "exec", netns, "nft", "flush", "ruleset"], check=True)
            subprocess.run(
                ["nft", "flush", "chain", "ip", f"ragon_task_{slot}", "input"], check=True
            )

        input_outcome, input_seen = _run_fenced_node_job(tmp_path, endpoints, flush_input_only)
        assert input_outcome.status == "failed"
        assert input_seen == {"gate": [0, "gate"], "non-gate": [0, ""], "routed": [3, ""]}

        # 3. Breaking only host `forward` (with inside flushed) opens routed and fails the task.
        def flush_forward_only(netns: str, slot: int) -> None:
            subprocess.run(["ip", "netns", "exec", netns, "nft", "flush", "ruleset"], check=True)
            subprocess.run(
                ["nft", "flush", "chain", "ip", f"ragon_task_{slot}", "forward"], check=True
            )

        forward_outcome, forward_seen = _run_fenced_node_job(
            tmp_path, endpoints, flush_forward_only
        )
        assert forward_outcome.status == "failed"
        assert forward_seen == {"gate": [0, "gate"], "non-gate": [3, ""], "routed": [0, ""]}

        # 4. Omitting the routed primary-gate FORWARD allow rule breaks gate reachability (exit 3)
        #    and fails the task while both non-gate and routed denials stay closed.
        def drop_routed_gate_allow(_netns: str, slot: int) -> None:
            _delete_forward_gate_allow(slot, gate_addr, gate_port)

        no_gate_outcome, no_gate_seen = _run_fenced_node_job(
            tmp_path, endpoints, drop_routed_gate_allow
        )
        assert no_gate_outcome.status == "failed"
        assert no_gate_outcome.error == "ragon exec failed."
        assert no_gate_seen == {"gate": [3, ""], "non-gate": [3, ""], "routed": [3, ""]}


def test_netns_fence_teardown_is_ownership_safe_on_slot_reuse_and_peer_errors(
    tmp_path: Path,
) -> None:
    _require_netns_fence()
    # 1. Deterministic slot-reuse check: a second worker claims the exact same slot number inside
    #    the `drop` window before Worker A runs its post-run teardown assertions; Worker A verifies
    #    its own ifindex and nft table handle are gone without false-failing on Worker B's slot,
    #    and catches a genuine leak if its own handle/ifindex remain.
    with _routed_peer() as endpoints:
        gate_addr, gate_port, _, _, _ = endpoints
        reused_egress = TaskEgress(gate_addr, gate_port)
        reused_name = f"ragon-task-reuse296_{os.getpid()}_{secrets.token_hex(4)}"
        reused_slots: list[int] = []

        def claim_reused_slot(released_slot: int) -> None:
            assert reused_egress.make(reused_name) is True
            reused_slots.append(reused_egress.slots[reused_name])
            assert reused_egress.slots[reused_name] == released_slot

        try:
            outcome, seen = _run_fenced_node_job(tmp_path, endpoints, after_drop=claim_reused_slot)
            assert outcome.status == "completed"
            assert seen == {"gate": [0, "gate"], "non-gate": [3, ""], "routed": [3, ""]}
            assert len(reused_slots) == 1
            active_slot = reused_slots[0]
            active_host_dev, _ = TaskEgress.devices(active_slot)
            active_ifindex = _link_ifindices()[active_host_dev]
            active_handle = _nft_table_handles()[("ip", f"ragon_task_{active_slot}")]
            # Negative control for ownership check: if our own handle/ifindex were still present,
            # `_assert_owned_task_slot_released` fails even when `reused_name` is already ignored.
            with pytest.raises(AssertionError):
                _assert_owned_task_slot_released(
                    "ragon-task-already-gone", active_slot, active_ifindex, active_handle
                )
        finally:
            reused_egress.drop(reused_name)
        _assert_owned_task_slot_released(reused_name, active_slot, active_ifindex, active_handle)

        # Runner crash during task execution also fails closed and releases task slot + folders.
        crash_outcome, crash_seen = _run_fenced_node_job(tmp_path, endpoints, fail_in_runner=True)
        assert crash_outcome.status == "failed"
        assert crash_seen == {}

    # 2. Peer fixture error-path check: raising either mid-setup or inside `_routed_peer()` body
    #    still cleans up and verifies absence of `ragon-peer-*` namespaces, `rph*`/`rpc*` veths,
    #    and forward rules.
    before_ns = {name for name in _netns_names() if name.startswith("ragon-peer-")}
    before_links = {name for name in _link_names() if name.startswith(("rph", "rpc"))}
    with (
        pytest.raises(RuntimeError, match="injected-peer-setup-error-2"),
        _routed_peer(fail_after_link_step=2),
    ):
        pytest.fail("_routed_peer should have raised during setup")
    captured_peer: list[tuple[str, int, str, int, int]] = []
    with pytest.raises(RuntimeError, match="boom-in-peer-body"), _routed_peer() as err_endpoints:
        captured_peer.append(err_endpoints)
        raise RuntimeError("boom-in-peer-body")
    assert len(captured_peer) == 1
    after_ns = {name for name in _netns_names() if name.startswith("ragon-peer-")}
    after_links = {name for name in _link_names() if name.startswith(("rph", "rpc"))}
    assert after_ns - before_ns == set()
    assert after_links - before_links == set()
