"""The re-check, signing-key and password-policy actions and the lock state of the listing (§4.2, §6.1-6.3).

They run through `AdminRunner.run` as the Admin API calls them: reads need no second step, every
change does, and a person who is not an admin or a secondary refuses before anything is read.
"""

from __future__ import annotations

import json
import time
from pathlib import Path

import pytest
from test_admin_accounts import PrimaryAccountsEnv

from dreamference.accounts.accounts_key_admin import AccountsKeyAdmin
from dreamference.accounts.accounts_limiter import ACCOUNT_FAILURES, AccountsLimiter
from dreamference.accounts.accounts_store import NO_PASSWORD_HASH, AccountsStore
from dreamference.accounts.accounts_unlocks import AccountsUnlocks
from dreamference.admin.enterprise import AdminEnterprise
from dreamference.config.config_path_resolver import ConfigPathResolver

READS = ("node.sso.recheck.status", "node.sso.password-policy", "node.signing-key.status")
CHANGES = (
    ("node.sso.recheck.now", {}),
    ("node.sso.recheck.interval", {"hours": 6}),
    ("node.sso.recheck.confirm", {}),
    ("node.sso.recheck.release", {}),
    ("node.sso.recheck.on", {}),
    ("node.sso.recheck.off", {"reason": "provider maintenance"}),
    ("node.signing-key.rotate", {}),
    ("node.signing-key.rotate-and-retire", {}),
    ("node.signing-key.auto", {"days": "90"}),
)
SOURCE = "203.0.113.9"


@pytest.fixture
def env(monkeypatch) -> PrimaryAccountsEnv:
    primary = PrimaryAccountsEnv(Path.home())
    monkeypatch.setattr(
        AccountsStore, "_journal", lambda _self, line: primary.audit_lines.append(line)
    )
    monkeypatch.setattr(AccountsKeyAdmin, "paired_members", classmethod(lambda cls: []))
    return primary


def test_every_action_is_an_enterprise_action():
    for action in (*READS, *(name for name, _ in CHANGES)):
        assert AdminEnterprise.handles(action), action


def test_reads_run_for_the_admin_without_the_second_step(env):
    for action in READS:
        answer = env.run(action)
        assert answer["ok"] is True, (action, answer)
    assert env.run("node.sso.recheck.status")["fields"]["hours"] == 4
    assert env.run("node.sso.password-policy")["fields"]["active"] is False
    assert env.run("node.signing-key.status")["fields"]["current"]["kid"]


def test_every_change_needs_the_second_step(env):
    for action, inputs in CHANGES:
        answer = env.run(action, inputs)
        assert answer["ok"] is False and answer.get("refused") == "step_up", action
    assert env.run("node.sso.recheck.status")["fields"]["hours"] == 4


def test_a_person_who_is_not_an_admin_is_refused_everywhere(env):
    ana = {"id": env.ana_id, "username": "ana"}
    for action, inputs in [(name, {}) for name in READS] + list(CHANGES):
        answer = env.run(action, inputs, actor=ana, step_up=True)
        assert answer["ok"] is False and answer.get("refused") == "ownership", action


def test_a_secondary_refuses_reads_and_changes(env):
    advert = env.home / ".config" / "dreamference" / "node-advertise.json"
    advert.parent.mkdir(parents=True, exist_ok=True)
    advert.write_text('{"auth": "secondary"}', encoding="utf-8")
    for action, inputs in [(name, {}) for name in READS] + list(CHANGES):
        answer = env.run(action, inputs, step_up=True)
        assert answer["ok"] is False and answer.get("refused") == "ownership", action
    assert not (
        env.home / ".local" / "share" / "dreamference" / "accounts" / "signing-key.pem"
    ).exists()


def test_the_interval_is_one_to_twenty_four_hours(env):
    for bad in (0, 25, "x", True, None):
        assert env.run("node.sso.recheck.interval", {"hours": bad}, step_up=True)["ok"] is False
    assert env.run("node.sso.recheck.interval", {"hours": 6}, step_up=True)["ok"] is True
    assert env.run("node.sso.recheck.status")["fields"]["hours"] == 6
    assert any(
        "admin-api:root" in line and "oidc-recheck-interval" in line for line in env.audit_lines
    )


def test_off_needs_a_reason_and_on_brings_it_back(env):
    assert env.run("node.sso.recheck.off", {}, step_up=True)["ok"] is False
    assert env.run("node.sso.recheck.off", {"reason": "  "}, step_up=True)["ok"] is False
    assert env.run("node.sso.recheck.off", {"reason": "maintenance"}, step_up=True)["ok"] is True
    assert env.run("node.sso.recheck.status")["fields"]["off"] == "maintenance"
    assert env.run("node.sso.recheck.on", {}, step_up=True)["ok"] is True
    assert not env.run("node.sso.recheck.status")["fields"]["off"]


