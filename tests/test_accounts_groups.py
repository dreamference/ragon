"""Groups and per-user limits (Admin UI §12.4, RQ-29.1, RQ-60.1)."""

import json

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
