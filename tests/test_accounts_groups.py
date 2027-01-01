"""Groups and per-user limits (Admin UI §12.4, RQ-29.1, RQ-60.1)."""

import json
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from threading import Event

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.groups import AccountsGroups


@pytest.fixture
def groups(tmp_path):
    return AccountsGroups(tmp_path / "g" / "groups.json")


def test_precedence_user_then_group_then_fleet(groups):
    assert groups.effective_limits("ann") == {"sessions": None, "tokensPerDay": None}
    groups.set_fleet_default(sessions=4, tokens_per_day=1000)
    groups.set_group("team", ["ann", "bob"], sessions=2)
    assert groups.effective_limits("ann") == {"sessions": 2, "tokensPerDay": 1000}
    groups.set_user_limits("ann", tokens_per_day=0)
    assert groups.effective_limits("ann") == {"sessions": 2, "tokensPerDay": 0}
    assert groups.effective_limits("zed") == {"sessions": 4, "tokensPerDay": 1000}


def test_one_group_per_user_and_usage_map(groups):
    groups.set_group("a", ["ann"])
    with pytest.raises(AccountsError):
        groups.set_group("b", ["ann"])
    groups.set_group("a", ["ann", "bob"])
    assert groups.user_groups() == {"ann": "a", "bob": "a"}
    assert groups.group_of("cy") is None
    groups.remove_group("a")
    assert groups.user_groups() == {}
    with pytest.raises(AccountsError):
        groups.remove_group("a")


def test_set_user_limits_returns_old_and_new_and_clears(groups):
    out = groups.set_user_limits("ann", sessions=3)
    assert out["old"]["sessions"] is None and out["new"]["sessions"] == 3
    groups.set_user_limits("ann")
    assert "ann" not in json.loads(groups._path.read_text(encoding="utf-8"))["users"]


@pytest.mark.parametrize("bad", [-1, 65, True, "3", 1.5])
def test_bad_session_limits_are_refused(groups, bad):
    with pytest.raises(AccountsError):
        groups.set_user_limits("ann", sessions=bad)


def test_bad_names_refused(groups):
    for name in ("", "a b", "x" * 33, "../x"):
        with pytest.raises(AccountsError):
            groups.set_group(name, [])
    with pytest.raises(AccountsError):
        groups.set_group("ok", ["bad name"])


def test_a_damaged_file_is_an_error_not_no_limits(groups):
    groups.set_fleet_default(sessions=1)
    groups._path.write_text("{not json", encoding="utf-8")
    with pytest.raises(AccountsError):
        groups.effective_limits("ann")
    groups._path.write_text(
        json.dumps(
            {
                "version": 1,
                "fleet": {"sessions": 999, "tokensPerDay": None},
                "groups": {},
                "users": {},
            }
        ),
        encoding="utf-8",
    )
    with pytest.raises(AccountsError):
        groups.list_groups()


def test_file_mode_and_forget_user(groups):
    groups.set_group("team", ["ann"])
    groups.set_user_limits("ann", sessions=1)
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(groups._path)
    else:
        assert groups._path.stat().st_mode & 0o777 == 0o600
    groups.forget_user("ann")
    assert groups.user_groups() == {}
    assert groups.effective_limits("ann")["sessions"] is None


def test_concurrent_writers_serialize_without_dropping_updates(groups, monkeypatch):
    groups.set_user_limits("member-a", sessions=1)
    other = AccountsGroups(groups._path)
    ready = Event()
    release = Event()
    started = Event()
    save = groups._save

    def pause_before_save(data):
        ready.set()
        if not release.wait(10):
            raise RuntimeError("The test did not release the first writer")
        save(data)

    def update_other():
        started.set()
        other.set_user_limits("member-b", sessions=4, tokens_per_day=1000)

    monkeypatch.setattr(groups, "_save", pause_before_save)
    with ThreadPoolExecutor(max_workers=2) as writers:
        first = writers.submit(groups.forget_user, "member-a")
        try:
            if not ready.wait(10):
                raise RuntimeError("The first writer did not reach its save")
            second = writers.submit(update_other)
            if not started.wait(10):
                raise RuntimeError("The second writer did not start")
            with suppress(TimeoutError):
                second.result(timeout=1)
        finally:
            release.set()
        first.result(timeout=10)
        second.result(timeout=10)

    assert groups.effective_limits("member-a") == {"sessions": None, "tokensPerDay": None}
    assert groups.effective_limits("member-b") == {"sessions": 4, "tokensPerDay": 1000}


def test_a_group_edit_and_an_account_removal_do_not_overwrite_each_other(groups, monkeypatch):
    """The admin runner and the account service write the same file from two processes."""
    groups.set_group("team", ["member-a", "member-b"])
    other = AccountsGroups(groups._path)
    ready = Event()
    release = Event()
    started = Event()
    save = groups._save

    def pause_before_save(data):
        ready.set()
        if not release.wait(10):
            raise RuntimeError("The test did not release the first writer")
        save(data)

    def remove_account():
        started.set()
        other.forget_user("member-a")

    monkeypatch.setattr(groups, "_save", pause_before_save)
    with ThreadPoolExecutor(max_workers=2) as writers:
        first = writers.submit(groups.edit_group, "team", {"sessions": 4})
        try:
            if not ready.wait(10):
                raise RuntimeError("The first writer did not reach its save")
            second = writers.submit(remove_account)
            if not started.wait(10):
                raise RuntimeError("The second writer did not start")
            with suppress(TimeoutError):
                second.result(timeout=1)
        finally:
            release.set()
        first.result(timeout=10)
        second.result(timeout=10)

    assert groups.list_groups()["team"] == {
        "members": ["member-b"],
        "sessions": 4,
        "tokensPerDay": None,
    }


@pytest.mark.parametrize("members", [None, "ann", 7, {"ann": True}, [["ann"]]])
def test_members_that_are_not_a_list_of_names_are_refused(groups, members):
    groups.set_group("team", ["bob"])
    with pytest.raises(AccountsError):
        groups.edit_group("team", {"members": members})
    assert groups.list_groups()["team"]["members"] == ["bob"]


def test_forget_removed_says_when_the_file_cannot_be_written(groups, monkeypatch):
    def full_disk(_self, _data):
        raise OSError("No space left on device")

    groups.set_group("research", ["ann"])
    assert groups.forget_removed("bo") == ""
    monkeypatch.setattr(AccountsGroups, "_save", full_disk)
    assert "groups.json" in groups.forget_removed("ann")


def test_forget_removed_says_nothing_and_writes_nothing_without_a_file(groups, tmp_path):
    assert groups.forget_removed("ann") == ""
    assert list(tmp_path.iterdir()) == []
