"""Groups and per-user limits (Admin UI §12.4, RQ-29.1, RQ-60.1)."""

import json
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from threading import Event

import pytest

from dreamference.accounts import groups as groups_module
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.groups import AccountsGroups

ANN, BOB, ZED = ("a" * 32, "b" * 32, "c" * 32)


@pytest.fixture
def groups(tmp_path):
    return AccountsGroups(tmp_path / "g" / "groups.json")


def test_precedence_user_then_group_then_fleet(groups):
    assert groups.effective_limits(ANN) == {"sessions": None, "tokensPerDay": None}
    groups.set_fleet_default(sessions=4, tokens_per_day=1000)
    groups.set_group("team", [ANN, BOB], sessions=2)
    assert groups.effective_limits(ANN) == {"sessions": 2, "tokensPerDay": 1000}
    groups.set_user_limits(ANN, tokens_per_day=0)
    assert groups.effective_limits(ANN) == {"sessions": 2, "tokensPerDay": 0}
    assert groups.effective_limits(ZED) == {"sessions": 4, "tokensPerDay": 1000}


def test_one_group_per_user_and_usage_map(groups):
    groups.set_group("a", [ANN])
    with pytest.raises(AccountsError):
        groups.set_group("b", [ANN])
    groups.set_group("a", [ANN, BOB])
    assert groups.user_groups() == {ANN: "a", BOB: "a"}
    assert groups.group_of(ZED) is None
    groups.remove_group("a")
    assert groups.user_groups() == {}
    with pytest.raises(AccountsError):
        groups.remove_group("a")


def test_set_user_limits_returns_old_and_new_and_clears(groups):
    out = groups.set_user_limits(ANN, sessions=3)
    assert out["old"]["sessions"] is None and out["new"]["sessions"] == 3
    groups.set_user_limits(ANN)
    assert ANN not in json.loads(groups._path.read_text(encoding="utf-8"))["users"]


@pytest.mark.parametrize("bad", [-1, 65, True, "3", 1.5])
def test_bad_session_limits_are_refused(groups, bad):
    with pytest.raises(AccountsError):
        groups.set_user_limits(ANN, sessions=bad)


def test_bad_names_refused(groups):
    for name in ("", "a b", "x" * 33, "../x", "team\n"):
        with pytest.raises(AccountsError):
            groups.set_group(name, [])
    for user_id in ("ann", "", ANN + "\n", ANN[:-1]):
        with pytest.raises(AccountsError):
            groups.set_group("ok", [user_id])
        with pytest.raises(AccountsError):
            groups.set_user_limits(user_id, sessions=1)


def test_a_damaged_file_is_an_error_not_no_limits(groups):
    groups.set_fleet_default(sessions=1)
    groups._path.write_text("{not json", encoding="utf-8")
    with pytest.raises(AccountsError):
        groups.effective_limits(ANN)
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


def test_file_mode_and_erase(groups):
    groups.set_group("team", [ANN])
    groups.set_user_limits(ANN, sessions=1)
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(groups._path)
    else:
        assert groups._path.stat().st_mode & 0o777 == 0o600
    groups.erase(ANN)
    assert groups.user_groups() == {}
    assert groups.effective_limits(ANN)["sessions"] is None


def test_concurrent_writers_serialize_without_dropping_updates(groups, monkeypatch):
    groups.set_user_limits(ANN, sessions=1)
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
        other.set_user_limits(BOB, sessions=4, tokens_per_day=1000)

    monkeypatch.setattr(groups, "_save", pause_before_save)
    with ThreadPoolExecutor(max_workers=2) as writers:
        first = writers.submit(groups.erase, ANN)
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

    assert groups.effective_limits(ANN) == {"sessions": None, "tokensPerDay": None}
    assert groups.effective_limits(BOB) == {"sessions": 4, "tokensPerDay": 1000}


def test_a_group_edit_and_an_account_removal_do_not_overwrite_each_other(groups, monkeypatch):
    """The admin runner and the account service write the same file from two processes."""
    groups.set_group("team", [ANN, BOB])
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
        other.erase(ANN)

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
        "members": [BOB],
        "sessions": 4,
        "tokensPerDay": None,
    }


@pytest.mark.parametrize(
    "members", [None, ANN, 7, {ANN: True}, [[ANN]], ["ann"], [ANN + "\n"], [ANN.upper()]]
)
def test_members_that_are_not_a_list_of_account_ids_are_refused(groups, members):
    groups.set_group("team", [BOB])
    with pytest.raises(AccountsError):
        groups.edit_group("team", {"members": members})
    assert groups.list_groups()["team"]["members"] == [BOB]


def old_file(groups, users, **members):
    """The file of release 0.9.12: people by username."""
    groups._path.parent.mkdir(parents=True, exist_ok=True)
    limits = {"sessions": None, "tokensPerDay": None}
    document = {
        "version": 1,
        "fleet": {"sessions": 4, "tokensPerDay": None},
        "groups": {
            name: {**limits, "sessions": 2, "members": who} for name, who in members.items()
        },
        "users": {name: {**limits, **own} for name, own in users.items()},
    }
    groups._path.write_text(json.dumps(document), encoding="utf-8")