def test_run_now_names_a_linked_person_or_everyone(env):
    everyone = env.run("node.sso.recheck.now", {}, step_up=True)
    assert everyone["ok"] is True, everyone
    unlinked = env.run("node.sso.recheck.now", {"name": "ana"}, step_up=True)
    assert unlinked["ok"] is False and "no company sign-in link" in unlinked["summary"]
    assert env.run("node.sso.recheck.now", {"name": "nobody"}, step_up=True)["ok"] is False


def test_confirm_and_release_with_nothing_held_end_nobody(env):
    confirmed = env.run("node.sso.recheck.confirm", {}, step_up=True)
    released = env.run("node.sso.recheck.release", {}, step_up=True)
    assert confirmed["ok"] is True and confirmed["fields"]["ended"] == 0
    assert released["ok"] is True and released["fields"]["released"] == 0


def test_the_signing_key_rolls_over_and_never_shows_a_key(env):
    before = env.run("node.signing-key.status")["fields"]
    rotated = env.run("node.signing-key.rotate", {}, step_up=True)
    assert rotated["ok"] is True, rotated
    assert rotated["fields"]["next"]["kid"] != before["current"]["kid"]
    assert "PRIVATE" not in json.dumps(rotated)
    retired = env.run("node.signing-key.rotate-and-retire", {}, step_up=True)
    assert retired["ok"] is True, retired
    assert retired["fields"]["current"]["kid"] != before["current"]["kid"]


def test_the_automatic_interval_is_thirty_to_three_sixty_five_days_or_off_with_a_reason(env):
    for bad in ({"days": "10"}, {"days": "400"}, {"days": "soon"}, {"days": "off"}, {}):
        assert env.run("node.signing-key.auto", bad, step_up=True)["ok"] is False, bad
    assert (
        env.run("node.signing-key.auto", {"days": "90"}, step_up=True)["fields"]["auto_days"] == 90
    )
    off = env.run("node.signing-key.auto", {"days": "OFF", "reason": "test"}, step_up=True)
    assert off["ok"] is True and off["fields"]["auto_days"] is None


def test_the_automatic_interval_is_plain_ascii_digits(env):
    for bad in ("\u00b2", "\u0669\u0660", "9" * 5000, "9_0", "+90", "-90"):
        answer = env.run("node.signing-key.auto", {"days": bad}, step_up=True)
        assert answer["ok"] is False, bad


def test_the_password_policy_report_names_no_password(env):
    report = env.run("node.sso.password-policy")["fields"]
    assert set(report) >= {"active", "empty", "below_policy", "below_policy_admins", "unchecked"}
    assert "strong-admin-pass" not in json.dumps(report)


def locked_for(env, name: str) -> int | None:
    users = env.run("node.user.list", {"sessions": False})["fields"]["users"]
    return next(user["lockedFor"] for user in users if user["username"] == name)


def test_the_listing_reports_the_lock_the_service_set_and_an_unlock_clears_it(env):
    config = ConfigPathResolver.user_path(env.home)
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[accounts]\nshared_throttle = false\n")  # the in-memory limiter's lock
    store = env.open_store()
    unlocks = AccountsUnlocks(store)
    limiter = AccountsLimiter(store.audit, unlocks=unlocks.count, lock_note=unlocks.note_lock)
    assert locked_for(env, "ana") == 0
    for _ in range(ACCOUNT_FAILURES):
        limiter.password_failed(SOURCE, "ana")
    assert locked_for(env, "ana") > 0
    users = env.run("node.user.list", {"sessions": False})["fields"]["users"]
    assert next(user for user in users if user["username"] == "ana")["locked"] is True
    assert env.run("node.user.unlock", {"name": "ana"}, step_up=True)["ok"] is True
    assert locked_for(env, "ana") == 0


