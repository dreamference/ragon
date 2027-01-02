"""Focused tests for AdminAccounts: primary gate, actor binding, A32 lifecycle and A53 keys."""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups
from dreamference.accounts.invites import AccountsInvites
from dreamference.accounts.lifecycle import AccountLifecycle
from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.runner import AdminRunner
from dreamference.node.cluster_door_setup import ClusterDoorSetup
from dreamference.node.group_endpoint.routing_log import FILE_NAME, RUNTIME_DIR, RoutingLog
from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL


class PrimaryAccountsEnv:
    """Isolated primary accounts fixture for AdminRunner dispatch."""

    def __init__(self, home: Path) -> None:
        """Creates an initialized primary ``accounts.db`` with an ``admin`` account."""
        self.home = home
        self.audit_lines: list[str] = []
        self.store_path = home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
        store = AccountsStore(self.store_path, audit_sink=self.audit_lines.append)
        try:
            root = store.create_user("root", "strong-admin-pass")
            ana = store.create_user("ana", "member-pass")
            self.admin = {"id": root["user_id"], "username": "root"}
            self.ana_id = str(ana["user_id"])
        finally:
            store.db.close()

    def open_store(self) -> AccountsStore:
        """Opens the fixture's primary ``accounts.db``."""
        return AccountsStore(self.store_path, audit_sink=self.audit_lines.append)

    def run(
        self,
        action: str,
        inputs: dict[str, Any] | None = None,
        *,
        step_up: bool = False,
        actor: dict[str, str] | None = None,
    ) -> dict[str, Any]:
        """Runs ``action`` through ``AdminRunner.run`` as the authenticated admin."""
        request: dict[str, Any] = {
            "action": action,
            "inputs": inputs or {},
            "admin": self.admin if actor is None else actor,
        }
        if step_up:
            request["stepUp"] = True
        return AdminRunner.run(request, platform="linux", airgapped=False)


@pytest.fixture
def primary_env(monkeypatch: pytest.MonkeyPatch) -> PrimaryAccountsEnv:
    """Builds a primary accounts store in pytest's isolated ``HOME``."""
    return PrimaryAccountsEnv(Path.home())


def test_accounts_fail_closed_without_existing_primary_store() -> None:
    """Missing store or secondary advertisement refuses without creating ``accounts.db``."""
    store_path = Path.home() / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
    assert not store_path.exists()
    out = AdminRunner.run(
        {
            "action": "node.user.list",
            "inputs": {"sessions": True},
            "admin": {"id": "0" * 32, "username": "root"},
        },
        platform="linux",
        airgapped=False,
    )
    assert out["ok"] is False
    assert out["refused"] == "ownership"
    assert not store_path.exists()


def test_secondary_and_actor_checks_fail_closed(primary_env: PrimaryAccountsEnv) -> None:
    """Secondary role, unreadable role config, non-admin and mismatched actor fail closed."""
    store = primary_env.open_store()
    try:
        ana = store.user_by_name("ana")
        svc = store.ensure_service_account("node-2")
    finally:
        store.db.close()

    for bad_actor in (
        {"id": "owner", "username": "owner"},
        {"id": ana["user_id"], "username": "ana"},
        {"id": svc["user_id"], "username": svc["username"]},
        {"id": primary_env.admin["id"], "username": "spoofed"},
    ):
        out = primary_env.run("node.user.list", {"sessions": False}, actor=bad_actor)
        assert out["ok"] is False and out["refused"] == "ownership"

    adv = primary_env.home / ".config" / "dreamference" / "node-advertise.json"
    adv.parent.mkdir(parents=True, exist_ok=True)
    for payload in (
        '{"primary": "11111111-1111-4111-8111-111111111111", "auth": "secondary"}',
        '{"auth": "secondary"}',
        "{corrupt-json",
    ):
        adv.write_text(payload, encoding="utf-8")
        out = primary_env.run("node.user.list", {"sessions": False})
        assert out["ok"] is False and out["refused"] == "ownership"
    adv.write_text('{"auth": "primary"}', encoding="utf-8")
    assert primary_env.run("node.user.list", {"sessions": False})["ok"] is True


