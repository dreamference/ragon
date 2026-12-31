"""Refresh-token rotation on use (enterprise sign-in spec 6.2).

One test per row of the token state machine (R1..R16) in the module's docstring.
"""

import json
import urllib.parse

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.accounts_jwt import RAGON_AUTH_CLAIM
from dreamference.accounts.refresh_rotation import GRACE_S, RefreshRotation

PASSWORD = "rotation-pass-1"


class Clock:
    def __init__(self):
        self.now = 1_000_000.0

    def __call__(self):
        return self.now


@pytest.fixture
def lines():
    return []


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def store(tmp_path, lines):
    return AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lines.append)


@pytest.fixture
def oauth(store, tmp_path, lines, clock):
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    handler = AccountsOauth(store, signer, log=lines.append)
    handler.rotation.clock = clock
    store.create_user("t-rot", PASSWORD)
    return handler


def sign_in(oauth):
    fields = {"grant_type": "password", "username": "t-rot", "password": PASSWORD, "client_id": "c"}
    body = urllib.parse.urlencode(fields).encode()
    status, _, answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/x-www-form-urlencoded"}, body
    )
    assert status == 200
    return answer["refresh_token"]


def refresh(oauth, token):
    fields = {"grant_type": "refresh_token", "refresh_token": token}
    status, _, answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/json"}, json.dumps(fields).encode()
    )
    return status, answer


def strict_session(oauth):
    """A session whose client stores successors: its second refresh carries the first successor."""
    first = sign_in(oauth)
    status, answer = refresh(oauth, first)
    assert status == 200
    status, answer = refresh(oauth, answer["refresh_token"])
    assert status == 200
    return first, answer["refresh_token"]


def live(store):
    return store.db.execute("SELECT COUNT(*) FROM tokens WHERE revoked IS NULL").fetchone()[0]


def reused(lines):
    return any("event=refresh-reuse" in line for line in lines)


def revoke(oauth, token):
    fields = {"token": token, "token_type_hint": "refresh_token"}
    status, _, _ = oauth.handle(
        "POST", "/oauth/revoke", {"content-type": "application/json"}, json.dumps(fields).encode()
    )
    assert status == 200


# ----- LEGACY: the first token, its one offer -------------------------------------------------


def test_r1_a_legacy_refresh_offers_a_successor_and_keeps_the_first_token(oauth, store, clock):
    first = sign_in(oauth)
    status, answer = refresh(oauth, first)
    assert status == 200 and answer["refresh_token"] not in ("", first)
    clock.now += GRACE_S + 1
    status, again = refresh(oauth, first)  # an old client keeps sending the first token
    assert status == 200 and again["refresh_token"] not in (first, answer["refresh_token"])
    assert store.refresh_token_valid(first)


def test_r2_a_concurrent_legacy_refresh_gets_the_same_offer_even_after_a_restart(
    oauth, store, clock, tmp_path, lines
):
    first = sign_in(oauth)
    offered = refresh(oauth, first)[1]["refresh_token"]
    clock.now += GRACE_S - 1
    assert refresh(oauth, first)[1]["refresh_token"] == offered
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    restarted = AccountsOauth(store, signer, log=lines.append)  # a new service process
    restarted.rotation.clock = clock
    assert refresh(restarted, first)[1]["refresh_token"] == offered
    assert refresh(restarted, offered)[0] == 200


def test_r3_redeeming_the_offer_turns_the_session_strict(oauth, store, clock, lines):
    first = sign_in(oauth)
    offered = refresh(oauth, first)[1]["refresh_token"]
    clock.now += 3600
    status, answer = refresh(oauth, offered)
    assert status == 200 and answer["refresh_token"] not in (first, offered)
    assert oauth.rotation.legacy_sessions() == []
    # The first token was last used an hour ago: its grace is long over, not restarted now.
    assert refresh(oauth, first)[0] == 400
    assert reused(lines) and live(store) == 0


def test_r4_a_superseded_offer_is_a_reuse_at_once(oauth, store, clock, lines):
    # A 0.9.11 client stores its offer; a thief replays the first token past the grace.
    first = sign_in(oauth)
    legit = refresh(oauth, first)[1]["refresh_token"]
    clock.now += GRACE_S + 1
    assert refresh(oauth, first)[0] == 200
    status, answer = refresh(oauth, legit)  # within seconds: no grace for a never-used offer
    assert (status, answer["error"]) == (400, "invalid_grant")
    assert reused(lines) and live(store) == 0
    assert refresh(oauth, first)[0] == 400


