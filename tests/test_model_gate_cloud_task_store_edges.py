"""Edge behaviour of the cloud task store: file reads, pause bookkeeping, environment removal."""

from __future__ import annotations

import errno
import importlib.util
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks, bounded_text

REPO = "https://forge.example/acme/repo.git"


def test_bounded_text_counts_bytes_and_rejects_lone_surrogates() -> None:
    assert bounded_text("abc", 3)
    assert not bounded_text("abcd", 3)
    assert not bounded_text("\u00e9\u00e9", 3)  # two chars, four bytes
    assert bounded_text("\u00e9", 2)
    assert not bounded_text("\ud800", 10)  # cannot encode to UTF-8


def test_read_document_refuses_symlink_oversize_and_non_regular(tmp_path: Path) -> None:
    real = tmp_path / "real.json"
    real.write_text('{"a": 1}')
    assert CloudTasks.read_document(real, 100) == {"a": 1}
    with pytest.raises(ValueError):
        CloudTasks.read_document(real, 3)
    with pytest.raises(ValueError):
        CloudTasks.read_document(tmp_path, 100)


def test_read_document_refuses_a_symlink(tmp_path: Path) -> None:
    real = tmp_path / "real.json"
    real.write_text('{"a": 1}')
    link = tmp_path / "link.json"
    try:
        link.symlink_to(real)
    except (OSError, NotImplementedError):
        pytest.skip("symlinks are not available here")
    with pytest.raises(ValueError):
        CloudTasks.read_document(link, 100)


def test_read_document_turns_deep_nesting_into_value_error(tmp_path: Path) -> None:
    deep = tmp_path / "deep.json"
    deep.write_text("[" * 100000 + "]" * 100000)
    with pytest.raises(ValueError):
        CloudTasks.read_document(deep, 1 << 20)


def test_load_fails_closed_on_unusable_state_and_empty_when_absent(tmp_path: Path) -> None:
    tasks = CloudTasks(str(tmp_path))
    assert tasks.load() == {"environments": {}, "tasks": {}}
    (tmp_path / mgc.STATE_FILE).write_text(json.dumps({"tasks": []}))
    with pytest.raises(ValueError):
        tasks.load()


def test_load_prefers_store_dir_and_falls_back_to_the_state_dir_file(tmp_path: Path) -> None:
    tasks = CloudTasks(str(tmp_path))
    (tmp_path / mgc.STATE_FILE).write_text(json.dumps({"tasks": {"old": {}}}))
    (tmp_path / mgc.STORE_DIR).mkdir()
    # Upgrade case: state written before the store folder existed is still read.
    assert "old" in tasks.load()["tasks"]
    tasks.save({"environments": {}, "tasks": {"new": {}}})
    assert "new" in tasks.load()["tasks"]


@pytest.mark.skipif(os.name == "nt", reason="Windows reports 0666 for writable files")
def test_save_writes_the_state_file_owner_only(tmp_path: Path) -> None:
    tasks = CloudTasks(str(tmp_path))
    (tmp_path / mgc.STORE_DIR).mkdir()
    tasks.save({"environments": {}, "tasks": {}})
    assert (tmp_path / mgc.STORE_DIR / mgc.STATE_FILE).stat().st_mode & 0o777 == 0o600