def test_danger_actions_require_step_up_and_non_empty_admin_password(
    primary_env: PrimaryAccountsEnv,
) -> None:
    """Danger actions refuse missing step-up and empty-password admins."""
    denied = primary_env.run("node.user.invite", {"role": "admin", "expires": "1d"}, step_up=False)
    assert denied["ok"] is False and denied["refused"] == "step_up"
    allowed_user = primary_env.run(
        "node.user.invite", {"role": "user", "expires": "1d"}, step_up=False
    )
    assert allowed_user["ok"] is True and "link" in allowed_user["once"]

    store = primary_env.open_store()
    try:
        # An admin left with no password by an older node: the store no longer creates one.
        empty_admin = store.create_user("nopass", "a-long-test-pass-1")
        store.set_role("nopass", "admin")
        store.db.execute(
            "UPDATE people SET password_hash = ? WHERE username_lower = 'nopass'",
            (store._hasher.hash(""),),
        )
        store.db.commit()
    finally:
        store.db.close()
    empty_out = primary_env.run(
        "node.user.invite",
        {"role": "admin", "expires": "1d"},
        step_up=True,
        actor={"id": empty_admin["user_id"], "username": "nopass"},
    )
    assert empty_out["ok"] is False and empty_out["refused"] == "step_up"


def test_regular_key_inventory_and_exact_stop_minimize_all_outputs(
    primary_env: PrimaryAccountsEnv,
) -> None:
    """A53 regular keys bind exact account+key_ref, preserve imported IDs and exclude secrets."""
    imported_id = "0123456789ab4def8123456789abcdef"
    imported_secret = "sk-ragon-" + ("a" * 43)
    store = primary_env.open_store()
    try:
        ana_key = store.mint_key("ana", "shared")
        root_key = store.mint_key("root", "shared")
        store.verify_key(ana_key)
        token = store.issue_refresh_token("root", "ragon-web", "workstation")
        sid = store.sessions(primary_env.admin["id"])[0]["id"]
        scoped_key = store.mint_admin_key(primary_env.admin["id"], sid, "ops", 3600)
        entry = {
            "user_id": imported_id,
            "username": "imported",
            "password_hash": "",
            "role": "user",
            "service": False,
            "must_change": False,
            "created": 1.0,
            "keys": [
                {
                    "key_hash": hashlib.sha256(imported_secret.encode()).hexdigest(),
                    "key_name": f"label-{imported_secret}",
                    "created": 2.0,
                }
            ],
        }
        assert store.import_json(json.dumps({"version": 1, "users": [entry]})) == 1
        code = AccountsBindings(store).create_code(primary_env.ana_id, "signal")["code"]
        binding = AccountsBindings(store).redeem(code, "signal", "+15550001111")
    finally:
        store.db.close()

    listed = primary_env.run("node.user.list", {"sessions": True})
    assert listed["ok"] is True
    serialized = json.dumps(listed)
    for forbidden in (
        ana_key,
        root_key,
        scoped_key,
        imported_secret,
        token,
        binding["key"],
        "+15550001111",
        hashlib.sha256(ana_key.encode()).hexdigest(),
        hashlib.sha256(imported_secret.encode()).hexdigest(),
    ):
        assert forbidden not in serialized

    keys = listed["fields"]["keys"]
    ana_entry = next(
        item for item in keys if item["username"] == "ana" and item["name"] == "shared"
    )
    imp_entry = next(item for item in keys if item["username"] == "imported")
    assert imp_entry["name"] == "label-[redacted]"
    assert ana_entry["lastUse"] is not None

    # Cross-account selector mismatch and raw key values fail closed without revoking anything.
    mismatch = primary_env.run("node.user.stop", {"name": "root", "key": ana_entry["selector"]})
    assert mismatch["ok"] is False
    raw_attempt = AdminAccounts(primary_env.home).dispatch(
        "node.user.stop", {"name": "ana", "key": ana_key}
    )
    assert raw_attempt["ok"] is False and ana_key not in json.dumps(raw_attempt)

    # Exact stop revokes imported account's key, leaves root's shared key intact, and minimizes reply.
    stopped = primary_env.run("node.user.stop", {"name": "imported", "key": imp_entry["selector"]})
    assert stopped["ok"] is True
    assert stopped["fields"] == {"name": "label-[redacted]", "last_use": None}
    assert imp_entry["selector"] not in json.dumps(stopped)

    store = primary_env.open_store()
    try:
        assert store.verify_key(imported_secret) is None
        assert store.verify_key(root_key) is not None
        assert store.verify_key(ana_key) is not None
        assert AccountLifecycle(store).notices(imported_id) == [
            "An admin revoked the key label-[redacted]."
        ]
    finally:
        store.db.close()