def test_r4_many_replays_cannot_push_the_offer_out_silently(oauth, store, clock, lines):
    first = sign_in(oauth)
    legit = refresh(oauth, first)[1]["refresh_token"]
    for _ in range(40):
        clock.now += GRACE_S + 1
        assert refresh(oauth, first)[0] == 200
    assert refresh(oauth, legit)[0] == 400
    assert reused(lines) and live(store) == 0


def test_r4_a_superseded_offer_after_the_session_turned_strict_is_a_reuse(
    oauth, store, clock, lines
):
    first = sign_in(oauth)
    older = refresh(oauth, first)[1]["refresh_token"]
    clock.now += 60
    newer = refresh(oauth, first)[1]["refresh_token"]
    assert refresh(oauth, newer)[0] == 200
    assert refresh(oauth, older)[0] == 400
    assert reused(lines) and live(store) == 0


# ----- STRICT ---------------------------------------------------------------------------------


def test_r5_every_strict_refresh_answers_a_new_token_and_keeps_the_session_id(oauth, store):
    first, current = strict_session(oauth)
    status, answer = refresh(oauth, current)
    assert status == 200 and answer["refresh_token"] not in (first, current)
    assert refresh(oauth, answer["refresh_token"])[0] == 200
    user_id = store.verify_password("t-rot", PASSWORD)["user_id"]
    assert [row["id"] for row in store.sessions(user_id)] == [1]


def test_r5_tokens_are_stored_hashed_only(oauth, store, clock):
    first = sign_in(oauth)
    offered = refresh(oauth, first)[1]["refresh_token"]
    current = refresh(oauth, offered)[1]["refresh_token"]
    tables = [r[0] for r in store.db.execute("SELECT name FROM sqlite_master WHERE type='table'")]
    dump = json.dumps(
        [[str(v) for v in r] for t in tables for r in store.db.execute(f"SELECT * FROM {t}")]
    )
    assert first not in dump and offered not in dump and current not in dump


def test_r6_a_concurrent_strict_refresh_gets_the_same_successor_even_after_a_restart(
    oauth, store, clock, tmp_path, lines
):
    _, current = strict_session(oauth)
    clock.now += 600
    one = refresh(oauth, current)[1]["refresh_token"]
    clock.now += GRACE_S - 1
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    restarted = AccountsOauth(store, signer, log=lines.append)
    restarted.rotation.clock = clock
    status, two = refresh(restarted, current)
    assert status == 200 and two["refresh_token"] == one
    assert refresh(restarted, one)[0] == 200
    assert not reused(lines)


def test_r6_the_grace_answer_does_not_depend_on_the_clock_returning_a_float(oauth, clock):
    _, current = strict_session(oauth)
    clock.now = 2_000_000  # an int: read back from the store as a REAL
    one = refresh(oauth, current)[1]["refresh_token"]
    assert refresh(oauth, current)[1]["refresh_token"] == one


def test_r7_a_used_token_whose_successor_was_already_used_is_a_reuse(oauth, store, clock, lines):
    _, current = strict_session(oauth)
    clock.now += 600
    one = refresh(oauth, current)[1]["refresh_token"]
    clock.now += 5
    assert refresh(oauth, one)[0] == 200  # someone moved on from the successor
    clock.now += 5
    status, _ = refresh(oauth, current)  # inside its grace, but its successor is spent
    assert status == 400
    assert reused(lines) and live(store) == 0


def test_r7_a_thief_promoting_the_first_token_quickly_is_caught(oauth, store, clock, lines):
    first = sign_in(oauth)
    offered = refresh(oauth, first)[1]["refresh_token"]  # the thief
    clock.now += 1
    stolen = refresh(oauth, offered)[1]["refresh_token"]
    clock.now += 1
    assert refresh(oauth, stolen)[0] == 200
    clock.now += 10
    assert refresh(oauth, first)[0] == 400  # the victim, inside the first token's grace
    assert reused(lines) and live(store) == 0


def test_r8_a_used_token_after_the_grace_revokes_the_session(oauth, store, clock, lines):
    _, current = strict_session(oauth)
    successor = refresh(oauth, current)[1]["refresh_token"]
    clock.now += GRACE_S + 1
    status, answer = refresh(oauth, current)
    assert (status, answer["error"]) == (400, "invalid_grant")
    assert reused(lines)
    assert refresh(oauth, successor)[0] == 400
    assert live(store) == 0


