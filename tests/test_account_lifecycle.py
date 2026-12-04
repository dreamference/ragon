"""T31: delete user, 30-day keep, restore, export link only to the person, purge, stop (A13)."""

from pathlib import Path

import pytest

from dreamference.accounts.accounts_error import AccountsError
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