def test_unrepresentable_legacy_key_marks_key_inventory_unavailable(
    primary_env: PrimaryAccountsEnv,
) -> None:
    """Legacy non-hex account ID with a live key marks ``keysUnavailable`` without hiding users."""
    store = primary_env.open_store()
    try:
        entry = {
            "user_id": "legacy-user-id",
            "username": "legacy",
            "password_hash": "",
            "role": "user",
            "service": False,
            "must_change": False,
            "created": 1.0,
            "keys": [
                {
                    "key_hash": hashlib.sha256(b"legacy-secret").hexdigest(),
                    "key_name": "old",
                    "created": 1.0,
                }
            ],
        }
        store.import_json(json.dumps({"version": 1, "users": [entry]}))
    finally:
        store.db.close()

    listed = primary_env.run("node.user.list", {"sessions": False})
    assert listed["ok"] is True
    assert listed["fields"]["keys"] is None
    assert listed["fields"]["keysUnavailable"] is True
    assert "node.user.keys" not in AdminAccounts(primary_env.home).lists()


@pytest.mark.parametrize("damage", ["{", "[" * 10_000 + "]" * 10_000], ids=["syntax", "nesting"])
def test_damaged_groups_hide_only_the_group_picker(
    primary_env: PrimaryAccountsEnv, damage: str
) -> None:
    """Independent account picks and device stop still work with damaged groups."""
    store = primary_env.open_store()
    try:
        store.issue_refresh_token("ana", "ragon-web", "laptop")
    finally:
        store.db.close()
    assert primary_env.run("node.group.set", {"group": "research", "members": ["ana"]})["ok"]

    accounts = AdminAccounts(primary_env.home)
    actor = AdminRunner._admin.set(primary_env.admin)
    try:
        expected = accounts.lists()
        assert expected.pop("node.group.list") == ["research"]
        accounts.groups_path.write_text(damage, encoding="utf-8")
        assert accounts.lists() == expected
    finally:
        AdminRunner._admin.reset(actor)

    stopped = primary_env.run("node.user.stop", {"name": "ana", "device": "laptop"})
    assert stopped["ok"] is True


def _account_rows(env: PrimaryAccountsEnv) -> list[str]:
    """What is left of ana: the account row (active or removed) and the kept record."""
    store = env.open_store()
    try:
        users = store.db.execute("SELECT removed FROM users WHERE username_lower = 'ana'")
        rows = ["active" if row[0] is None else "removed" for row in users]
        kept = store.db.execute(
            "SELECT 1 FROM lifecycle_removed WHERE user_id = ?", (env.ana_id,)
        ).fetchall()
    finally:
        store.db.close()
    return rows + ["kept"] * len(kept)