def test_r8_the_first_token_after_a_thief_promoted_it_revokes_the_session(
    oauth, store, clock, lines
):
    first = sign_in(oauth)
    clock.now += 100
    offered = refresh(oauth, first)[1]["refresh_token"]  # the thief
    clock.now += 3485
    stolen = refresh(oauth, offered)[1]["refresh_token"]
    clock.now += 15
    assert refresh(oauth, first)[0] == 400  # the victim's hourly refresh
    assert reused(lines) and live(store) == 0
    assert refresh(oauth, stolen)[0] == 400


# ----- REVOKED, unknown, refused client ---------------------------------------------------------


@pytest.mark.parametrize("which", ["first", "offered", "used", "current", "superseded"])
def test_r9_no_token_of_a_revoked_session_yields_a_token_set(oauth, store, clock, which):
    first = sign_in(oauth)
    superseded = refresh(oauth, first)[1]["refresh_token"]
    clock.now += GRACE_S + 1
    offered = refresh(oauth, first)[1]["refresh_token"]
    tokens = {"first": first, "offered": offered, "superseded": superseded}
    if which in ("used", "current"):
        current = refresh(oauth, offered)[1]["refresh_token"]
        tokens.update(used=offered, current=current)
    user_id = store.verify_password("t-rot", PASSWORD)["user_id"]
    assert store.revoke_sessions(user_id) == 1
    clock.now += 1
    assert refresh(oauth, tokens[which])[0] == 400


def test_r10_an_unknown_token_changes_nothing(oauth, store, lines):
    _, current = strict_session(oauth)
    assert refresh(oauth, "not-a-token")[0] == 400
    assert not reused(lines) and live(store) == 1
    assert refresh(oauth, current)[0] == 200


def test_r11_a_refused_client_does_not_spend_the_token(oauth, store, clock, lines):
    _, current = strict_session(oauth)
    fields = {"grant_type": "refresh_token", "refresh_token": current, "client_id": "ragon-web"}
    status, _, _ = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/json"}, json.dumps(fields).encode()
    )
    assert status == 400
    clock.now += GRACE_S + 1
    assert refresh(oauth, current)[0] == 200
    assert not reused(lines)


# ----- logout, session revoke, legacy sessions ------------------------------------------------


@pytest.mark.parametrize(
    "which", ["first", "offered", "superseded", "used-in-grace", "used-late", "current"]
)
def test_r12_logout_with_any_token_of_the_session_revokes_it(oauth, store, clock, which):
    first = sign_in(oauth)
    superseded = refresh(oauth, first)[1]["refresh_token"]
    clock.now += GRACE_S + 1
    offered = refresh(oauth, first)[1]["refresh_token"]
    tokens = {"first": first, "offered": offered, "superseded": superseded}
    if which in ("used-in-grace", "used-late", "current"):
        current = refresh(oauth, offered)[1]["refresh_token"]
        tokens.update({"used-in-grace": offered, "used-late": first, "current": current})
    revoke(oauth, tokens[which])
    assert live(store) == 0
    assert refresh(oauth, tokens.get("current", first))[0] == 400


def test_r12_logout_ends_the_access_tokens_of_the_session(oauth, store):
    first = sign_in(oauth)
    answer = refresh(oauth, first)[1]
    claims = oauth.signer.verify(answer["access_token"])
    sid, user_id = claims[RAGON_AUTH_CLAIM]["sid"], str(claims["sub"])
    assert store.session_alive(sid, user_id)
    revoke(oauth, answer["refresh_token"])
    assert not store.session_alive(sid, user_id)


def test_r13_logout_with_an_unknown_token_changes_nothing(oauth, store):
    sign_in(oauth)
    revoke(oauth, "not-a-token")
    assert live(store) == 1


def test_r15_a_legacy_session_keeps_a_reusable_token(oauth, store, clock):
    first = sign_in(oauth)
    for _ in range(3):  # an old client never stores the successor
        clock.now += 3600
        status, answer = refresh(oauth, first)
        assert status == 200 and answer["refresh_token"]
    assert len(oauth.rotation.legacy_sessions()) == 1
    assert store.refresh_token_valid(first)