def test_an_old_file_names_nobody_and_reads_the_same_before_and_after_the_change(groups):
    old_file(groups, {"ann": {"sessions": 7}, "cy": {"tokensPerDay": 0}}, team=["ann", "bob"])
    before = groups.read()

    assert before["groups"]["team"] == {"members": [], "sessions": 2, "tokensPerDay": None}
    assert before["users"] == {} and before["fleet"]["sessions"] == 4
    assert before["setAside"] == {
        "ann": {"group": "team", "sessions": 7, "tokensPerDay": None},
        "bob": {"group": "team", "sessions": None, "tokensPerDay": None},
        "cy": {"group": None, "sessions": None, "tokensPerDay": 0},
    }
    groups.convert()
    assert json.loads(groups._path.read_text(encoding="utf-8")) == before
    groups.convert()
    assert groups.read() == before


def test_set_aside_settings_go_to_the_chosen_account_and_what_does_not_fit_stays(groups):
    old_file(
        groups,
        {"ann": {"sessions": 7, "tokensPerDay": 9}, "bob": {"sessions": 1}},
        team=["ann"],
        gone=["bob"],
    )
    groups.set_user_limits(ANN, sessions=3)
    groups.remove_group("gone")

    assert groups.settle("ann", ANN, give=True) == {
        "group": None,
        "sessions": 7,
        "tokensPerDay": None,
    }
    assert groups.group_of(ANN) == "team"
    assert groups.effective_limits(ANN) == {"sessions": 3, "tokensPerDay": 9}
    assert groups.settle("bob", BOB, give=True) == {
        "group": "gone",
        "sessions": None,
        "tokensPerDay": None,
    }
    assert groups.effective_limits(BOB)["sessions"] == 1
    assert groups.settle("ann", ANN, give=False) is None
    assert groups.effective_limits(ANN) == {"sessions": 3, "tokensPerDay": 9}
    assert list(groups.read()["setAside"]) == ["bob"]
    with pytest.raises(AccountsError, match="set aside under the name ann"):
        groups.settle("ann", ANN, give=True)
    with pytest.raises(AccountsError, match="not the one you chose"):
        groups.settle("bob", BOB, give=True, live=lambda: {ANN: "ann"})
    assert list(groups.read()["setAside"]) == ["bob"]


def test_an_edit_and_an_erasure_leave_other_peoples_set_aside_settings(groups):
    old_file(groups, {"ann": {"sessions": 7}, "bob": {"sessions": 1}}, team=["ann"])
    groups.edit_group("team", {"tokensPerDay": 5})
    groups.set_user_limits(ZED, sessions=1)
    groups.edit_user_limits(ANN, {"tokensPerDay": 4})  # one field of the same person
    groups.erase(BOB)
    assert sorted(groups.read()["setAside"]) == ["ann", "bob"]
    groups.erase(BOB, "bob")
    assert groups.read()["setAside"] == {
        "ann": {"group": "team", "sessions": 7, "tokensPerDay": None}
    }


def test_a_group_over_the_limit_may_get_smaller_and_kept_members_count(groups, monkeypatch):
    monkeypatch.setattr(groups_module, "MAX_MEMBERS", 2)
    everyone = {BOB: "bob", ZED: "zed"}
    groups.set_group("team", [ANN, BOB])
    with pytest.raises(AccountsError, match="too many"):
        groups.edit_group("team", {"members": [BOB, ZED]}, live=lambda: everyone)
    saved = groups.edit_group("team", {"members": [ZED]}, live=lambda: everyone)
    assert saved["members"] == [ANN, ZED]
    monkeypatch.setattr(groups_module, "MAX_MEMBERS", 1)
    assert groups.edit_group("team", {"sessions": 1}, live=lambda: everyone)["sessions"] == 1


def test_an_erasure_says_what_keeps_the_person_in_the_file(groups, monkeypatch):
    def full_disk(_self, _data):
        raise OSError(28, "No space left on device")

    groups.set_group("research", [ANN])
    assert groups.blocked(BOB) == ""
    monkeypatch.setattr(AccountsGroups, "_save", full_disk)
    with pytest.raises(AccountsError) as refused:
        groups.erase(ANN)
    for part in (str(groups._path), "No space left on device", "do not delete"):
        assert part in str(refused.value)
    assert str(groups._path) in groups.blocked(ANN)


def test_an_erasure_without_a_file_makes_none(groups):
    groups.erase(ANN, "ann")
    assert not groups._path.exists()
    assert groups.blocked(ANN) == ""


def test_a_file_that_cannot_be_opened_is_no_empty_file(groups):
    groups._path.mkdir(parents=True)
    with pytest.raises(AccountsError, match="cannot be read"):
        groups.list_groups()