@pytest.mark.parametrize("damage", ["{", "[" * 10_000 + "]" * 10_000], ids=["syntax", "nesting"])
def test_remove_needs_no_groups_file_and_purge_waits_for_its_repair(
    primary_env: PrimaryAccountsEnv, damage: str
) -> None:
    """A removal changes accounts only; an erasure is finished when the file is cleared too."""
    assert primary_env.run("node.group.set", {"group": "research", "members": ["ana"]})["ok"]
    groups = AdminAccounts(primary_env.home).groups_path
    good = groups.read_bytes()
    groups.write_text(damage, encoding="utf-8")

    answer = primary_env.run("node.user.remove", {"name": "ana"}, step_up=True)
    assert answer["ok"] is True, answer
    assert "groups" not in answer["summary"]

    answer = primary_env.run("node.user.purge", {"name": "ana"}, step_up=True)
    assert answer["ok"] is False
    assert str(groups) in answer["summary"] and "damaged" in answer["summary"]
    # The damaged file is left for the admin; nothing is guessed from it.
    assert groups.read_text(encoding="utf-8") == damage
    assert _account_rows(primary_env) == ["removed", "kept"]
    store = primary_env.open_store()
    try:
        (entry,) = AdminAccounts(primary_env.home)._read_removed(store.db)
        assert str(groups) in entry["erasurePending"]
        groups.write_bytes(good)
        assert AccountLifecycle(store).sweep() == ["ana"]
    finally:
        store.db.close()
    assert _account_rows(primary_env) == []
    assert primary_env.ana_id not in groups.read_text(encoding="utf-8")