def test_r15_a_session_created_before_the_upgrade_is_legacy(tmp_path, lines, clock):
    store = AccountsStore(tmp_path / "old.db", primary_name="box", audit_sink=lines.append)
    store.create_user("t-rot", PASSWORD)
    token, _ = store.open_session("t-rot", "c", "m")
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer, log=lines.append)
    oauth.rotation.clock = clock
    assert refresh(oauth, token)[0] == 200
    clock.now += 3600
    assert refresh(oauth, token)[0] == 200
    assert len(oauth.rotation.legacy_sessions()) == 1


def test_r15_legacy_sessions_are_counted_and_can_be_ended(oauth, store):
    first = sign_in(oauth)
    strict_session(oauth)
    assert len(oauth.rotation.legacy_sessions()) == 1
    assert oauth.rotation.end_legacy_sessions() == 1
    assert refresh(oauth, first)[0] == 400
    assert oauth.rotation.legacy_sessions() == []


def test_r15_the_admin_command_lists_and_ends_legacy_sessions(oauth, store, capsys):
    import argparse

    from dreamference.accounts.accounts_admin import AccountsAdmin

    sign_in(oauth)
    AccountsAdmin._do_legacy_sessions(argparse.Namespace(end=False), store)
    assert capsys.readouterr().out.startswith("1 legacy sessions")
    AccountsAdmin._do_legacy_sessions(argparse.Namespace(end=True), store)
    assert "Ended 1" in capsys.readouterr().out


def test_r16_a_client_upgraded_in_place_keeps_its_session(oauth, store, clock, lines):
    first = sign_in(oauth)
    for _ in range(3):  # the old launcher discards every offer
        clock.now += 3600
        refresh(oauth, first)
    clock.now += 3600
    offered = refresh(oauth, first)[1]["refresh_token"]  # the new launcher stores this one
    clock.now += 3600
    status, answer = refresh(oauth, offered)
    assert status == 200 and refresh(oauth, answer["refresh_token"])[0] == 200
    assert not reused(lines) and live(store) == 1


# ----- the rows of used tokens --------------------------------------------------------


def used_rows(store):
    """How many used tokens are kept, by session."""
    rows = store.db.execute("SELECT session_id, COUNT(*) FROM refresh_used GROUP BY session_id")
    return dict(rows.fetchall())


@pytest.mark.parametrize("end", ["logout", "reuse", "admin"])
def test_an_ended_session_leaves_no_used_tokens_and_a_live_one_keeps_them(
    oauth, store, clock, lines, end
):
    first, current = strict_session(oauth)
    (ended,) = used_rows(store)
    other_first, _ = strict_session(oauth)
    (live_id,) = set(used_rows(store)) - {ended}
    assert used_rows(store) == {ended: 2, live_id: 2}
    if end == "logout":
        revoke(oauth, current)
    elif end == "reuse":
        clock.now += GRACE_S + 1
        assert refresh(oauth, first)[0] == 400
    else:
        user = store.user_by_name("t-rot")
        store.revoke_sessions(user["user_id"], ended)
    assert live(store) == 1
    assert used_rows(store) == {live_id: 2}
    assert refresh(oauth, first)[0] == 400
    # The live session's used token is still known for what it is.
    clock.now += GRACE_S + 1
    lines.clear()
    assert refresh(oauth, other_first)[0] == 400
    assert reused(lines) and live(store) == 0


def test_used_tokens_an_earlier_release_left_are_removed_at_the_start(oauth, store):
    _, current = strict_session(oauth)
    (ended,) = used_rows(store)
    revoke(oauth, current)
    strict_session(oauth)
    (live_id,) = set(used_rows(store)) - {ended}
    store.db.execute("INSERT INTO refresh_used VALUES ('left-behind', ?, 1.0)", (ended,))
    store.db.commit()
    RefreshRotation(store)
    assert used_rows(store) == {live_id: 2}


@pytest.mark.xfail(strict=True, reason="bug #6198: used tokens of an erased session stay")
def test_used_tokens_an_earlier_release_left_for_an_erased_session_are_removed_too(oauth, store):
    strict_session(oauth)
    (live_id,) = used_rows(store)
    # The erasure of an account deletes its sessions' own rows.
    store.db.execute("INSERT INTO refresh_used VALUES ('left-behind', ?, 1.0)", (live_id + 1,))
    store.db.commit()
    RefreshRotation(store)
    assert used_rows(store) == {live_id: 2}
