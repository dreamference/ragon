"""T31: delete user, 30-day keep, restore, export link only to the person, purge, stop (A13)."""

import hashlib
import json
import threading
from collections.abc import Callable
from contextlib import closing
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts import lifecycle
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_parallel_server import AccountsParallelServer
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.lifecycle import EXPORT_PATH, KEEP_SECONDS, AccountLifecycle

DAY = 24 * 3600


class Fixture:
    def __init__(self, tmp_path: Path) -> None:
        self.now = 1_000_000.0
        self.lines: list[str] = []
        self.sent: list[tuple[str, str, str]] = []
        self.wiped: list[str] = []
        self.store = AccountsStore(tmp_path / "a.db", "node", self.lines.append)
        self.store.create_user("root", "rootpw")
        self.store.create_user("ana", "anapw")
        self.store.mint_key("ana", "laptop")
        self.token = self.store.issue_refresh_token("ana", "ragon", "ana-laptop")
        self.store.db.execute("INSERT INTO bindings VALUES ('telegram', '42', ?, 1.0)", (self.uid,))
        self.store.db.commit()
        self.life = AccountLifecycle(
            self.store,
            send=lambda kind, who, text: self.sent.append((kind, who, text)),
            export=lambda uid, name: b"export of " + name.encode(),
            wipe=lambda uid, name: self.wiped.append(name),
            clock=lambda: self.now,
        )

    @property
    def uid(self) -> str:
        return self.store.db.execute("SELECT user_id FROM users WHERE username='ana'").fetchone()[0]


@pytest.fixture
def fx(tmp_path: Path) -> Fixture:
    return Fixture(tmp_path)


def test_remove_disables_and_revokes_at_once(fx: Fixture) -> None:
    out = fx.life.remove("ana", "root")
    assert out["keptUntil"] == fx.now + KEEP_SECONDS
    assert fx.store.verify_password("ana", "anapw") is None
    assert not fx.store.refresh_token_valid(fx.token)
    assert fx.store.keys(fx.uid) == [] and fx.store.sessions(fx.uid) == []
    assert any("event=delete" in line and "client=admin:root" in line for line in fx.lines)


def test_remove_refuses_self_service_and_last_admin(fx: Fixture) -> None:
    with pytest.raises(AccountsError):
        fx.life.remove("root", "root")
    fx.store.ensure_service_account("n1")
    with pytest.raises(AccountsError):
        fx.life.remove(fx.store.service_name("n1"), "root")
    with pytest.raises(AccountsError):
        fx.life.remove("root", "ana")