def test_save_refuses_a_state_over_the_limit_and_leaves_no_temp_file(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    tasks = CloudTasks(str(tmp_path))
    tasks.save({"environments": {}, "tasks": {}})
    monkeypatch.setattr(mgc, "STATE_LIMIT", 20)
    with pytest.raises(ValueError):
        tasks.save({"environments": {}, "tasks": {"x": {"p": "y" * 100}}})
    # Windows keeps its lock file there.
    assert {p.name for p in tmp_path.iterdir()} - {mgc.LOCK_FILE} == {mgc.STATE_FILE}
    monkeypatch.undo()
    assert tasks.load() == {"environments": {}, "tasks": {}}


def test_remove_environment_refuses_unknown_bad_id_and_in_use(tmp_path: Path) -> None:
    tasks = CloudTasks(str(tmp_path))
    env = tasks.add_environment("repo", "https://example.com/r.git")
    assert env is not None
    assert not tasks.remove_environment("../x")
    assert not tasks.remove_environment("env_missing")
    for status in (mgc.PENDING, mgc.RUNNING):
        state = tasks.load()
        state["tasks"] = {"t1": {"environment_id": env, "status": status}, "junk": 5}
        tasks.save(state)
        assert not tasks.remove_environment(env)
    state = tasks.load()
    state["tasks"]["t1"]["status"] = mgc.COMPLETED
    tasks.save(state)
    assert tasks.remove_environment(env)
    assert env not in tasks.load()["environments"]


def test_add_environment_refuses_bad_inputs(tmp_path: Path) -> None:
    tasks = CloudTasks(str(tmp_path))
    ok = "https://example.com/r.git"
    assert tasks.add_environment("", ok) is None
    assert tasks.add_environment("x" * 101, ok) is None
    assert tasks.add_environment("l", "file:///etc") is None
    assert tasks.add_environment("l", ok, "s" * (mgc.SETUP_LIMIT + 1)) is None
    assert tasks.load()["environments"] == {}


def test_update_pause_away_then_return_accumulates_paused_seconds() -> None:
    task: dict = {"created_at": 100.0, "last_up_at": None}
    assert CloudTasks._update_pause(task, True, 150.0)
    assert task["paused_at"] == 100.0  # falls back to created_at
    assert not CloudTasks._update_pause(task, True, 160.0)  # already paused
    assert CloudTasks._update_pause(task, False, 200.0)
    assert task["paused_s"] == 100.0
    assert task["paused_at"] is None
    assert task["last_up_at"] == 200.0


def test_update_pause_up_task_only_stamps_after_the_status_step() -> None:
    task: dict = {"created_at": 0.0, "last_up_at": 100.0}
    assert not CloudTasks._update_pause(task, False, 100.0 + mgc.STATUS_STEP_S - 1)
    assert CloudTasks._update_pause(task, False, 100.0 + mgc.STATUS_STEP_S)
    assert task["last_up_at"] == 100.0 + mgc.STATUS_STEP_S


def test_expire_skips_paused_and_final_tasks_and_discounts_paused_time(tmp_path: Path) -> None:
    now = 10_000.0
    tasks = CloudTasks(str(tmp_path), clock=lambda: now)
    limit = mgc.JOB_LIMIT_S
    state = {
        "environments": {},
        "tasks": {
            "late": {"status": mgc.RUNNING, "created_at": now - limit - 1, "secret": "s"},
            "paused": {
                "status": mgc.RUNNING,
                "created_at": now - 5 * limit,
                "paused_at": now - 10,
            },
            "discounted": {
                "status": mgc.RUNNING,
                "created_at": now - limit - 50,
                "paused_s": 100.0,
            },
            "done": {"status": mgc.COMPLETED, "created_at": now - 5 * limit},
        },
    }
    tasks.save(state)
    tasks.expire(state)
    assert state["tasks"]["late"]["status"] == mgc.FAILED
    assert state["tasks"]["late"]["secret"] is None
    assert state["tasks"]["paused"]["status"] == mgc.RUNNING
    assert state["tasks"]["discounted"]["status"] == mgc.RUNNING
    assert state["tasks"]["done"]["status"] == mgc.COMPLETED
    assert tasks.load()["tasks"]["late"]["status"] == mgc.FAILED


def test_note_restart_pauses_running_tasks_from_last_seen_and_is_idempotent(
    tmp_path: Path,
) -> None:
    tasks = CloudTasks(str(tmp_path))
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    tasks.save(
        {
            "environments": {},
            "tasks": {
                "a": {"status": mgc.RUNNING, "created_at": 10.0, "last_up_at": 40.0},
                "b": {"status": mgc.RUNNING, "created_at": 20.0, "last_up_at": None},
                "c": {"status": mgc.RUNNING, "created_at": 1.0, "paused_at": 5.0},
                "d": {"status": mgc.PENDING, "created_at": 1.0},
            },
        }
    )
    tasks.note_restart()
    first = tasks.load()["tasks"]
    assert first["a"]["paused_at"] == 40.0
    assert first["b"]["paused_at"] == 20.0
    assert first["c"]["paused_at"] == 5.0
    assert "paused_at" not in first["d"]
    tasks.note_restart()
    assert tasks.load()["tasks"] == first


def test_note_restart_with_cloud_off_changes_nothing(tmp_path: Path) -> None:
    tasks = CloudTasks(str(tmp_path))
    tasks.save({"environments": {}, "tasks": {"a": {"status": mgc.RUNNING, "created_at": 1.0}}})
    tasks.note_restart()
    assert "paused_at" not in tasks.load()["tasks"]["a"]


def test_load_notices_starts_fresh_on_every_bad_shape(tmp_path: Path) -> None:
    tasks = CloudTasks(str(tmp_path))
    fresh = {"seq": 0, "items": []}
    assert tasks.load_notices() == fresh  # absent
    path = tmp_path / mgc.NOTICES_FILE
    for bad in (
        "not json",
        "[]",
        '{"seq": true, "items": []}',
        '{"seq": -1, "items": []}',
        '{"seq": 1, "items": {}}',
    ):
        path.write_text(bad)
        assert tasks.load_notices() == fresh
    path.write_text('{"seq": 3, "items": [{"a": 1}, 7, "x"]}')
    assert tasks.load_notices() == {"seq": 3, "items": [{"a": 1}]}


def test_mark_spooled_is_true_once_per_task_id_and_refuses_a_symlink(tmp_path: Path) -> None:
    fd = os.open(tmp_path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        assert CloudTasks._mark_spooled(fd, "t1")
        assert not CloudTasks._mark_spooled(fd, "t1")
        (tmp_path / ("t2" + mgc.SEEN)).symlink_to(tmp_path / "elsewhere")
        assert not CloudTasks._mark_spooled(fd, "t2")
        assert CloudTasks._mark_spooled(fd, "t3")
    finally:
        os.close(fd)


def test_expired_marker_is_removed_only_past_the_job_limit(tmp_path: Path) -> None:
    old = tmp_path / "old.seen"
    new = tmp_path / "new.seen"
    old.write_text("")
    new.write_text("")
    os.utime(old, (1000.0, 1000.0))
    os.utime(new, (1000.0 + mgc.JOB_LIMIT_S, 1000.0 + mgc.JOB_LIMIT_S))
    fd = os.open(tmp_path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        entries = {e.name: e for e in os.scandir(tmp_path)}
        now = 1000.0 + mgc.JOB_LIMIT_S + 1
        assert CloudTasks._expired(fd, entries["old.seen"], now)
        assert not CloudTasks._expired(fd, entries["new.seen"], now)
    finally:
        os.close(fd)
    assert not old.exists()
    assert new.exists()


# -- store space per member --------------------------------------------------------------------


def store(tmp_path):
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    tasks = CloudTasks(str(tmp_path))
    return tasks, tasks.add_environment("acme", REPO)


def create(tasks, env, user, prompt="add y"):
    content = [{"content_type": "text", "text": prompt}]
    doc = {
        "new_task": {"environment_id": env},
        "input_items": [{"type": "message", "role": "user", "content": content}],
    }
    return tasks.answer(user, "POST", "wham/tasks", {}, json.dumps(doc).encode())


def finish(tasks, identifier, diff, **report):
    state = tasks.load()
    state["tasks"][identifier].update(
        status=mgc.RUNNING, node_id="S", report_digest=mgc.digest("s")
    )
    tasks.save(state)
    return tasks.report("S", identifier, "s", {"status": "completed", "diff": diff, **report})


def used(tasks, user):
    mine = [t for t in tasks.load()["tasks"].values() if t["user"] == user]
    return len(json.dumps(mine))


@pytest.fixture
def small_store(tmp_path, monkeypatch):
    # Exercise eviction with KiB-sized snapshots instead of rewriting MiB-sized files.
    monkeypatch.setattr(mgc, "STATE_LIMIT", 32 * 1024)
    monkeypatch.setattr(mgc, "USER_LIMIT", 8 * 1024)
    monkeypatch.setattr(mgc, "PROMPT_LIMIT", 512)
    monkeypatch.setattr(mgc, "DIFF_LIMIT", 6 * 1024)
    return store(tmp_path)


def test_one_members_large_prompts_leave_room_for_the_others(small_store):
    tasks, env = small_store
    prompt = "\x01" * (mgc.PROMPT_LIMIT - 1) + "x"  # six bytes per control character in JSON
    identifiers = []
    for _ in range(6):
        code, made = create(tasks, env, "alice", prompt)
        assert code == 200, made
        identifiers.append(made["id"])
        state = tasks.load()
        state["tasks"][made["id"]]["status"] = mgc.COMPLETED
        tasks.save(state)
    stored = tasks.load()["tasks"]
    assert identifiers[0] not in stored
    assert stored[identifiers[-1]]["prompt"] == prompt
    assert used(tasks, "alice") <= mgc.USER_LIMIT
    assert create(tasks, env, "bob")[0] == 200


def test_one_members_large_results_leave_room_for_the_others(small_store):
    tasks, env = small_store
    diff = "+" * (mgc.DIFF_LIMIT - 1)
    identifiers = []
    for _ in range(3):
        code, made = create(tasks, env, "alice")
        assert code == 200, made
        identifiers.append(made["id"])
        code, result = finish(tasks, made["id"], diff)
        assert code == 200, result
    stored = tasks.load()["tasks"]
    assert identifiers[0] not in stored
    assert stored[identifiers[-1]]["diff"] == diff
    assert used(tasks, "alice") <= mgc.USER_LIMIT
    assert create(tasks, env, "bob")[0] == 200


@pytest.mark.skipif(
    sys.platform == "win32", reason="a Windows primary runs no cloud task, so no result comes"
)
def test_a_result_that_cannot_fit_keeps_the_diff_and_reports_its_location(tmp_path, monkeypatch):
    tasks, env = store(tmp_path)
    monkeypatch.setattr(mgc, "USER_LIMIT", 4096, raising=False)
    identifier = create(tasks, env, "alice")[1]["id"]
    diff = "+" * 8192
    assert finish(tasks, identifier, diff)[0] == mgc.HTTP_OK
    task = tasks.load()["tasks"][identifier]
    assert task["status"] == mgc.COMPLETED and task["diff"] == ""
    kept = f"{mgc.DIFFS_DIR}/{identifier}{mgc.DIFF_SUFFIX}"
    assert "storage limit" in task["error"] and kept in task["error"]
    assert (tmp_path / kept).read_text() == diff
    assert used(tasks, "alice") <= mgc.USER_LIMIT
    retry = tasks.report("S", identifier, "s", {"status": mgc.COMPLETED, "diff": "another diff"})
    assert retry == tasks.not_running()
    assert (tmp_path / kept).read_text() == diff


@pytest.mark.skipif(
    sys.platform == "win32", reason="a Windows primary runs no cloud task, so no result comes"
)
def test_a_result_that_cannot_fit_keeps_the_workers_words_and_its_error(tmp_path, monkeypatch):
    """#2120: only the diff goes to a file, and the user is told for how long."""
    tasks, env = store(tmp_path)
    monkeypatch.setattr(mgc, "USER_LIMIT", 4096, raising=False)
    identifier = create(tasks, env, "alice")[1]["id"]
    turns = [{"role": "assistant", "text": "I changed y."}]
    failed = {"status": mgc.FAILED, "error": "The tests failed.", "turns": turns}
    assert finish(tasks, identifier, "+" * 8192, **failed)[0] == mgc.HTTP_OK
    task = tasks.load()["tasks"][identifier]
    assert task["status"] == mgc.FAILED and task["diff"] == "" and task["turns"] == turns
    assert task["error"].startswith("The tests failed. The result is larger than")
    assert "for 7 days" in task["error"] and f"{identifier}{mgc.DIFF_SUFFIX}" in task["error"]
    # Words that do not fit either are dropped, and the error stays.
    other = create(tasks, env, "alice")[1]["id"]
    failed["turns"] = [{"role": "assistant", "text": "x" * 8192}]
    assert finish(tasks, other, "+" * 8192, **failed)[0] == mgc.HTTP_OK
    task = tasks.load()["tasks"][other]
    assert task["turns"] == [] and task["error"].startswith("The tests failed. ")


def test_a_member_whose_open_tasks_use_the_whole_limit_is_told_so(tmp_path, monkeypatch):
    tasks, env = store(tmp_path)
    monkeypatch.setattr(mgc, "USER_LIMIT", 4096, raising=False)
    assert create(tasks, env, "alice", "p" * 2000)[0] == 200
    code, refused = create(tasks, env, "alice", "p" * 2000)
    assert code == 429 and "storage limit" in refused["error"]["message"]


def test_a_full_store_answers_like_an_unwritable_one(tmp_path, monkeypatch):
    tasks, env = store(tmp_path)
    identifier = create(tasks, env, "alice")[1]["id"]
    state = tasks.load()
    state["tasks"][identifier].update(status=mgc.RUNNING, node_id="S", created_at=time.time())
    tasks.save(state)
    monkeypatch.setattr(mgc, "STATE_LIMIT", (tmp_path / mgc.STATE_FILE).stat().st_size)
    assert create(tasks, env, "bob")[0] == 503
    tasks.sync_away({"S"})  # pausing adds bytes; it must not raise
    tasks.clock = lambda: time.time() + 2 * mgc.JOB_LIMIT_S
    state = tasks.load()
    state["tasks"][identifier]["paused_at"] = None
    tasks.expire(state)
    report = {"status": "completed", "diff": "+y" * 500}
    (tmp_path / mgc.STATE_FILE).unlink()  # it says that the task ended, and that would stand
    state["tasks"][identifier].update(status=mgc.RUNNING)
    assert tasks.accept_report(state, state["tasks"][identifier], report)[0] == 503


# -- the store's lock ---------------------------------------------------------------------------

HOLDER = """
import sys
from dreamference.vllm_server.model_gate_cloud import CloudTasks
with CloudTasks(sys.argv[1]).changing():
    print("held", flush=True)
    sys.stdin.read()
"""


@pytest.fixture
def like_windows(monkeypatch):
    """No `fcntl`, no opening of a folder, and `msvcrt`, whose lock belongs to one open file."""
    if sys.platform == "win32":
        return
    import fcntl

    real_open = os.open

    def open_file(path, flags, mode=0o777, *, dir_fd=None):
        if dir_fd is None and Path(path).is_dir():
            raise PermissionError(errno.EACCES, "Permission denied", str(path))
        return real_open(path, flags, mode, dir_fd=dir_fd)

    def locking(descriptor, mode, _size):
        try:
            fcntl.flock(descriptor, mode)
        except BlockingIOError as error:
            raise PermissionError(errno.EACCES, "Permission denied") from error

    fake = SimpleNamespace(
        LK_NBLCK=fcntl.LOCK_EX | fcntl.LOCK_NB, LK_UNLCK=fcntl.LOCK_UN, locking=locking
    )
    monkeypatch.setitem(sys.modules, "fcntl", None)
    monkeypatch.setitem(sys.modules, "msvcrt", fake)
    monkeypatch.setattr(mgc, "fcntl", None, raising=False)
    monkeypatch.setattr(os, "open", open_file)


@pytest.mark.parametrize("folder", ["", mgc.STORE_DIR])
def test_the_store_can_be_changed_where_a_folder_cannot_be_opened(tmp_path, like_windows, folder):
    (tmp_path / folder).mkdir(exist_ok=True)
    tasks = CloudTasks(str(tmp_path))
    env = tasks.add_environment("acme", REPO)
    assert env in tasks.load()["environments"]
    assert tasks.remove_environment(env)
    assert (tmp_path / folder / mgc.STATE_FILE).is_file()


def test_the_lock_file_keeps_a_second_holder_out_and_lets_a_waiter_in(tmp_path, like_windows):
    first, second = CloudTasks(str(tmp_path)), CloudTasks(str(tmp_path))
    taken = threading.Event()

    def wait_for_it():
        with second._starts(wait=float("inf")) as held:
            if held:
                taken.set()

    waiter = threading.Thread(target=wait_for_it, daemon=True)
    with first.changing() as state:
        first.save(state)  # the thread that has the lock gets it again
        with pytest.raises(BlockingIOError), second.changing(wait=0):
            pass
        waiter.start()
        assert not taken.wait(0.2)
    assert taken.wait(10)
    waiter.join(10)


def test_a_wait_without_an_end_stops_at_an_error_that_is_not_a_held_lock(
    tmp_path, like_windows, monkeypatch
):
    def broken(_lock):
        raise OSError(errno.EINVAL, "Invalid argument")

    monkeypatch.setattr(CloudTasks, "_try_lock", staticmethod(broken))
    with (
        pytest.raises(OSError, match="Invalid"),
        CloudTasks(str(tmp_path))._starts(wait=mgc.math.inf),
    ):
        pass


def test_a_waiting_job_ends_after_its_day_where_no_worker_runs(tmp_path, like_windows):
    tasks, env = store(tmp_path)
    identifier = create(tasks, env, "alice")[1]["id"]
    state = tasks.load()
    state["tasks"][identifier].update(status=mgc.RUNNING, error=None)
    assert tasks._ends_wait(identifier, state["tasks"][identifier])


def test_another_process_is_kept_out_until_the_holder_dies(tmp_path):
    tasks = CloudTasks(str(tmp_path))
    with subprocess.Popen(
        [sys.executable, "-c", HOLDER, str(tmp_path)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        cwd=Path(__file__).parents[1],
    ) as holder:
        try:
            assert holder.stdout.readline().strip() == "held"
            with pytest.raises(BlockingIOError), tasks.changing(wait=0.1):
                pass
        finally:
            holder.kill()
    assert tasks.add_environment("acme", REPO) in tasks.load()["environments"]


def _windows_host(monkeypatch: pytest.MonkeyPatch):
    """A second copy of the module that locks as a Windows host does: a byte lock, no folder lock."""
    fcntl = pytest.importorskip("fcntl")

    def locking(descriptor: int, mode: int, _length: int) -> None:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_UN if mode == 0 else fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise OSError(errno.EACCES, "held") from error

    fake = SimpleNamespace(locking=locking, LK_UNLCK=0, LK_NBLCK=2)
    monkeypatch.setitem(sys.modules, "msvcrt", fake)
    spec = importlib.util.spec_from_file_location("windows_host_cloud", mgc.__file__)
    assert spec and spec.loader
    host = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(host)
    monkeypatch.setattr(host, "fcntl", None)
    return host


@pytest.mark.parametrize("first", ["host", "container"])
def test_a_windows_host_and_a_container_gate_exclude_each_other(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, first: str
) -> None:
    """#2581: the two lock different things, so each must also see the other's claim."""
    sides = {
        "host": _windows_host(monkeypatch).CloudTasks(str(tmp_path)),
        "container": CloudTasks(str(tmp_path)),
    }
    holder = sides.pop(first)
    (other,) = sides.values()
    with _windows_host(monkeypatch).CloudTasks(str(tmp_path)).changing():
        pass  # the host has used the store once: this machine shares it with Windows
    with holder.changing(), pytest.raises(BlockingIOError), other.changing(wait=0.05):
        pass
    with other.changing(wait=0.05) as state:  # freed: the other side gets it
        assert state["tasks"] == {}


@pytest.mark.parametrize("side", ["host", "container"])
def test_a_claim_left_by_a_dead_process_does_not_hold_the_store(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, side: str
) -> None:
    host = _windows_host(monkeypatch)
    with host.CloudTasks(str(tmp_path)).changing():
        pass
    tasks = (host.CloudTasks if side == "host" else CloudTasks)(str(tmp_path))
    mine, theirs = ("windows", "linux") if side == "host" else ("linux", "windows")
    claim = tmp_path / ".cloud-store.claim"
    claim.write_text(mine, encoding="utf-8")  # of this side: the lock just taken proves it dead
    with tasks.changing(wait=0.05):
        pass
    claim.write_text(theirs, encoding="utf-8")  # fresh, of the other side: it may be alive
    with pytest.raises(BlockingIOError), tasks.changing(wait=0.05):
        pass
    os.utime(claim, (time.time() - 3600,) * 2)
    with tasks.changing(wait=0.05):
        pass
    assert not claim.exists()


# A Windows host whose process ends while it gives the store back, before it has written the file
# that gives it the right to remove its claim. Where there is `fcntl`, a byte lock of the same kind.
DIES_WHILE_IT_LEAVES = """
import errno, os, sys
from types import SimpleNamespace
from dreamference.vllm_server import model_gate_cloud as mgc

if mgc.fcntl is not None:
    fcntl = mgc.fcntl
    def locking(descriptor, mode, _length):
        fcntl.flock(descriptor, fcntl.LOCK_UN if mode == 0 else fcntl.LOCK_EX | fcntl.LOCK_NB)
    sys.modules["msvcrt"] = SimpleNamespace(locking=locking, LK_UNLCK=0, LK_NBLCK=2)
    mgc.fcntl = None
with mgc.CloudTasks(sys.argv[1]).changing():
    os.fdopen = lambda *_args, **_kwargs: os._exit(7)
"""


def test_a_host_that_dies_while_it_leaves_does_not_hold_the_store(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    died = subprocess.run(
        [sys.executable, "-c", DIES_WHILE_IT_LEAVES, str(tmp_path)],
        cwd=Path(__file__).parents[1],
        check=False,
    )
    assert died.returncode == 7
    assert (tmp_path / mgc.CLAIM_FILE).read_bytes().startswith(b"windows ")
    host = mgc if mgc.fcntl is None else _windows_host(monkeypatch)
    tasks = host.CloudTasks(str(tmp_path))
    assert tasks.add_environment("acme", REPO) in tasks.load()["environments"]


def test_a_windows_host_shares_a_store_on_a_disk_without_hard_links(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def refuse(*_args, **_kwargs):
        raise OSError(errno.EINVAL, "Incorrect function")

    monkeypatch.setattr(os, "link", refuse)
    host = mgc if mgc.fcntl is None else _windows_host(monkeypatch)
    first, second = host.CloudTasks(str(tmp_path)), host.CloudTasks(str(tmp_path))
    with first.changing(), pytest.raises(BlockingIOError), second.changing(wait=0.05):
        pass
    assert second.add_environment("acme", REPO) in second.load()["environments"]
    assert sorted(entry.name for entry in tmp_path.iterdir()) == [mgc.LOCK_FILE, mgc.STATE_FILE]


def _files_of_a_change(module, store: Path) -> tuple[list[str], bytes | None, list[str]]:
    """The files of an unused store while `module` changes it, the claim's text, the files after."""
    claim = store / ".cloud-store.claim"
    with module.CloudTasks(str(store)).changing():
        held = sorted(entry.name for entry in store.iterdir())
        side = claim.read_bytes().split()[0] if claim.exists() else None  # then a word of its turn
    return held, side, sorted(entry.name for entry in store.iterdir())


_CLAIMED_BY_WINDOWS = (
    [".cloud-store.claim", ".cloud-store.lock"],
    b"windows",
    [".cloud-store.lock"],
)


def test_a_store_no_windows_host_has_used_gets_no_claim_file(tmp_path: Path) -> None:
    """On native Windows this process is the host that uses the store: it claims, then releases."""
    expected = _CLAIMED_BY_WINDOWS if mgc.fcntl is None else ([], None, [])
    assert _files_of_a_change(mgc, tmp_path) == expected


def test_a_windows_host_claims_from_its_first_use_of_the_store(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host = _windows_host(monkeypatch)
    assert _files_of_a_change(host, tmp_path) == _CLAIMED_BY_WINDOWS
