"""Edge behaviour of the cloud task store: file reads, pause bookkeeping, environment removal."""

from __future__ import annotations

import json
import os
from pathlib import Path

import pytest

from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks, bounded_text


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
    assert sorted(p.name for p in tmp_path.iterdir()) == [mgc.STATE_FILE]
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