def test_restore_inside_the_keep_brings_bindings_not_keys(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.now += 29 * DAY
    assert [row["name"] for row in fx.life.removed()] == ["ana"]
    fx.life.restore("ana", "root")
    assert fx.store.verify_password("ana", "anapw") is not None
    assert fx.store.db.execute("SELECT COUNT(*) FROM bindings").fetchone()[0] == 1
    assert fx.store.keys(fx.uid) == []
    assert fx.life.removed() == []


def test_restore_refuses_a_taken_name(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.store.create_user("ana", "other")
    with pytest.raises(AccountsError):
        fx.life.restore("ana", "root")


def test_after_30_days_the_data_is_gone(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.now += 30 * DAY
    with pytest.raises(AccountsError):
        fx.life.restore("ana", "root")
    assert fx.wiped == ["ana"]
    assert fx.store.db.execute("SELECT COUNT(*) FROM users WHERE username='ana'").fetchone()[0] == 0


def test_sweep_erases_only_the_expired(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.now += 10 * DAY
    assert fx.life.sweep() == []
    fx.now += 21 * DAY
    assert fx.life.sweep() == ["ana"]


def test_slow_erasure_allows_an_unrelated_account_write(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.now += KEEP_SECONDS

    with closing(AccountsStore(fx.store.path, "node", fx.lines.append).db) as connection:
        connection.execute("PRAGMA busy_timeout = 1000")

        def wipe(user_id: str, username: str) -> None:
            # Write through a second connection before the managed-home wipe returns.
            assert user_id == fx.uid
            with connection:
                connection.execute("UPDATE people SET must_change = 1 WHERE username = 'root'")
            fx.wiped.append(username)

        fx.life.wipe = wipe
        assert fx.life.sweep() == ["ana"]

    assert fx.wiped == ["ana"]
    assert fx.store.db.execute("SELECT must_change FROM users WHERE username = 'root'").fetchone()[
        0
    ]


def test_an_account_cannot_be_restored_while_its_files_are_wiped(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.now += KEEP_SECONDS

    refused: list[str] = []
    active = threading.Lock()
    found = threading.Event()

    def wipe(user_id: str, username: str) -> None:
        # Two wipers in one directory trip over each other's deletions.
        if not active.acquire(blocking=False):
            raise FileNotFoundError("another wiper removed the entry")
        try:
            kept = connection.execute(
                "SELECT 1 FROM lifecycle_removed WHERE user_id = ?", (user_id,)
            )
            assert kept.fetchone(), "the rows stay until the files are gone"
            # Another process finds the same expired account: it waits, and never restores it.
            thread.start()
            assert found.wait(10)
            thread.join(0.5)
            assert thread.is_alive(), refused
            fx.wiped.append(username)
        finally:
            active.release()

    def restore() -> None:
        other = AccountsStore(fx.store.path, "node", fx.lines.append)

        def clock() -> float:
            found.set()
            return fx.now

        second = AccountLifecycle(other, wipe=wipe, clock=clock)
        try:
            second.restore("ana", "root")
        except AccountsError as error:
            refused.append(str(error))
        finally:
            other.db.close()

    thread = threading.Thread(target=restore, daemon=True)
    with closing(AccountsStore(fx.store.path, "node", fx.lines.append).db) as connection:
        fx.life.wipe = wipe
        assert fx.life.sweep() == ["ana"]
    thread.join(10)

    assert not thread.is_alive()
    assert len(refused) == 1 and "is over" in refused[0] and "pending" not in refused[0], refused
    assert not any("FileNotFoundError" in line for line in fx.lines), fx.lines
    assert fx.wiped == ["ana"]
    assert not list(fx.store.path.parent.glob(".erase-*"))
    assert not fx.store.db.execute("SELECT 1 FROM users WHERE username = 'ana'").fetchone()
    assert fx.life.removed() == []


def test_a_failed_wipe_keeps_the_expired_account_for_the_next_sweep(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.now += KEEP_SECONDS

    def refuse(user_id: str, username: str) -> None:
        raise PermissionError("the home cannot be entered")

    wipe, fx.life.wipe = fx.life.wipe, refuse
    assert fx.life.sweep() == []
    assert fx.store.db.execute("SELECT 1 FROM lifecycle_removed").fetchone()
    with pytest.raises(AccountsError, match="erasure is pending"):
        fx.life.restore("ana", "root")
    fx.life.wipe = wipe
    assert fx.life.sweep() == ["ana"]


def test_erasure_notices_come_from_the_text_catalog(
    fx: Fixture, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(lifecycle, "TEXT", {key: key for key in lifecycle.TEXT})
    messages = [
        fx.life.remove("ana", "root")["message"],
        AccountLifecycle.pending_message(fx.uid),
        fx.life.purge("ana", "root", "rootpw")["message"],
    ]
    for message in messages:
        assert all(word.startswith("lifecycle.") for word in message.split()), message


def test_export_goes_to_the_person_once_and_the_admin_never_sees_it(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    answer = fx.life.start_export("ana", "root")
    assert answer["sentTo"] == "telegram"
    assert EXPORT_PATH not in repr(answer)
    kind, who, text = fx.sent[0]
    assert (kind, who) == ("telegram", "42")
    token = text.split(EXPORT_PATH)[1]
    assert fx.life.redeem_export(token) == b"export of ana"
    with pytest.raises(AccountsError):
        fx.life.redeem_export(token)
    assert all(token not in line for line in fx.lines)


def test_export_link_expires_and_needs_a_bound_chat(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.life.start_export("ana", "root")
    token = fx.sent[0][2].split(EXPORT_PATH)[1]
    fx.now += 2 * DAY
    with pytest.raises(AccountsError):
        fx.life.redeem_export(token)
    with pytest.raises(AccountsError):
        fx.life.redeem_export("nonsense")
    fx.store.create_user("bob", "bobpw")
    fx.life.remove("bob", "root")
    with pytest.raises(AccountsError):
        fx.life.start_export("bob", "root")


def test_purge_needs_the_admins_password(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    with pytest.raises(AccountsError):
        fx.life.purge("ana", "root", "wrong")
    assert fx.wiped == []
    fx.life.purge("ana", "root", "rootpw")
    assert fx.wiped == ["ana"]
    assert fx.life.removed() == []
    with pytest.raises(AccountsError):
        fx.life.restore("ana", "root")


def test_stop_device_session_key_leave_a_plain_notice(fx: Fixture) -> None:
    sid = fx.store.sessions(fx.uid)[0]["id"]
    fx.life.stop("ana", "root", "device", "ana-laptop")
    assert not fx.store.refresh_token_valid(fx.token)
    fx.life.stop("ana", "root", "key", "laptop")
    assert fx.store.keys(fx.uid) == []
    other = fx.store.issue_refresh_token("ana", "web", "phone")
    new_id = next(s for s in fx.store.sessions(fx.uid) if s["machine"] == "phone")["id"]
    fx.life.stop("ana", "root", "session", str(new_id))
    assert not fx.store.refresh_token_valid(other) and sid != new_id
    notes = fx.life.notices(fx.uid)
    assert notes[0] == "An admin signed out this device."
    assert len(notes) == 3 and all("root" not in note for note in notes)
    assert fx.life.notices(fx.uid) == []
    assert any("event=stop-key" in line and "client=admin:root" in line for line in fx.lines)


def test_stop_refuses_unknown_targets(fx: Fixture) -> None:
    with pytest.raises(AccountsError):
        fx.life.stop("ana", "root", "device", "nothing")
    with pytest.raises(AccountsError):
        fx.life.stop("ana", "root", "tea", "x")


def test_stop_regular_key_binds_one_account_and_excludes_secrets(fx: Fixture) -> None:
    store = fx.store
    other = store.create_user("other", "a-long-test-pass-1")
    key = store.mint_key("ana", "shared")
    other_key = store.mint_key("other", "shared")
    store.verify_key(key)
    picked = next(
        row
        for row in store.regular_key_inventory()
        if row["user_id"] == fx.uid and row["name"] == "shared"
    )
    key_ref = picked["key_ref"]
    key_hash = hashlib.sha256(key.encode()).hexdigest()
    before = len(fx.lines)
    errors = []
    for user_id, target in ((other["user_id"], key_ref), (fx.uid, key), (fx.uid, key_hash)):
        with pytest.raises(AccountsError, match="no longer available") as error:
            fx.life.stop_regular_key(user_id, target, "root")
        errors.append(str(error.value))
    with pytest.raises(AccountsError, match="no longer available"):
        fx.life.stop_regular_key(fx.uid, f"{key_ref},{key_ref}", "root")
    assert len(fx.lines) == before
    assert fx.life.notices(fx.uid) == []

    result = fx.life.stop_regular_key(fx.uid, key_ref, "root")
    assert result == {"name": "shared", "last_use": picked["last_use"]}
    assert store.verify_key(key) is None
    assert store.verify_key(other_key)["user_id"] == other["user_id"]
    assert fx.life.notices(other["user_id"]) == []
    notes = fx.life.notices(fx.uid)
    assert notes == ["An admin revoked the key shared."]
    assert fx.lines[before:] == [
        "user=ana event=revoke client=admin:root result=ok",
        "user=ana event=stop-key client=admin:root result=ok",
    ]
    with pytest.raises(AccountsError, match="no longer available") as replay:
        fx.life.stop_regular_key(fx.uid, key_ref, "root")
    assert fx.life.notices(fx.uid) == []
    assert len(fx.lines) == before + 2
    public = json.dumps([result, notes, errors, str(replay.value), fx.lines[before:]])
    assert all(secret not in public for secret in (key, key_hash, other_key, key_ref))


def import_account_with_key(store: AccountsStore, user_id: str) -> str:
    key = "fixture-key"
    entry = {
        "user_id": user_id,
        "username": "imported",
        "password_hash": "",
        "role": "user",
        "service": False,
        "must_change": False,
        "created": 1.0,
        "keys": [
            {
                "key_hash": hashlib.sha256(key.encode()).hexdigest(),
                "key_name": "laptop",
                "created": 1.0,
            }
        ],
    }
    assert store.import_json(json.dumps({"version": 1, "users": [entry]})) == 1
    return key


def test_regular_key_selector_preserves_canonical_imported_identity(fx: Fixture) -> None:
    user_id = "0123456789ab4def8123456789abcdef"
    key = import_account_with_key(fx.store, user_id)
    [picked] = [row for row in fx.store.regular_key_inventory() if row["username"] == "imported"]
    assert picked["user_id"] == user_id
    assert fx.life.stop_regular_key(picked["user_id"], picked["key_ref"], "root") == {
        "name": "laptop",
        "last_use": None,
    }
    assert fx.store.verify_key(key) is None
    assert fx.life.notices(user_id) == ["An admin revoked the key laptop."]
    assert fx.store.keys(fx.uid)[0]["name"] == "laptop"


@pytest.mark.parametrize("user_id", ["legacy-account-1", "0123456789AB4DEF8123456789ABCDEF"])
def test_regular_key_selector_preserves_unrepresentable_import(fx: Fixture, user_id: str) -> None:
    key = import_account_with_key(fx.store, user_id)
    key_ref = fx.store.db.execute(
        "SELECT key_ref FROM key_references JOIN keys USING (key_hash) WHERE user_id = ?",
        (user_id,),
    ).fetchone()[0]
    before = list(fx.lines)
    with pytest.raises(AccountsError) as inventory_error:
        fx.store.regular_key_inventory()
    assert str(inventory_error.value) == "The primary API key store is unavailable."
    with pytest.raises(AccountsError) as stop_error:
        fx.life.stop_regular_key(user_id, key_ref, "root")
    assert str(stop_error.value) == "This account's API key is no longer available."
    assert fx.lines == before
    assert fx.life.notices(user_id) == []
    assert fx.store.verify_key(key)["user_id"] == user_id
    assert fx.store.keys(fx.uid)[0]["name"] == "laptop"


def test_stop_regular_key_rejects_replacement_from_another_connection(fx: Fixture) -> None:
    [picked] = fx.store.regular_key_inventory()
    other = AccountsStore(fx.store.path, audit_sink=fx.lines.append)
    other.revoke_key("ana", "laptop")
    replacement = other.mint_key("ana", "laptop")
    other.db.close()

    before = len(fx.lines)
    with pytest.raises(AccountsError, match="no longer available"):
        fx.life.stop_regular_key(fx.uid, picked["key_ref"], "root")
    [current] = fx.store.regular_key_inventory()
    assert current["name"] == picked["name"]
    assert current["key_ref"] != picked["key_ref"]
    assert fx.store.verify_key(replacement)["user_id"] == fx.uid
    assert len(fx.lines) == before
    assert fx.life.notices(fx.uid) == []


def test_stop_regular_key_refuses_scoped_keys(fx: Fixture) -> None:
    store = fx.store
    root = store.user_by_name("root")
    store.issue_refresh_token("root", "web", "browser")
    session_id = store.sessions(root["user_id"])[0]["id"]
    key = store.mint_admin_key(root["user_id"], session_id, "admin", 3600)
    [key_ref] = store.db.execute(
        "SELECT key_ref FROM key_references WHERE key_hash = ?",
        (hashlib.sha256(key.encode()).hexdigest(),),
    ).fetchone()
    with pytest.raises(AccountsError, match="no longer available"):
        fx.life.stop_regular_key(root["user_id"], key_ref, "root")
    assert store.verify_key(key, allow_admin=True)["admin_key"]
    assert fx.life.notices(root["user_id"]) == []


def test_regular_key_display_name_cannot_expose_a_key_or_hash(fx: Fixture) -> None:
    secret = fx.store.mint_key("ana", "source")
    key_hash = hashlib.sha256(secret.encode()).hexdigest()
    for label in (secret, key_hash):
        fx.store.mint_key("ana", label)
    inventory = fx.store.regular_key_inventory()
    redacted = [row for row in inventory if row["name"] == "[redacted]"]
    assert len(redacted) == 2
    results = [fx.life.stop_regular_key(fx.uid, row["key_ref"], "root") for row in redacted]
    notes = fx.life.notices(fx.uid)
    assert notes == ["An admin revoked the key [redacted]."] * 2
    public = json.dumps([inventory, results, notes, fx.lines])
    assert secret not in public and key_hash not in public
    assert fx.store.verify_key(secret)["user_id"] == fx.uid


def test_stop_regular_key_rolls_back_if_notice_cannot_be_committed(fx: Fixture) -> None:
    key = fx.store.mint_key("ana", "affected")
    picked = next(row for row in fx.store.regular_key_inventory() if row["name"] == "affected")
    fx.store.db.executescript(
        "CREATE TRIGGER reject_notice BEFORE INSERT ON lifecycle_notices "
        "BEGIN SELECT RAISE(ABORT, 'fixture database error'); END;"
    )
    before = len(fx.lines)
    with pytest.raises(AccountsError, match=r"The primary API key store is unavailable\.") as error:
        fx.life.stop_regular_key(fx.uid, picked["key_ref"], "root")
    assert "fixture database error" not in str(error.value)
    assert fx.store.verify_key(key)["user_id"] == fx.uid
    assert len(fx.lines) == before
    assert fx.life.notices(fx.uid) == []


def test_two_kept_accounts_with_one_name_are_never_guessed(fx: Fixture) -> None:
    first = fx.uid
    fx.life.remove("ana", "root")
    fx.store.create_user("ana", "anapw2")
    second = fx.store.user_by_name("ana")["user_id"]
    fx.life.remove("ana", "root")
    assert {row["userId"] for row in fx.life.removed()} == {first, second}
    with pytest.raises(AccountsError):
        fx.life.purge("ana", "root", "rootpw")
    with pytest.raises(AccountsError):
        fx.life.restore("ana", "root")
    with pytest.raises(AccountsError):
        fx.life.start_export("ana", "root")
    fx.life.purge(second, "root", "rootpw")
    assert [row["userId"] for row in fx.life.removed()] == [first]


def test_export_link_carries_the_base_url_and_dies_with_the_keep(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.life.start_export("ana", "root", base_url="https://node.example/")
    assert "https://node.example" + EXPORT_PATH in fx.sent[0][2]
    token = fx.sent[0][2].split(EXPORT_PATH)[1].split()[0]
    fx.now += KEEP_SECONDS + 1
    fx.store.db.execute("UPDATE lifecycle_exports SET expires = ?", (fx.now + DAY,))
    with pytest.raises(AccountsError):
        fx.life.redeem_export(token)


def test_restoring_a_disabled_admin_never_revives_the_scoped_key(fx: Fixture) -> None:
    fx.store.set_role("ana", "admin")
    session = fx.store.session_for_refresh(fx.token)
    assert session is not None
    key = fx.store.mint_admin_key(fx.uid, session["session_id"], "ci", 60)
    assert fx.store.verify_key(key, allow_admin=True) is not None

    fx.life.remove("ANA", "root")
    fx.life.restore("ana", "root")

    assert fx.store.user_by_name("ana")["role"] == "admin"
    assert fx.store.verify_key(key, allow_admin=True) is None
    assert fx.store.admin_key_hashes(fx.uid) == []
    with pytest.raises(AccountsError, match="active admin session"):
        fx.store.mint_admin_key(fx.uid, session["session_id"], "ci", 60)


def test_purge_removes_only_the_kept_accounts_phone_files(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    store = AccountsStore(primary_name="fixture", audit_sink=lambda line: True)
    admin = store.create_user("admin", "adminpw")
    person = store.create_user("person", "personpw")
    roots = store.path.parent.parent / "users"
    for user in (admin, person):
        home = roots / user["user_id"]
        (home / "web").mkdir(parents=True)
        (home / "web/served-account.json").write_text(json.dumps({"user_id": user["user_id"]}))
        (home / "ask").mkdir()
        (home / "ask/voice").write_bytes(b"fixture")
        (home / "night").mkdir()
        (home / "night/task").write_bytes(b"keep")
    life = AccountLifecycle(store)
    life.remove("person", "admin")
    assert (roots / person["user_id"] / "ask/voice").is_file()
    life.purge("person", "admin", "adminpw")
    assert not (roots / person["user_id"] / "ask/voice").exists()
    assert (roots / admin["user_id"] / "ask/voice").read_bytes() == b"fixture"
    assert (roots / person["user_id"] / "night/task").read_bytes() == b"keep"


@pytest.mark.parametrize("alternate_store", [False, True])
def test_purge_discloses_unmanaged_phone_copies(tmp_path, alternate_store):
    store = AccountsStore(
        tmp_path / "alternate.db" if alternate_store else None,
        primary_name="fixture",
        audit_sink=lambda line: True,
    )
    store.create_user("admin", "adminpw")
    uid = store.create_user("person", "personpw")["user_id"]
    data = AccountsStore.default_path().parent.parent
    copies = [
        tmp_path / "custom-move-root",
        tmp_path / "custom-render",
        data / "backups/move-threads-fixture",
    ]
    if alternate_store:
        copies.append(data / "users" / uid)
    for copy in copies:
        (copy / "web").mkdir(parents=True)
        (copy / "web/served-account.json").write_text(json.dumps({"user_id": uid}))
        (copy / "ask").mkdir()
        (copy / "ask/voice").write_bytes(b"keep")
    life = AccountLifecycle(store)
    removal = life.remove("person", "admin")
    result = life.purge("person", "admin", "adminpw")
    for message in (removal["message"], result["message"]):
        assert uid in message
        assert "--root" in message and "--out" in message and "backup" in message
        if alternate_store:
            assert "database only" in message
    assert all((copy / "ask/voice").read_bytes() == b"keep" for copy in copies)


def test_legacy_keep_uses_original_removal_time(fx):
    uid = fx.uid
    fx.store.remove_user("ana")
    with fx.store.db:
        fx.store.db.execute("UPDATE people SET removed = ? WHERE user_id = ?", (fx.now, uid))
    fx.now += KEEP_SECONDS - 1
    assert fx.life.sweep() == [] and fx.wiped == []
    [row] = fx.life.removed()
    assert row["userId"] == uid and row["keptUntil"] == fx.now + 1
    fx.now += 1
    assert fx.life.sweep() == ["ana"] and fx.wiped == ["ana"]
    assert not fx.store.db.execute("SELECT 1 FROM users WHERE user_id = ?", (uid,)).fetchone()


def test_overdue_legacy_erasure_preserves_account_id_for_unmanaged_copies(fx):
    uid = fx.uid
    fx.store.remove_user("ana")
    with fx.store.db:
        fx.store.db.execute("UPDATE people SET removed = ? WHERE user_id = ?", (fx.now, uid))
    fx.now += KEEP_SECONDS + DAY
    assert fx.life.sweep() == ["ana"]
    assert fx.wiped == ["ana"]
    assert not fx.store.db.execute("SELECT 1 FROM users WHERE user_id = ?", (uid,)).fetchone()
    assert any(uid in line and "backup" in line and "--root" in line for line in fx.lines)


def test_a_slow_erasure_in_the_service_holds_up_no_other_request(fx: Fixture) -> None:
    fx.life.remove("ana", "root")
    fx.now += KEEP_SECONDS
    wiping, release, waiting = threading.Event(), threading.Event(), threading.Event()
    released_in_time: list[bool] = []
    refused: list[str] = []
    started: list[threading.Thread] = []

    def wipe(user_id: str, username: str) -> None:
        wiping.set()
        released_in_time.append(release.wait(5))

    fx.life.wipe = wipe
    server = AccountsParallelServer(("127.0.0.1", 0), BaseHTTPRequestHandler)

    def request(action: Callable[[], object]) -> threading.Thread:
        def run() -> None:
            with server.account_request(callback=False):
                action()

        thread = threading.Thread(target=run, daemon=True)
        thread.start()
        started.append(thread)
        return thread

    def purge_again() -> None:
        waiting.set()
        try:
            fx.life.restore("ana", "root")
        except AccountsError as error:
            refused.append(str(error))

    try:
        server.maintenance = fx.life.sweep
        server._next_maintenance = 0
        server.service_actions()
        assert wiping.wait(10)
        assert not released_in_time, "the accept loop waited for the wipe"
        # A request for the same account waits for the wiper without holding the others up.
        second = request(purge_again)
        assert waiting.wait(2), "the service lock is held during the wipe"
        third = request(lambda: fx.store.create_user("ben", "benpw"))
        third.join(2)
        assert not third.is_alive(), "the service lock is held during the wipe"
        assert second.is_alive()
    finally:
        release.set()
        for thread in [*started, getattr(server, "_maintainer", None)]:
            if thread is not None:
                thread.join(10)
        server.server_close()

    assert released_in_time == [True]
    assert len(refused) == 1 and "is over" in refused[0] and "pending" not in refused[0], refused
    assert not fx.store.db.execute("SELECT 1 FROM users WHERE username = 'ana'").fetchone()


def test_self_erasure_in_the_service_holds_up_no_other_request(fx: Fixture) -> None:
    release, wiping = threading.Event(), threading.Event()
    released_in_time: list[bool] = []
    results: list[dict[str, Any]] = []

    def wipe(user_id: str, username: str) -> None:
        wiping.set()
        released_in_time.append(release.wait(5))

    fx.life.wipe = wipe
    server = AccountsParallelServer(("127.0.0.1", 0), BaseHTTPRequestHandler)

    def delete() -> None:
        with server.account_request(callback=False):
            results.append(fx.life.start_removal("ana", "self", erase_id=fx.uid))

    def write() -> None:
        with server.account_request(callback=False):
            fx.store.create_user("ben", "benpw")

    threads = [threading.Thread(target=target, daemon=True) for target in (delete, write)]
    try:
        threads[0].start()
        assert wiping.wait(10)
        threads[1].start()
        threads[1].join(2)
        assert not threads[1].is_alive(), "the service lock is held during the wipe"
    finally:
        release.set()
        for thread in threads:
            if thread.ident is not None:
                thread.join(10)
        server.server_close()

    assert released_in_time == [True]
    assert results[0]["erasurePending"] is False
