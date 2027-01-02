"""Version two budget settings are readable from the gate's mounted state."""

import json

import pytest

from dreamference.accounts.groups import AccountsGroups

MEMBER = "a" * 32


def test_old_token_limits_do_nothing_until_confirmed(tmp_path):
    from dreamference.accounts.usage_budgets import BudgetFile

    legacy = tmp_path / "groups.json"
    old = AccountsGroups(legacy)
    old.set_fleet_default(4, 800)
    old.set_group("group1", [MEMBER, "b" * 32], 2, 0)
    old.set_user_limits(MEMBER, 1, 200)
    old.set_user_limits("b" * 32, 1, 300)  # removed: no part of the snapshot
    gate = tmp_path / "gate"
    store = BudgetFile(gate)
    document = store.prepare(legacy, {MEMBER: "member1"})
    assert document["version"] == 2
    assert document["settings"]["weights"] == {"new": 1, "cached": 0.1, "written": 5}
    assert document["users"] == {}
    assert document["settings"]["default"] == {"day": None, "month": None}
    group = document["groups"][0]
    assert group["members"] == ["member1"]
    assert group["shared"] == group["eachMember"] == {"day": None, "month": None}
    assert group["action"] == "slow"
    assert document["suggestions"] == {
        "default": 800,
        "groups": {"group1": 0},
        "users": {"member1": 200},
    }
    assert old.effective_limits(MEMBER)["sessions"] == 1
    store.confirm("groups", "group1")
    store.confirm("users", "member1")
    store.confirm("default")
    restored = BudgetFile(gate).prepare(legacy)
    assert restored["groups"][0]["eachMember"]["day"] == 0
    assert restored["groups"][0]["shared"]["day"] is None
    assert restored["users"]["member1"]["day"] == 200
    assert restored["settings"]["default"]["day"] == 800
    assert restored["suggestions"] == {"default": None, "groups": {}, "users": {}}
    assert restored == json.loads((gate / "usage-budgets.json").read_text())


def test_settings_and_overlapping_groups_round_trip(tmp_path):
    from dreamference.accounts.usage_budgets import BudgetFile

    store = BudgetFile(tmp_path)
    doc = store.prepare(tmp_path / "absent")
    doc["settings"].update(zone="Europe/Lisbon", weights={"new": 2, "cached": 0.02, "written": 3})
    for name in ("last", "first"):
        doc["groups"].append(
            {
                "name": name,
                "members": ["member1"],
                "shared": {"day": 7, "month": 51},
                "eachMember": {"day": None, "month": 23},
                "action": "stop",
            }
        )
    store.save(doc)
    assert BudgetFile(tmp_path).read() == doc


@pytest.mark.parametrize("damaged", ["{", '{"version": 2}', '{"version": 9}'])
def test_damaged_file_is_preserved(tmp_path, damaged):
    from dreamference.accounts.usage_budgets import BudgetFile

    gate = tmp_path / "gate"
    gate.mkdir()
    target = gate / "usage-budgets.json"
    target.write_text(damaged)
    with pytest.raises(ValueError):
        BudgetFile(gate).prepare(tmp_path / "groups.json")
    assert target.read_text() == damaged


def test_invalid_edits_and_stale_edits_preserve_current_policy(tmp_path):
    from dreamference.accounts.usage_budgets import BudgetFile

    store = BudgetFile(tmp_path)
    original = store.prepare(tmp_path / "absent")
    updated = store.read()
    updated["settings"]["weights"]["cached"] = 0.125
    with pytest.raises(ValueError):
        store.save(updated)
    assert store.read() == original
    updated["settings"]["weights"]["cached"] = 0
    store.save(updated, expected=original)
    with pytest.raises(ValueError):
        store.save(original, expected=original)
    assert store.read() == updated


def test_bad_legacy_file_does_not_finish_upgrade(tmp_path):
    from dreamference.accounts.accounts_error import AccountsError
    from dreamference.accounts.usage_budgets import BudgetFile

    old = tmp_path / "groups.json"
    old.write_text("{")
    store = BudgetFile(tmp_path)
    with pytest.raises(AccountsError):
        store.prepare(old)
    assert old.read_text() == "{"
    assert not store.path.exists()
    old.unlink()
    AccountsGroups(old).set_fleet_default(1, 0)
    assert store.prepare(old)["suggestions"]["default"] == 0
