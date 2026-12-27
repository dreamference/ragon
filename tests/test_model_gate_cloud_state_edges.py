"""Edge cases of the cloud task state in the gate: persistence, pause clocks, expiry, removal."""

import json
import os

import pytest

from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

REPO = "https://example.org/acme/app.git"


def make(tmp_path, now=None):
    clock = now if now is not None else [1000.0]
    return CloudTasks(str(tmp_path), lambda: clock[0]), clock


def running_task(**extra):
    task = {
        "status": mgc.RUNNING,
        "node_id": "n1",
        "created_at": 100.0,
        "last_up_at": None,
        "paused_at": None,
    }
    task.update(extra)
    return task


def test_a_missing_state_is_empty_but_an_unusable_one_raises_so_the_gate_fails_closed(tmp_path):
    tasks, _ = make(tmp_path)
    assert tasks.load() == {"environments": {}, "tasks": {}}
    path = tmp_path / mgc.STATE_FILE
    for bad in (b"not json", b"[]", b'{"tasks": 3}'):
        path.write_bytes(bad)
        with pytest.raises(ValueError):
            tasks.load()


def test_state_in_the_writable_store_wins_and_a_legacy_file_is_still_read(tmp_path):
    tasks, _ = make(tmp_path)
    legacy = {"environments": {"old": {}}, "tasks": {}}
    (tmp_path / mgc.STATE_FILE).write_text(json.dumps(legacy))
    assert tasks.load() == legacy  # an upgrade from a state kept beside cloud.json
    (tmp_path / mgc.STORE_DIR).mkdir()
    assert tasks.load() == legacy  # an empty store still reads the legacy file
    tasks.save({"environments": {}, "tasks": {"t": {}}})
    assert (tmp_path / mgc.STORE_DIR / mgc.STATE_FILE).exists()
    assert "t" in tasks.load()["tasks"]  # the store's own file now wins
    assert json.loads((tmp_path / mgc.STATE_FILE).read_text()) == legacy  # legacy left alone


def test_a_store_that_is_a_file_is_not_used(tmp_path):
    (tmp_path / mgc.STORE_DIR).write_text("x")
    tasks, _ = make(tmp_path)
    assert tasks.store_dir() == tmp_path


@pytest.mark.skipif(os.name == "nt", reason="POSIX file modes")
def test_save_is_owner_only_and_an_oversized_state_keeps_the_old_file_and_no_temp(
    tmp_path, monkeypatch
):
    tasks, _ = make(tmp_path)
    tasks.save({"environments": {}, "tasks": {}})
    path = tmp_path / mgc.STATE_FILE
    assert path.stat().st_mode & 0o777 == 0o600
    before = path.read_bytes()
    monkeypatch.setattr(mgc, "STATE_LIMIT", 40)
    with pytest.raises(ValueError):
        tasks.save({"environments": {}, "tasks": {"t": {"prompt": "x" * 100}}})
    assert path.read_bytes() == before
    assert [p.name for p in tmp_path.iterdir()] == [mgc.STATE_FILE]


def test_an_environment_in_use_by_a_live_task_is_not_removed_but_a_finished_one_is(tmp_path):
    tasks, _ = make(tmp_path)
    env = tasks.add_environment("acme", REPO)
    state = tasks.load()
    state["tasks"]["t1"] = {"environment_id": env, "status": mgc.PENDING}
    tasks.save(state)
    assert tasks.remove_environment(env) is False
    state["tasks"]["t1"]["status"] = mgc.FAILED
    tasks.save(state)
    assert tasks.remove_environment("not an id") is False
    assert tasks.remove_environment("env_ffffffffffff") is False
    assert tasks.remove_environment(env) is True
    assert env not in tasks.load()["environments"]


def test_an_environment_with_a_bad_label_or_script_is_refused_and_nothing_is_saved(tmp_path):
    tasks, _ = make(tmp_path)
    assert tasks.add_environment("", REPO) is None
    assert tasks.add_environment("x" * 101, REPO) is None
    assert tasks.add_environment("ok", REPO, setup_script=5) is None  # type: ignore[arg-type]
    assert not (tmp_path / mgc.STATE_FILE).exists()


def test_the_pause_clock_starts_from_the_last_sign_of_life_and_a_return_banks_the_gap():
    now = 500.0
    task = running_task(last_up_at=300.0)
    assert CloudTasks._update_pause(task, True, now) is True
    assert task["paused_at"] == 300.0  # not "now": the outage began at the last sighting
    assert CloudTasks._update_pause(task, True, now) is False  # already paused
    assert CloudTasks._update_pause(task, False, 700.0) is True
    assert task["paused_s"] == 400.0 and task["paused_at"] is None and task["last_up_at"] == 700.0
    fresh = running_task()
    CloudTasks._update_pause(fresh, True, now)
    assert fresh["paused_at"] == 100.0  # no sighting yet: the creation time