def test_invites_reset_groups_limits_stop_and_lifecycle(
    primary_env: PrimaryAccountsEnv, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Covers A32 invite, reset, groups, limits, device stop, delete, restore and purge."""
    # Group creation and user limits.
    grp = primary_env.run(
        "node.group.set",
        {"group": "research", "members": ["ana"], "sessions": 4, "tokensPerDay": 50000},
    )
    assert grp["ok"] is True
    lim = primary_env.run("node.user.limits", {"name": "ana", "sessions": 2})
    assert lim["ok"] is True
    assert lim["fields"]["effective"] == {"sessions": 2, "tokensPerDay": 50000}

    # Invite issue + once minimization + revoke.
    inv = primary_env.run(
        "node.user.invite", {"role": "admin", "expires": "7d", "group": "research"}, step_up=True
    )
    assert inv["ok"] is True
    assert set(inv["once"]) == {"link", "code"}
    assert inv["once"]["link"] not in json.dumps(inv["fields"])
    assert inv["once"]["code"] not in json.dumps(inv["fields"])
    invite_id = inv["fields"]["inviteId"]
    assert primary_env.run("node.user.invite-revoke", {"invite": invite_id})["ok"] is True

    # Hand-over reset while unbound; then bound-chat reset never returns a link.
    hand = primary_env.run("node.user.reset", {"name": "ana", "handOver": True}, step_up=True)
    assert hand["ok"] is True
    assert "Give this link to ana only; using it yourself is recorded." in hand["summary"]
    assert hand["once"]["link"].startswith("/invite#token=")

    delivered: list[tuple[str, str, str]] = []
    monkeypatch.setattr(
        AdminAccounts,
        "CHAT_SENDER",
        lambda kind, ident, text: delivered.append((kind, ident, text)),
    )
    store = primary_env.open_store()
    try:
        code = AccountsBindings(store).create_code(primary_env.ana_id, "telegram")["code"]
        bound = AccountsBindings(store).redeem(code, "telegram", "tg-chat-99")
        store.issue_refresh_token("ana", "ragon-web", "laptop")
    finally:
        store.db.close()

    refused_hand = primary_env.run(
        "node.user.reset", {"name": "ana", "handOver": True}, step_up=True
    )
    assert refused_hand["ok"] is False and refused_hand["once"] == {}

    sent = primary_env.run("node.user.reset", {"name": "ana", "channel": bound["id"]}, step_up=True)
    assert sent["ok"] is True and sent["once"] == {}
    assert "/invite#token=" not in json.dumps(sent)
    assert len(delivered) == 1 and delivered[0][0] == "telegram"

    # Device stop leaves notice.
    store = primary_env.open_store()
    try:
        store.issue_refresh_token("ana", "ragon-web", "laptop")
    finally:
        store.db.close()
    dev_stop = primary_env.run("node.user.stop", {"name": "ana", "device": "laptop"})
    assert dev_stop["ok"] is True

    # Remove -> Restore -> Remove -> Purge with step-up.
    rem = primary_env.run("node.user.remove", {"name": "ana"}, step_up=True)
    assert rem["ok"] is True and "keptUntil" in rem["fields"]
    res = primary_env.run("node.user.restore", {"name": "ana"})
    assert res["ok"] is True
    assert primary_env.run("node.user.remove", {"name": "ana"}, step_up=True)["ok"] is True
    assert primary_env.run("node.user.purge", {"name": "ana"}, step_up=False)["ok"] is False
    purged = primary_env.run("node.user.purge", {"name": "ana"}, step_up=True)
    assert purged["ok"] is True


def test_an_invited_person_is_in_the_invites_group_in_admin(
    primary_env: PrimaryAccountsEnv,
) -> None:
    """Tracker #3828: Admin lists the new account in the group that the invite names."""
    group = {"group": "research", "members": ["ana"]}
    assert primary_env.run("node.group.set", group)["ok"] is True
    invite = {"role": "user", "expires": "1d", "group": "research"}
    made = primary_env.run("node.user.invite", invite)
    assert made["ok"] is True, made
    store = primary_env.open_store()
    try:
        AccountsInvites(store).redeem(made["once"]["code"], "bea", "chosen-by-bea")
    finally:
        store.db.close()
    people = primary_env.run("node.user.list", {"sessions": False})["fields"]["users"]
    assert {person["username"]: person["group"] for person in people}["bea"] == "research"


def test_usage_period_returns_only_primary_counts(
    primary_env: PrimaryAccountsEnv, monkeypatch: pytest.MonkeyPatch
) -> None:
    from datetime import UTC, datetime

    now = datetime(2026, 5, 31, 23, 59, tzinfo=UTC)
    day = now.date().isoformat()
    store = primary_env.open_store()
    try:
        with monkeypatch.context() as clock:
            clock.setattr("dreamference.accounts.accounts_store.time.gmtime", now.utctimetuple)
            store.record_usage(primary_env.admin["username"], "web", 12, 3)
    finally:
        store.db.close()
    answer = primary_env.run("node.user.usage", {"from": day, "to": day, "by": "day"})
    assert answer["ok"]
    assert answer["fields"]["rows"] == [
        {"key": day, "devices": 0, "sessions": 0, "tokens": 15, "keys": 0}
    ]


def test_usage_period_returns_per_account_totals(primary_env: PrimaryAccountsEnv) -> None:
    """The Admin usage action totals both accounts within the inclusive period."""
    admin_id = primary_env.admin["id"]
    member_id = primary_env.ana_id
    store = primary_env.open_store()
    try:
        member = store.user_by_id(member_id)
        assert member is not None
        store.db.executemany(
            "INSERT INTO usage (day, user_id, client_kind, requests, input_tokens, output_tokens)"
            " VALUES (?, ?, ?, 1, ?, ?)",
            [
                ("2026-12-14", admin_id, "web", 100, 50),
                ("2026-12-15", admin_id, "web", 11, 7),
                ("2026-12-15", admin_id, "cli", 3, 2),
                ("2026-12-16", admin_id, "web", 13, 5),
                ("2026-12-15", member_id, "web", 23, 3),
                ("2026-12-16", member_id, "cli", 31, 11),
                ("2026-12-17", member_id, "web", 200, 70),
            ],
        )
        store.db.commit()
    finally:
        store.db.close()

    answer = primary_env.run(
        "node.user.usage", {"from": "2026-12-15", "to": "2026-12-16", "by": "user"}
    )

    assert answer["ok"] is True
    assert answer["fields"]["rows"] == [
        {"key": member["username"], "devices": 0, "sessions": 0, "tokens": 68, "keys": 0},
        {
            "key": primary_env.admin["username"],
            "devices": 0,
            "sessions": 0,
            "tokens": 41,
            "keys": 0,
        },
    ]


def test_a_new_key_names_the_address_other_tools_use(
    primary_env: PrimaryAccountsEnv, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The page's answer to a new key says where the key works (FRONTDOOR R15)."""
    monkeypatch.setattr(
        ClusterDoorSetup, "client_address", classmethod(lambda _cls: ("https://lab.local", None))
    )
    store = primary_env.open_store()
    try:
        store.create_user("ann", "ann-old-password")
    finally:
        store.db.close()
    made = primary_env.run("node.user.key", {"name": "ann", "keyName": "ci"}, step_up=True)
    assert made["ok"] is True, made
    assert "https://lab.local/v1" in made["summary"]
    assert made["once"]["key"] not in made["summary"]
    # The name is not confirmed as this machine's: whoever went there could send another the key.
    lost = (None, "lab.local is not on the network (the door is starting)")
    monkeypatch.setattr(ClusterDoorSetup, "client_address", classmethod(lambda _cls: lost))
    made = primary_env.run("node.user.key", {"name": "ann", "keyName": "two"}, step_up=True)
    assert made["ok"] is True and "/v1" not in made["summary"], made
    assert lost[1] in made["summary"]


def test_usage_says_so_when_the_routing_log_cannot_be_read(
    primary_env: PrimaryAccountsEnv,
) -> None:
    """A log that is there and does not read is an error, never a report without its tokens."""
    log = primary_env.home / GATE_DIR_REL / RUNTIME_DIR / FILE_NAME
    log.mkdir(parents=True)
    try:
        period = {"from": "2026-12-15", "to": "2026-12-16", "by": "user"}
        answer = primary_env.run("node.user.usage", period)
    finally:
        log.rmdir()
    assert answer["ok"] is False and "routing log" in answer["summary"]


def test_usage_names_the_time_from_which_a_rotated_log_counts(
    primary_env: PrimaryAccountsEnv,
) -> None:
    """The log was rotated twice inside the day: the total is partial, and the answer says so."""
    state = primary_env.home / GATE_DIR_REL
    folder = state / RUNTIME_DIR
    folder.mkdir(parents=True)

    def period(first: str) -> dict[str, Any]:
        inputs = {"from": first, "to": "2026-12-16", "by": "user"}
        answer = primary_env.run("node.user.usage", inputs)
        assert json.loads(answer["summary"]) == answer["fields"]
        return answer["fields"]

    log = RoutingLog(state, limit=400)
    try:
        for hour in range(8, 16):
            row = {"time": f"2026-12-15T{hour:02}:00:00Z", "user": primary_env.ana_id}
            log._append(json.dumps({**row, "tokens_in": 3, "tokens_out": 1}).encode() + b"\n")
            if hour == 8:
                assert "since" not in period("2026-12-15"), "nothing was dropped yet"
        kept = [line for name in sorted(folder.iterdir()) for line in name.read_text().splitlines()]
        assert len(kept) < 8, "the first lines are gone"
        partial, later = period("2026-12-15"), period("2026-12-16")
    finally:
        for each in folder.iterdir():
            each.unlink()
        folder.rmdir()
    assert partial["rows"][0]["tokens"] == 4 * len(kept)
    assert partial["since"] == f"2026-12-15T{16 - len(kept):02}:00:00Z"
    assert "since" not in later, "the log still has all of that period"


def test_step_up_purge_erases_rows_and_owned_phone_files(primary_env) -> None:
    uid = primary_env.ana_id
    home = primary_env.store_path.parent.parent / "users" / uid
    (home / "web").mkdir(parents=True)
    (home / "web/served-account.json").write_text(json.dumps({"user_id": uid}))
    (home / "ask").mkdir()
    voice = home / "ask/voice"
    voice.write_bytes(b"fixture")
    assert primary_env.run("node.user.remove", {"name": "ana"}, step_up=True)["ok"]
    assert voice.exists()
    answer = primary_env.run("node.user.purge", {"name": "ana"}, step_up=True)
    assert answer["ok"], answer
    assert not voice.exists()
    store = primary_env.open_store()
    try:
        for table in ("users", "lifecycle_removed"):
            assert not store.db.execute(
                f"SELECT 1 FROM {table} WHERE user_id = ?", (uid,)
            ).fetchone()
    finally:
        store.db.close()


def test_admin_can_see_pending_private_home_and_retry_instructions(primary_env) -> None:
    uid = primary_env.ana_id
    home = primary_env.store_path.parent.parent / "users" / uid
    (home / "web").mkdir(parents=True)
    (home / "web/served-account.json").write_text(json.dumps({"user_id": "different"}))
    assert primary_env.run("node.user.remove", {"name": "ana"}, step_up=True)["ok"]
    purge = primary_env.run("node.user.purge", {"name": "ana"}, step_up=True)
    assert not purge["ok"] and "pending" in purge["summary"]
    answer = primary_env.run("node.user.list", {"sessions": False})
    [entry] = answer["fields"]["removed"]
    assert entry["name"] == "ana" and uid in entry["erasurePending"]
    assert "root" in entry["erasurePending"] and "retry" in entry["erasurePending"]
    assert entry["erasurePending"] in answer["summary"]


def test_group_session_limit_edit_preserves_members_and_daily_limit(primary_env) -> None:
    groups = AccountsGroups(primary_env.store_path.parent / GROUPS_FILE)
    made = {"group": "research", "members": ["ana"], "tokensPerDay": 50000}
    assert primary_env.run("node.group.set", made)["ok"]
    assert primary_env.run("node.group.set", {"group": "research", "sessions": 4})["ok"]
    assert groups.list_groups()["research"] == {
        "members": [primary_env.ana_id],
        "sessions": 4,
        "tokensPerDay": 50000,
    }


def test_group_edit_clears_only_the_fields_sent_empty(primary_env) -> None:
    made = {"group": "research", "members": ["ana"], "sessions": 4, "tokensPerDay": 50000}
    assert primary_env.run("node.group.set", made)["ok"]
    for sent, saved in (
        ({"tokensPerDay": None}, {"members": ["ana"], "sessions": 4, "tokensPerDay": None}),
        ({"members": []}, {"members": [], "sessions": 4, "tokensPerDay": None}),
        ({"members": ["ana"]}, {"members": ["ana"], "sessions": 4, "tokensPerDay": None}),
        ({"sessions": None}, {"members": ["ana"], "sessions": None, "tokensPerDay": None}),
    ):
        answer = primary_env.run("node.group.set", {"group": "research", **sent})
        assert answer["ok"], answer
        assert answer["fields"] == {"group": "research", **saved}
        listed = primary_env.run("node.group.list")["fields"]["groups"]
        ids = [primary_env.ana_id] if saved["members"] else []
        assert listed == [{"name": "research", **saved, "memberIds": ids, "removedMembers": 0}]


def test_group_membership_edit_refuses_a_stale_snapshot(primary_env) -> None:
    group = {"group": "research"}
    assert primary_env.run("node.group.set", {**group, "members": ["ana"]})["ok"]
    undo = {**group, "members": [], "expectedMembers": '["ana"]', "sessions": 3}
    assert primary_env.run("node.group.set", {**group, "members": ["ana", "root"]})["ok"]

    refused = primary_env.run("node.group.set", undo)
    assert refused["ok"] is False
    assert refused["summary"] == "Group membership changed. Reload and try again."
    listed = primary_env.run("node.group.list")["fields"]["groups"]
    assert listed == [
        {
            "name": "research",
            "members": ["ana", "root"],
            "memberIds": [primary_env.ana_id, primary_env.admin["id"]],
            "removedMembers": 0,
            "sessions": None,
            "tokensPerDay": None,
        }
    ]

    assert primary_env.run(
        "node.group.set", {**undo, "members": ["root"], "expectedMembers": '["ana","root"]'}
    )["ok"]
    assert primary_env.run("node.group.list")["fields"]["groups"][0]["members"] == ["root"]


def test_user_session_limit_edit_keeps_the_daily_limit(primary_env) -> None:
    assert primary_env.run("node.user.limits", {"name": "ana", "tokensPerDay": 50000})["ok"]
    answer = primary_env.run("node.user.limits", {"name": "ana", "sessions": 4})
    assert answer["ok"], answer
    saved = {"sessions": 4, "tokensPerDay": 50000}
    assert answer["fields"]["new"] == saved
    groups = AccountsGroups(primary_env.store_path.parent / GROUPS_FILE)
    assert groups.effective_limits(primary_env.ana_id) == saved


def test_user_limit_edit_clears_only_the_limit_sent_as_null(primary_env) -> None:
    made = {"name": "ana", "sessions": 4, "tokensPerDay": 50000}
    first = primary_env.run("node.user.limits", made)
    assert first["ok"]
    # Leaving a limit out keeps it, so the way back is to clear both.
    assert "To undo, clear both limits" in first["summary"]
    for sent, saved in (
        ({"tokensPerDay": None}, {"sessions": 4, "tokensPerDay": None}),
        ({"sessions": None}, {"sessions": None, "tokensPerDay": None}),
    ):
        answer = primary_env.run("node.user.limits", {"name": "ana", **sent})
        assert answer["ok"], answer
        assert answer["fields"]["new"] == saved


def test_the_pickers_account_ids_decide_over_a_name_that_went_to_someone_else(primary_env) -> None:
    """The page sends the IDs it showed: an edit of an account that is gone is refused."""
    first = primary_env.ana_id
    assert primary_env.run("node.user.remove", {"name": "ana"}, step_up=True)["ok"]
    store = primary_env.open_store()
    try:
        second = store.create_user("ana", "another-person")["user_id"]
    finally:
        store.db.close()
    for action, inputs in (
        ("node.user.limits", {"name": "ana", "userId": first, "sessions": 3}),
        ("node.group.set", {"group": "research", "members": ["ana"], "memberIds": [first]}),
        ("node.group.set", {"group": "research", "memberIds": [first]}),
    ):
        answer = primary_env.run(action, inputs)
        assert answer["ok"] is False
        assert "not the one you chose" in answer["summary"]
    assert not AdminAccounts(primary_env.home).groups_path.exists()
    for action, inputs in (
        ("node.user.limits", {"name": "ana", "userId": second, "sessions": 3}),
        ("node.group.set", {"group": "research", "memberIds": [second]}),
    ):
        assert primary_env.run(action, inputs)["ok"]
    (group,) = primary_env.run("node.group.list")["fields"]["groups"]
    assert (group["members"], group["memberIds"]) == (["ana"], [second])


def test_an_admin_gives_or_drops_what_an_old_groups_file_held(primary_env) -> None:
    """Nobody has it by itself; the list shows it, and the admin decides for a picked account."""
    limits = {"sessions": 3, "tokensPerDay": None}
    document = {
        "version": 1,
        "fleet": {"sessions": None, "tokensPerDay": None},
        "groups": {"research": {**limits, "members": ["ana", "gone"]}},
        "users": {"ana": {"sessions": 2, "tokensPerDay": 70}},
    }
    groups = AdminAccounts(primary_env.home).groups_path
    groups.write_text(json.dumps(document), encoding="utf-8")

    listed = primary_env.run("node.group.list")
    assert listed["fields"]["setAside"] == [
        {
            "name": "ana",
            "userId": primary_env.ana_id,
            "group": "research",
            "sessions": 2,
            "tokensPerDay": 70,
        },
        {
            "name": "gone",
            "userId": None,
            "group": "research",
            "sessions": None,
            "tokensPerDay": None,
        },
    ]
    assert "ana: group research, 2 sessions at once, 70 tokens per day" in listed["summary"]
    inputs = {"name": "ana", "userId": primary_env.ana_id}
    given = primary_env.run("node.user.limits", {**inputs, "setAside": "give"})
    assert given["ok"], given
    assert given["fields"]["effective"] == {"sessions": 2, "tokensPerDay": 70}
    listed = primary_env.run("node.group.list")["fields"]
    assert listed["groups"][0]["members"] == ["ana"]
    assert [entry["name"] for entry in listed["setAside"]] == ["gone"]
    again = primary_env.run("node.user.limits", {**inputs, "setAside": "give"})
    assert again["ok"] is False and "set aside under the name ana" in again["summary"]