@pytest.mark.parametrize("hourly", [False, True], ids=["address", "hourly"])
@pytest.mark.parametrize("enabled", [False, True], ids=["off", "on"])
def test_admin_lists_and_unlocks_the_configured_password_throttle(env, hourly, enabled):
    config = ConfigPathResolver.user_path(env.home)
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(f"[accounts]\nshared_throttle = {str(enabled).lower()}\n")
    store = env.open_store()
    now = time.time()
    with store.db:
        if hourly:
            store.db.executemany(
                "INSERT INTO browser_password_failures VALUES (?, ?)", [("ana", now)] * 51
            )
        else:
            store.db.execute(
                "INSERT INTO browser_password_attempts VALUES (?, ?, ?, ?)",
                ("ana", SOURCE, 0, now + 900),
            )
    assert store.password_sign_in("ana", "member-pass", SOURCE, shared=True)[1] > 0
    users = env.run("node.user.list", {"sessions": False})["fields"]["users"]
    ana = next(user for user in users if user["username"] == "ana")
    assert ana["locked"] is enabled
    assert (ana["lockedFor"] > 0) is enabled
    assert env.run("node.user.unlock", {"name": "ana"}, step_up=True)["ok"] is True
    assert locked_for(env, "ana") == 0
    user, wait = store.password_sign_in("ana", "member-pass", SOURCE, shared=True)
    assert (user is not None and wait == 0) is enabled
    if not enabled:
        assert wait > 0


def test_a_good_password_clears_the_noted_lock(env):
    store = env.open_store()
    unlocks = AccountsUnlocks(store)
    limiter = AccountsLimiter(store.audit, unlocks=unlocks.count, lock_note=unlocks.note_lock)
    for _ in range(ACCOUNT_FAILURES):
        limiter.password_failed(SOURCE, "ana")
    assert unlocks.locked_for("ana") > 0
    limiter.password_succeeded("ana")
    assert unlocks.locked_for("ana") == 0


def lock_rows(env) -> list[str]:
    rows = env.open_store().db.execute("SELECT username_lower FROM lock_notes").fetchall()
    return [row["username_lower"] for row in rows]


def test_a_probe_of_an_unknown_name_writes_no_lock_note(env):
    store = env.open_store()
    unlocks = AccountsUnlocks(store)
    limiter = AccountsLimiter(store.audit, unlocks=unlocks.count, lock_note=unlocks.note_lock)
    for index in range(3):
        for _ in range(ACCOUNT_FAILURES):
            limiter.password_failed(SOURCE, f"nobody-{index}")
    assert lock_rows(env) == []
    for _ in range(ACCOUNT_FAILURES):
        limiter.password_failed(SOURCE, "ana")
    assert lock_rows(env) == ["ana"]


def test_a_service_account_is_never_noted_and_expired_notes_are_pruned(env, monkeypatch):
    store = env.open_store()
    store.create_user("svc-box", "service-secret-" + "x" * 12, service=True)
    unlocks = AccountsUnlocks(store)
    unlocks.note_lock("svc-box", 600)
    assert lock_rows(env) == []
    unlocks.note_lock("ana", 600)
    with store.db:
        store.db.execute("UPDATE lock_notes SET until = 1")
    unlocks.note_lock("root", 600)
    assert lock_rows(env) == ["root"]


def test_a_restart_forgets_the_noted_locks(env, tmp_path):
    from dreamference.accounts.accounts_jwt import AccountsJwt
    from dreamference.accounts.accounts_oauth import AccountsOauth
    from dreamference.accounts.accounts_service import AccountsService

    store = env.open_store()
    AccountsUnlocks(store).note_lock("ana", 600)
    assert lock_rows(env) == ["ana"]
    signer = AccountsJwt(tmp_path / "k.pem", AccountsService.issuer("box"), "node-1", "box")
    AccountsOauth(store, signer)
    assert lock_rows(env) == []
    assert locked_for(env, "ana") == 0


def test_the_listing_gives_the_stable_id_and_whether_a_password_exists(env):
    store = env.open_store()
    with store.db:
        store.db.execute(
            "UPDATE users SET password_hash = ? WHERE username_lower = 'ana'", (NO_PASSWORD_HASH,)
        )
    users = {
        user["username"]: user
        for user in env.run("node.user.list", {"sessions": False})["fields"]["users"]
    }
    row = store.user_by_name("ana")
    assert users["ana"]["hasPassword"] is False
    assert users["ana"]["userId"] == str(row["user_id"]) != "ana"
    assert users["root"]["hasPassword"] is True


@pytest.mark.parametrize("text", ["1_2", "\u0663", "\uff12\uff14"])
def test_the_recheck_interval_is_plain_ascii_digits(text: str) -> None:
    from dreamference.accounts.accounts_enterprise_error import EnterpriseError
    from dreamference.admin.enterprise_recheck import AdminEnterpriseRecheck

    with pytest.raises(EnterpriseError):
        AdminEnterpriseRecheck.whole(text)
    assert AdminEnterpriseRecheck.whole("6") == 6