def test_an_online_task_only_refreshes_its_sighting_every_status_step():
    task = running_task(last_up_at=1000.0)
    assert CloudTasks._update_pause(task, False, 1000.0 + mgc.STATUS_STEP_S - 0.1) is False
    assert task["last_up_at"] == 1000.0
    assert CloudTasks._update_pause(task, False, 1000.0 + mgc.STATUS_STEP_S) is True
    assert task["last_up_at"] == 1000.0 + mgc.STATUS_STEP_S


def test_a_restart_pauses_only_unpaused_running_tasks_and_only_when_cloud_is_on(tmp_path):
    tasks, _ = make(tmp_path)
    state = {
        "environments": {},
        "tasks": {
            "a": running_task(last_up_at=400.0),
            "b": running_task(paused_at=50.0),
            "c": running_task(status=mgc.PENDING),
            "d": running_task(),
        },
    }
    tasks.save(state)
    tasks.note_restart()  # cloud.json absent: off, nothing changes
    assert tasks.load() == state
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    tasks.note_restart()
    after = tasks.load()["tasks"]
    assert after["a"]["paused_at"] == 400.0 and after["d"]["paused_at"] == 100.0
    assert after["b"]["paused_at"] == 50.0 and after["c"]["paused_at"] is None


def test_an_unreadable_state_does_not_break_the_restart_or_the_away_sync(tmp_path):
    tasks, _ = make(tmp_path)
    (tmp_path / mgc.CLOUD_FILE).write_text('{"enabled": true}')
    (tmp_path / mgc.STATE_FILE).write_text("{broken")
    tasks.note_restart()
    tasks.sync_away({"n1"})
    assert tasks.running_nodes() == set()
    assert (tmp_path / mgc.STATE_FILE).read_text() == "{broken"


def test_expiry_counts_active_time_only_and_ends_pending_tasks_too(tmp_path):
    tasks, now = make(tmp_path, [0.0])
    limit = mgc.JOB_LIMIT_S
    state = {
        "environments": {},
        "tasks": {
            "slow": running_task(created_at=0.0, secret="s"),
            "banked": running_task(created_at=0.0, paused_s=500.0),
            "away": running_task(created_at=0.0, paused_at=10.0),
            "waiting": {"status": mgc.PENDING, "created_at": 0.0, "secret": "p"},
            "done": {"status": mgc.FAILED, "created_at": 0.0, "error": None},
        },
    }
    tasks.save(state)
    now[0] = limit
    tasks.expire(state)
    assert state["tasks"]["slow"]["status"] == mgc.FAILED
    assert state["tasks"]["slow"]["secret"] is None
    assert state["tasks"]["waiting"]["status"] == mgc.FAILED
    assert state["tasks"]["banked"]["status"] == mgc.RUNNING  # 500 s of outage not counted
    assert state["tasks"]["away"]["status"] == mgc.RUNNING  # paused: no expiry
    assert state["tasks"]["done"]["error"] is None
    assert json.loads((tmp_path / mgc.STATE_FILE).read_text())["tasks"]["slow"]["error"]


@pytest.mark.parametrize(
    "url",
    [
        "file:///etc/passwd",
        "ext::sh -c x",
        "--upload-pack=x",
        "/srv/repo",
        "https://a/../b",
        "https://a/b c",
        "https://a/b\x01",
        "https://" + "a" * 600,
        "",
        5,
        None,
    ],
)
def test_repo_urls_a_node_must_not_clone_are_refused(url):
    assert mgc.repo_url_ok(url) is False


@pytest.mark.parametrize(
    "url", [REPO, "ssh://git@example.org/acme/app.git", "git@example.org:acme/app.git"]
)
def test_remote_repo_urls_are_accepted(url):
    assert mgc.repo_url_ok(url) is True


def test_task_details_carry_what_cloud_status_prints():
    """Bug #3830: `ragon cloud status <task>` reads the task and its state from the details."""
    task = finished_task()
    details = CloudTasks.details(task, [task])
    assert details["task"]["title"] == "change one file"
    assert details["task"]["created_at"] == 100.0
    assert (
        details["task_status_display"] == CloudTasks.list_item(task, [task])["task_status_display"]
    )


def finished_task(**extra):
    return running_task(
        id="task_1",
        title="change one file",
        environment_id="env_1",
        environment_label="app",
        prompt="change one file",
        updated_at=101.0,
        **{"diff": "", "turns": [], "error": None, **extra},
    )


@pytest.mark.parametrize("said", [[], [{"role": "assistant", "text": "I changed y."}]])
def test_a_tasks_error_is_among_the_texts_the_client_shows(said):
    """#2120: the pinned client shows `error` only when the turn has no text."""
    task = finished_task(turns=said, error="The primary keeps the diff for 7 days.")
    turn = CloudTasks.details(task, [])["current_assistant_turn"]
    texts = [part["text"] for item in turn["output_items"] for part in item["content"]]
    assert texts == [t["text"] for t in said] + ["Error: The primary keeps the diff for 7 days."]
    assert turn["error"]["message"] == task["error"]
