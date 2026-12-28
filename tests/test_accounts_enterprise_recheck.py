"""Company sign-in, lane 2b (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §4.2): the provider re-check.

A controlled clock, the in-process provider (many people), and secrets made per run. Every
outcome of §4.2 has its test: yes, no, unknown, the mass-refusal guard, unchecked links, local
admins, switching it off, suspension and its 30 days, the bounds of the schedule.
"""

import argparse
import base64
import io
import json
import secrets
import threading
import time
import urllib.parse
import warnings

import pytest
from enterprise_fake_provider import ISSUER, FakeProvider
from test_accounts_enterprise import Node

from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
from dreamference.accounts.accounts_enterprise_assignment import EnterpriseAssignment
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_link_admin import AccountsEnterpriseLinkAdmin
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_recheck import (
    AccountsEnterpriseRecheck,
)
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.lifecycle import AccountLifecycle

DAY = 86400.0
HOUR = 3600.0
PASSWORD = "local-" + secrets.token_urlsafe(18)


class Many(FakeProvider):
    """A provider that knows many people's refresh tokens, and can refuse or fail them."""

    def __init__(self, clock, secret) -> None:
        super().__init__(clock, secret)
        self.owners: dict[str, str] = {}
        self.refused: set[str] = set()
        self.other: dict[str, str] = {}
        self.forced: tuple[int, object] | None = None
        self.skip_id_token = False
        self.rotate_tokens = True
        self.lock = threading.Lock()
        self.running = 0
        self.peak = 0
        self.pause = 0.0
        self.grants: list[str] = []
        self.claims_by_sub: dict[str, dict] = {}
        self.access_subjects: dict[str, str] = {}
        self.userinfo_extra: dict[str, dict] = {}
        self.userinfo_trouble: tuple[int, dict] | None = None

    def __call__(self, method, url, headers, body, ca_pem, deadline):
        if url.endswith("/userinfo") and self.userinfo_trouble:
            status, document = self.userinfo_trouble
            return status, json.dumps(document).encode()
        if url.endswith("/userinfo") and self.fail != "userinfo":
            with self.lock:
                self.calls.append((method, url))
                token = headers.get("Authorization", "")
                subject = self.access_subjects.get(token) or self.userinfo_subject or self.subject
                extra = dict(self.userinfo_extra.get(token, {}))
            answer = {"sub": subject, **extra}
            return 200, json.dumps(answer).encode()
        return super().__call__(method, url, headers, body, ca_pem, deadline)

    def enrol(self, sub: str) -> str:
        token = "provider-refresh-" + secrets.token_urlsafe(18)
        self.owners[token] = sub
        return token

    def token(self, headers, body):
        fields = dict(urllib.parse.parse_qsl(body.decode()))
        if (
            fields["grant_type"] != "refresh_token"
            or fields["refresh_token"] in self.refresh_tokens
        ):
            return super().token(headers, body)
        pair = base64.b64decode(headers["Authorization"].split()[1]).decode()
        if urllib.parse.unquote_plus(pair.split(":", 1)[1]) != self.client_secret:
            return 401, {"error": "invalid_client"}
        with self.lock:
            self.running += 1
            self.peak = max(self.peak, self.running)
        try:
            if self.pause:
                time.sleep(self.pause)
            return self.refresh(fields["refresh_token"])
        finally:
            with self.lock:
                self.running -= 1

    def refresh(self, token: str) -> tuple[int, dict]:
        with self.lock:
            sub = self.owners.get(token)
            self.grants.append(token)
        if self.forced is not None:
            return self.forced  # type: ignore[return-value]
        if sub is None or sub in self.refused:
            return 400, {"error": "invalid_grant"}
        shown = self.other.get(sub, sub)
        access = "provider-access-" + secrets.token_urlsafe(8)
        answer = {"access_token": access}
        with self.lock:
            self.access_subjects["Bearer " + access] = shown
            self.userinfo_subject = shown
            if self.rotate_tokens:
                answer["refresh_token"] = self.enrol(sub)
            if not self.skip_id_token:
                self.subject = shown
                saved = self.claim_changes
                self.claim_changes = {**saved, **self.claims_by_sub.get(sub, {})}
                try:
                    answer["id_token"] = self.id_token(None)
                finally:
                    self.claim_changes = saved
        return 200, answer


class Rig(Node):
    """A primary with a provider that knows many people, and the re-check over it."""

    def __init__(self, path) -> None:
        super().__init__(path)
        self.provider = Many(self.clock, self.secret)
        self.restart()
        self.pass_test()
        self.admin = self.store.create_user("root", PASSWORD)
        self.people: dict[str, dict] = {}
        self.recheck = self.make()

    def make(self) -> AccountsEnterpriseRecheck:
        return AccountsEnterpriseRecheck(self.flow.links, self.flow.provider, self.clock)

    def restart(self) -> None:
        super().restart()
        if hasattr(self, "people"):
            self.recheck = self.make()

    def person(self, name: str, role: str = "user", token: bool = True) -> dict:
        """A linked person: an account, a link with a sealed provider token, key, binding."""
        user = self.store.create_user(name, PASSWORD)
        if role == "admin":
            self.store.set_role(name, "admin")
            user = self.store.user_by_name(name)
        sub = "sub-" + name
        sealed = ""
        if token:
            sealed = self.flow.links.seal_refresh(ISSUER, sub, self.provider.enrol(sub))
        with self.flow.links.writing() as db:
            self.flow.links.insert(
                db, (ISSUER, sub), user["user_id"], self.state.config("active"), sealed
            )
        self.provider.subject = sub
        made = {
            "user": user,
            "sub": sub,
            "key": self.store.mint_key(name, "work"),
            "refresh": self.store.open_session(name, "ragon-web", "browser")[0],
            "binding": self.oauth.bindings.bind(user, "signal", f"+1555000{len(self.people):04d}"),
        }
        if role == "admin":
            session = self.store.open_session(name, "ragon-web", "console")
            made["admin_key"] = self.store.mint_admin_key(
                user["user_id"], session[1], "scoped", 3600
            )
        self.people[name] = made
        return made

    def link(self, name: str) -> dict:
        return self.flow.links.link_for_user(self.people[name]["user"]["user_id"])

    def round(self) -> dict:
        """Ticks until the open round has closed; the clock moves to each slot."""
        for _ in range(500):
            before = self.state.state("recheck_last")
            self.recheck.tick()
            if self.state.state("recheck_last") != before:
                return json.loads(self.state.state("recheck_last"))
            slot = self.db.execute(
                "SELECT MIN(slot) FROM enterprise_recheck_round WHERE done IS NULL"
            ).fetchone()[0]
            if slot is None:
                following = float(self.state.state("recheck_next") or 0)
                self.clock.now = max(self.clock.now, following)
            else:
                self.clock.now = max(self.clock.now, slot)
        raise AssertionError("the round never closed")

    @property
    def db(self):
        return self.store.db

    def key_ok(self, name: str, kind: str = "key") -> bool:
        return self.store.verify_key(self.people[name][kind], allow_admin=True) is not None

    def binding_ok(self, name: str) -> bool:
        return self.store.verify_key(self.people[name]["binding"]["key"]) is not None

    def session_ok(self, name: str) -> bool:
        return self.store.refresh_token_valid(self.people[name]["refresh"])

    def journal(self) -> list[str]:
        return [line for line in self.audit if "event=oidc-recheck" in line]


@pytest.fixture
def rig(tmp_path):
    return Rig(tmp_path / "accounts.db")


def ended(rig: Rig, name: str) -> bool:
    return not (rig.session_ok(name) or rig.key_ok(name) or rig.binding_ok(name))


# ----- yes ----------------------------------------------------------------------------------


def test_yes_records_the_time_and_keeps_the_new_provider_token(rig):
    rig.person("alice")
    first = rig.flow.links.open_refresh(rig.link("alice"))

    summary = rig.round()

    link = rig.link("alice")
    assert (summary["yes"], summary["no"], summary["unknown"]) == (1, 0, 0)
    assert link["checked"] == rig.clock.now or link["checked"] <= rig.clock.now
    assert link["check_result"] == "yes"
    assert rig.flow.links.open_refresh(link) != first
    assert rig.provider.owners[rig.flow.links.open_refresh(link)] == "sub-alice"
    assert rig.session_ok("alice") and rig.key_ok("alice") and rig.binding_ok("alice")
    assert "user=- event=oidc-recheck client=- result=round-yes-1-no-0-unknown-0" in rig.audit


def test_a_rotated_token_is_stored_even_when_the_answer_then_fails(rig):
    rig.person("alice")
    rig.provider.other["sub-alice"] = "someone-else"

    rig.round()

    kept = rig.flow.links.open_refresh(rig.link("alice"))
    assert rig.provider.owners[kept] == "sub-alice"
    assert kept != rig.provider.grants[0]


def test_a_provider_that_rotates_nothing_keeps_the_stored_token(rig):
    rig.person("alice")
    rig.provider.rotate_tokens = False
    first = rig.flow.links.open_refresh(rig.link("alice"))

    rig.round()

    assert rig.flow.links.open_refresh(rig.link("alice")) == first


def test_without_an_id_token_userinfo_must_name_the_same_person(rig):
    rig.person("alice")
    rig.person("bob")
    rig.person("carol")
    rig.provider.skip_id_token = True
    rig.provider.other["sub-bob"] = "another-subject"

    summary = rig.round()

    assert (summary["yes"], summary["no"]) == (2, 1)
    assert ended(rig, "bob") and not ended(rig, "alice")
    assert any(call[1].endswith("/userinfo") for call in rig.provider.calls)


# ----- no -----------------------------------------------------------------------------------


def test_no_ends_sessions_and_approvals_and_suspends_keys_and_bindings(rig):
    for name in ("alice", "bob", "carol", "dave", "erin", "fay"):
        rig.person(name)
    alice = rig.people["alice"]
    uid = alice["user"]["user_id"]
    rig.db.execute(
        "INSERT INTO device_codes (code_hash, user_code, client_id, expires, approved_user_id)"
        " VALUES ('h1', 'AAAA', 'ragon', ?, ?)",
        (time.time() + 600, uid),
    )
    rig.db.execute(
        "INSERT INTO pairing_codes (code, user_id, chat_kind, expires) VALUES ('P1', ?, 'signal', ?)",
        (uid, time.time() + 600),
    )
    rig.db.commit()
    approved_at = time.time() - 5
    rig.provider.refused.add("sub-alice")

    summary = rig.round()

    assert (summary["no"], summary["ended"], summary["held"]) == (1, 1, 0)
    assert not rig.session_ok("alice")
    assert not rig.key_ok("alice") and not rig.binding_ok("alice")
    assert rig.db.execute("SELECT COUNT(*) FROM device_codes").fetchone()[0] == 0
    assert rig.db.execute("SELECT COUNT(*) FROM pairing_codes").fetchone()[0] == 0
    assert rig.flow.links.cancelled(uid, approved_at)
    assert rig.link("alice")["suspended"] is not None
    # kept, not revoked: a later company sign-in brings them back
    assert (
        rig.db.execute(
            "SELECT COUNT(*) FROM keys WHERE user_id = ? AND revoked IS NULL", (uid,)
        ).fetchone()[0]
        == 2
    )
    assert all(rig.key_ok(name) for name in ("bob", "carol"))
    ending = [line for line in rig.journal() if "user=alice" in line]
    assert any("result=ended-sessions-1-keys-2-bindings-1-approvals-2" in line for line in ending)
    assert any("result=no-invalid_grant" in line for line in ending)


def test_a_validated_answer_for_another_subject_is_a_no(rig):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    rig.provider.other["sub-alice"] = "sub-mallory"

    summary = rig.round()

    assert summary["no"] == 1 and ended(rig, "alice")
    assert "result=no-other-subject" in " ".join(rig.journal())


def test_a_scoped_admin_key_is_suspended_too(rig):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    rig.person("ops", "admin")
    assert rig.key_ok("ops", "admin_key")
    rig.provider.refused.add("sub-ops")

    rig.round()

    assert not rig.key_ok("ops", "admin_key") and not rig.key_ok("ops")
    # a key minted afterwards is refused as well: the account is suspended, not just its keys
    fresh = rig.store.mint_key("ops", "later")
    assert rig.store.verify_key(fresh) is None


def test_a_suspended_binding_cannot_be_made_again_by_pairing(rig):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    rig.provider.refused.add("sub-alice")
    rig.round()

    user = rig.people["alice"]["user"]
    with pytest.raises(Exception, match="unavailable"):
        rig.oauth.bindings.bind(user, "signal", "+15559990000")


def test_linked_local_admin_keeps_password_sign_in_with_a_red_line(rig):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    ops = rig.person("ops", "admin")
    rig.provider.refused.add("sub-ops")

    rig.round()

    assert ended(rig, "ops")
    assert rig.store.verify_password("ops", PASSWORD)["user_id"] == ops["user"]["user_id"]
    session = rig.store.open_session("ops", "ragon-web", "browser")
    assert rig.store.session_alive(session[1], ops["user"]["user_id"])
    reds = [line for line in rig.recheck.lines() if line["code"] == "admin-refused"]
    assert reds and reds[0]["level"] == "red" and "ops" in reds[0]["text"]


def test_an_unlinked_removed_or_review_link_is_not_asked(rig):
    rig.person("alice")
    rig.person("bob")
    rig.flow.links.db.execute(
        "UPDATE enterprise_links SET review = 1 WHERE user_id = ?",
        (rig.people["bob"]["user"]["user_id"],),
    )
    rig.flow.links.db.commit()

    summary = rig.round()

    assert summary["links"] == 1
    assert len(rig.provider.grants) == 1


# ----- sign-in lifts the suspension; 30 days -----------------------------------------------


def suspended(rig, refuse="sub-alice"):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    rig.provider.refused.add(refuse)
    rig.round()
    assert ended(rig, "alice")


def test_a_company_sign_in_within_30_days_restores_keys_and_bindings(rig):
    suspended(rig)
    rig.clock.now += 29 * DAY

    user = rig.flow.links.signed_in(ISSUER, "sub-alice")

    assert user["username"] == "alice"
    assert rig.key_ok("alice") and rig.binding_ok("alice")
    assert rig.link("alice")["suspended"] is None


def test_after_30_days_keys_and_bindings_are_revoked_for_good(rig):
    suspended(rig)
    rig.clock.now += 30 * DAY + 60

    rig.recheck.tick()

    with pytest.raises(EnterpriseError, match="suspended"):
        rig.flow.links.signed_in(ISSUER, "sub-alice")
    uid = rig.people["alice"]["user"]["user_id"]
    assert (
        rig.db.execute(
            "SELECT COUNT(*) FROM keys WHERE user_id = ? AND revoked IS NULL", (uid,)
        ).fetchone()[0]
        == 0
    )
    assert (
        rig.db.execute("SELECT COUNT(*) FROM bindings WHERE user_id = ?", (uid,)).fetchone()[0] == 0
    )
    assert any("result=revoked-keys-2-bindings-1" in line for line in rig.journal())


def test_the_suspension_time_query_binds_by_name(rig):
    """Python 3.14 refuses a sequence for numbered placeholders; 3.12 warns (tracker #4475)."""
    suspended(rig)
    with warnings.catch_warnings(), rig.flow.links.writing() as db:
        warnings.simplefilter("error", DeprecationWarning)
        assert rig.flow.links.revoke_overdue(db, uid(rig)) is None


def test_local_removal_revokes_for_good_and_a_restore_revives_nothing(rig):
    suspended(rig)
    uid = rig.people["alice"]["user"]["user_id"]

    rig.store.remove_user("alice")

    assert (
        rig.db.execute(
            "SELECT COUNT(*) FROM provider_suspensions WHERE user_id = ?", (uid,)
        ).fetchone()[0]
        == 0
    )
    assert rig.flow.links.link_for_user(uid) is None
    assert not rig.key_ok("alice")


def uid(rig, name="alice"):
    return rig.people[name]["user"]["user_id"]


def live(rig, name="alice") -> tuple[int, int]:
    """The person's unrevoked keys and bindings, whether refused now or not."""
    keys = rig.db.execute(
        "SELECT COUNT(*) FROM keys WHERE user_id = ? AND revoked IS NULL", (uid(rig, name),)
    ).fetchone()[0]
    bindings = rig.db.execute(
        "SELECT COUNT(*) FROM bindings WHERE user_id = ?", (uid(rig, name),)
    ).fetchone()[0]
    return keys, bindings


def lift(rig, monkeypatch, name="alice") -> int:
    """`sso lift-suspension <name> --admin root`, on the test's clock, with the right password."""
    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    parser = argparse.ArgumentParser()
    AccountsEnterpriseAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    args = parser.parse_args(["sso", "lift-suspension", name, "--admin", "root"])
    return AccountsEnterpriseLinkAdmin.do_lift_suspension(args, rig.state)


# The limit's states: how long after the refusal, whether the timer ran since, what comes back.
LIMIT = [
    (0, False, True),
    (30 * DAY - 1, False, True),
    (30 * DAY - 1, True, True),
    (30 * DAY, False, True),
    (30 * DAY, True, True),
    (30 * DAY + 1, False, False),
    (30 * DAY + 1, True, False),
    (400 * DAY, False, False),
]


def test_admin_lift_reports_the_credentials_left_by_an_advancing_clock(rig, monkeypatch, capsys):
    suspended(rig)
    deadline = rig.link("alice")["suspended"] + 30 * DAY
    readings = iter((deadline, deadline + 1))
    monkeypatch.setattr(rig.state, "clock", lambda: next(readings, deadline + 1))

    assert lift(rig, monkeypatch) == 0

    said = capsys.readouterr().out
    assert rig.link("alice")["suspended"] is None
    assert "Their keys and bindings work again." in said
    assert rig.key_ok("alice") and rig.binding_ok("alice")


@pytest.mark.parametrize(("after", "ticked", "back"), LIMIT)
def test_an_admins_lift_brings_back_only_what_the_limit_left(
    rig, monkeypatch, capsys, after, ticked, back
):
    suspended(rig)
    rig.clock.now = rig.link("alice")["suspended"] + after
    if ticked:
        rig.recheck.finish_suspensions(rig.clock.now)

    assert lift(rig, monkeypatch) == 0

    said = capsys.readouterr().out
    assert rig.link("alice")["suspended"] is None
    assert not rig.store.provider_suspended(uid(rig))
    assert (rig.key_ok("alice"), rig.binding_ok("alice")) == (back, back)
    assert (live(rig) != (0, 0)) is back
    assert ("were revoked" in said) is not back
    # The neighbours are nobody's business, and what is made afterwards is good.
    assert rig.key_ok("bob") and rig.binding_ok("bob")
    fresh = rig.store.mint_key("alice", "fresh")
    rig.recheck.finish_suspensions(rig.clock.now)
    assert rig.store.verify_key(fresh) is not None


@pytest.mark.parametrize(("after", "ticked", "back"), LIMIT)
def test_a_company_sign_in_brings_back_only_within_the_limit(rig, after, ticked, back):
    suspended(rig)
    rig.clock.now = rig.link("alice")["suspended"] + after
    if ticked:
        rig.recheck.finish_suspensions(rig.clock.now)
    if back:
        assert rig.flow.links.signed_in(ISSUER, "sub-alice")["username"] == "alice"
    else:
        with pytest.raises(EnterpriseError, match="suspended"):
            rig.flow.links.signed_in(ISSUER, "sub-alice")
        assert rig.store.provider_suspended(uid(rig))
    assert (rig.key_ok("alice"), rig.binding_ok("alice")) == (back, back)


@pytest.mark.parametrize(("after", "ticked", "back"), LIMIT)
@pytest.mark.parametrize("way", ["unlink", "link"])
def test_another_way_out_of_a_suspension_keeps_the_limit(rig, way, after, ticked, back):
    # A local admin still signs in with the password, so this person reaches both by themselves.
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name, "admin" if name == "alice" else "user")
    rig.provider.refused.add("sub-alice")
    rig.round()
    token, session_id = rig.store.open_session("alice", "ragon-web", "Browser")
    rig.clock.now = rig.link("alice")["suspended"] + after
    if ticked:
        rig.recheck.finish_suspensions(rig.clock.now)

    if way == "unlink":
        rig.flow.links.unlink(uid(rig))
    else:
        with rig.db:
            rig.db.execute("UPDATE enterprise_links SET review = 1 WHERE user_id = ?", (uid(rig),))
        request = {"user_id": uid(rig), "session_id": session_id}
        rig.flow.links.link(request, {"iss": ISSUER, "sub": "sub-alice"}, "")

    assert rig.store.refresh_token_valid(token)
    assert not rig.store.provider_suspended(uid(rig))
    assert (rig.key_ok("alice"), rig.binding_ok("alice")) == (back, back)


@pytest.mark.parametrize(
    ("removed", "restored", "back"), [(1, 29, 1), (1, 30, 1), (2, 31, 0), (31, 32, 0)]
)
def test_a_removal_and_a_restore_do_not_revive_an_overdue_binding(rig, removed, restored, back):
    suspended(rig)
    since = rig.link("alice")["suspended"]
    lifecycle = AccountLifecycle(rig.store, clock=rig.clock)
    rig.clock.now = since + removed * DAY
    lifecycle.remove("alice", "root")
    rig.clock.now = since + restored * DAY

    lifecycle.restore("alice", "root")

    assert live(rig) == (0, back)


def test_the_timer_does_not_revoke_what_a_lift_beside_it_gave_back(rig, monkeypatch):
    """The timer read the overdue person, an admin lifted, the person made a new key."""
    suspended(rig)
    rig.clock.now += 31 * DAY
    links = rig.recheck.links
    writing = links.writing
    fresh = []

    def lifted_first():
        monkeypatch.setattr(links, "writing", writing)
        assert lift(rig, monkeypatch) == 0
        fresh.append(rig.store.mint_key("alice", "fresh"))
        return writing()

    monkeypatch.setattr(links, "writing", lifted_first)
    rig.recheck.finish_suspensions(rig.clock.now)

    assert rig.store.verify_key(fresh[0]) is not None
    assert not rig.key_ok("alice")


# ----- unknown ------------------------------------------------------------------------------


UNKNOWNS = {
    "unreachable": ("fail", "provider-unreachable", "connect"),
    "tls": ("raise", "provider-tls", "connect"),
    "timeout": ("raise", "provider-timeout", "connect"),
    "5xx": ((503, {"error": "invalid_grant"}), "token-refused", "token-endpoint"),
    "429": ((429, {"error": "invalid_grant"}), "token-refused", "token-endpoint"),
    "invalid_client": ((401, {"error": "invalid_client"}), "invalid_client", "client-credential"),
    "unauthorized_client": (
        (400, {"error": "unauthorized_client"}),
        "unauthorized_client",
        "client-credential",
    ),
    "malformed": ("junk", "provider-answer", "answer"),
}


@pytest.mark.parametrize("name", sorted(UNKNOWNS))
def test_unknown_ends_nothing_and_names_the_failing_step(rig, name):
    for who in ("alice", "bob", "carol"):
        rig.person(who)
    how, code, step = UNKNOWNS[name]
    original = rig.provider.__class__.__call__
    if how == "fail":
        rig.provider.fail = "token"
    elif how == "raise":

        def failing(self, method, url, *rest):
            if url.endswith("/token"):
                raise EnterpriseError(code, "x")
            return original(self, method, url, *rest)

        rig.provider.__class__.__call__ = failing  # type: ignore[method-assign]
    elif how == "junk":

        def junk(self, method, url, *rest):
            if url.endswith("/token"):
                return 200, b"<html>not json"
            return original(self, method, url, *rest)

        rig.provider.__class__.__call__ = junk  # type: ignore[method-assign]
    else:
        rig.provider.forced = how
    try:
        summary = rig.round()
    finally:
        rig.provider.__class__.__call__ = original  # type: ignore[method-assign]

    assert (summary["unknown"], summary["no"], summary["ended"]) == (3, 0, 0)
    assert all(not ended(rig, who) for who in ("alice", "bob", "carol"))
    red = [line for line in rig.recheck.lines() if line["code"] == "recheck-failing"]
    assert red and red[0]["level"] == "red" and step in red[0]["text"] and code in red[0]["text"]
    assert any(f"result=unknown-{code}" in line for line in rig.journal())


def test_a_rotated_client_secret_is_unknown_not_a_no(rig):
    for who in ("alice", "bob", "carol"):
        rig.person(who)
    rig.provider.client_secret = "rotated-" + secrets.token_urlsafe(8)

    summary = rig.round()

    assert (summary["unknown"], summary["no"]) == (3, 0)
    assert "client-credential" in rig.recheck.lines()[0]["text"]


def test_our_own_configuration_errors_are_unknown(rig):
    rig.person("alice")
    rig.state.set_state("deny_key", "")
    rig.flow.links.db.execute("UPDATE enterprise_links SET refresh = 'not-sealed'")
    rig.flow.links.db.commit()

    summary = rig.round()

    assert (summary["unknown"], summary["no"]) == (1, 0)
    assert not ended(rig, "alice")


def test_an_answer_with_a_bad_id_token_is_unknown(rig):
    rig.person("alice")
    rig.provider.claim_changes = {"aud": "another-client"}

    summary = rig.round()

    assert (summary["unknown"], summary["no"]) == (1, 0)


def test_a_clean_round_takes_the_red_line_away(rig):
    rig.person("alice")
    rig.provider.fail = "token"
    rig.round()
    assert rig.recheck.lines()
    rig.provider.fail = ""

    rig.round()

    assert [line for line in rig.recheck.lines() if line["code"] == "recheck-failing"] == []


# ----- the mass-refusal guard ---------------------------------------------------------------


def crowd(rig, count=10):
    for index in range(count):
        rig.person(f"user{index:02d}")


def test_more_than_a_fifth_and_three_people_hold_the_round(rig):
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})

    summary = rig.round()

    assert (summary["no"], summary["held"], summary["ended"]) == (3, 3, 0)
    assert all(not ended(rig, f"user{i:02d}") for i in range(10))
    red = [line for line in rig.recheck.lines() if line["code"] == "guard-held"]
    assert red and red[0]["level"] == "red"
    assert any("guard-held-3-of-10" in line for line in rig.journal())


def test_the_guard_waits_for_the_whole_round(rig):
    crowd(rig, 10)
    rig.recheck.open_round(rig.clock.now)
    order = [
        row[0]
        for row in rig.db.execute("SELECT user_id FROM enterprise_recheck_round ORDER BY slot")
    ]
    names = {made["user"]["user_id"]: name for name, made in rig.people.items()}
    rig.provider.refused.update("sub-" + names[user_id] for user_id in order[-3:])
    rig.recheck.tick()  # the first slot: a yes
    assert (
        rig.db.execute(
            "SELECT COUNT(*) FROM enterprise_recheck_round WHERE done IS NOT NULL"
        ).fetchone()[0]
        == 1
    )

    rig.round()

    assert rig.recheck.held_users() and all(not ended(rig, f"user{i:02d}") for i in range(10))


def test_two_people_or_a_fifth_or_less_are_ended_at_once(rig):
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01"})

    summary = rig.round()

    assert (summary["no"], summary["held"], summary["ended"]) == (2, 0, 2)
    rig2 = rig
    assert ended(rig2, "user00") and ended(rig2, "user01")


def test_exactly_a_fifth_is_not_more_than_a_fifth(rig):
    crowd(rig, 15)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})

    summary = rig.round()

    assert (summary["held"], summary["ended"]) == (0, 3)


def test_confirm_ends_the_held_people(rig):
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})
    rig.round()

    assert rig.recheck.confirm() == 3

    assert all(ended(rig, f"user0{i}") for i in range(3))
    assert not ended(rig, "user05")
    assert [line for line in rig.recheck.lines() if line["code"] == "guard-held"] == []
    assert any("guard-confirmed-3" in line for line in rig.journal())


def test_release_ends_nobody_and_the_next_round_decides_again(rig):
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})
    rig.round()

    assert rig.recheck.release() == 3

    assert all(not ended(rig, f"user0{i}") for i in range(3))
    assert any("guard-released-3" in line for line in rig.journal())
    summary = rig.round()
    assert summary["held"] == 3 and rig.recheck.held_users()


def test_people_the_provider_takes_back_leave_the_held_list(rig):
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})
    rig.round()
    rig.provider.refused.clear()

    rig.round()

    assert rig.recheck.held_users() == []
    assert [line for line in rig.recheck.lines() if line["code"] == "guard-held"] == []


def test_a_new_no_joins_an_unanswered_hold(rig):
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})
    rig.round()
    rig.provider.refused.add("sub-user09")

    rig.round()

    assert len(rig.recheck.held_users()) == 4 and not ended(rig, "user09")


# ----- unchecked, off, the interval ---------------------------------------------------------


def test_links_without_a_token_are_unchecked_and_nothing_ends(rig):
    rig.person("alice", token=False)
    rig.person("bob")

    summary = rig.round()

    assert summary["links"] == 1
    amber = [line for line in rig.recheck.lines() if line["code"] == "unchecked"]
    assert amber and amber[0]["level"] == "amber" and "alice" in amber[0]["text"]
    assert not ended(rig, "alice")


def test_switching_off_needs_a_reason_and_leaves_a_permanent_amber_line(rig):
    rig.person("alice")
    with pytest.raises(EnterpriseError, match="reason"):
        rig.recheck.switch_off("  ")

    rig.recheck.switch_off("provider maintenance until friday")
    rig.provider.refused.add("sub-alice")
    rig.clock.now += 3 * DAY
    assert rig.recheck.tick() == {"checked": 0, "closed": 0}

    assert rig.provider.grants == [] and not ended(rig, "alice")
    amber = [line for line in rig.recheck.lines() if line["code"] == "recheck-off"]
    assert amber and amber[0]["level"] == "amber"
    assert any("result=off-provider_maintenance_until_friday" in line for line in rig.journal())
    rig.recheck.switch_on()
    assert [line for line in rig.recheck.lines() if line["code"] == "recheck-off"] == []


@pytest.mark.parametrize("hours", [0, 25, -1, True, "4"])
def test_the_interval_is_one_to_twenty_four_hours(rig, hours):
    with pytest.raises(EnterpriseError, match="interval"):
        rig.recheck.set_hours(hours)
    assert rig.recheck.hours() == 4


def test_the_interval_defaults_to_four_hours_and_can_change(rig):
    assert rig.recheck.hours() == 4
    rig.recheck.set_hours(1)
    assert rig.recheck.hours() == 1
    rig.recheck.set_hours(24)
    assert rig.recheck.hours() == 24


# ----- the schedule -------------------------------------------------------------------------


def test_slots_are_spread_evenly_over_the_interval(rig):
    crowd(rig, 8)
    rig.recheck.tick()

    slots = [
        row[0] for row in rig.db.execute("SELECT slot FROM enterprise_recheck_round ORDER BY slot")
    ]
    start = float(rig.state.state("recheck_round_start"))
    assert slots == [start + 4 * HOUR * i / 8 for i in range(8)]
    assert rig.provider.grants and len(rig.provider.grants) == 1  # only the first is due


def test_every_link_is_asked_once_per_interval_and_the_next_round_follows(rig):
    crowd(rig, 4)
    rig.round()
    first = len(rig.provider.grants)
    assert first == 4
    start = float(rig.state.state("recheck_round_start"))

    rig.clock.now = start + 4 * HOUR - 1
    rig.recheck.tick()
    assert len(rig.provider.grants) == first

    rig.clock.now = start + 4 * HOUR
    rig.round()
    assert len(rig.provider.grants) == 2 * first


def test_no_more_than_four_calls_run_at_once_and_none_waits_over_ten_seconds(rig):
    crowd(rig, 12)
    rig.provider.pause = 0.05
    rig.recheck.open_round(rig.clock.now, everyone_now=True)

    rig.recheck.tick()

    assert 1 < rig.provider.peak <= 4
    assert len(rig.provider.grants) == 12


def test_the_per_call_budget_is_ten_seconds():
    from dreamference.accounts import accounts_enterprise_recheck as module

    assert module.CALL_S == 10.0 and module.MAX_CONCURRENT == 4


def test_a_refusal_is_acted_on_within_one_interval_plus_sixty_seconds(rig):
    crowd(rig, 5)
    rig.round()
    start = float(rig.state.state("recheck_round_start"))
    last_yes = rig.link("user03")["checked"]
    rig.provider.refused.add("sub-user03")

    rig.clock.now = start + 4 * HOUR
    summary = rig.round()

    assert summary["ended"] == 1 and ended(rig, "user03")
    assert rig.clock.now - last_yes <= 4 * HOUR + 60


def test_a_no_checks_the_rest_of_the_round_at_once(rig):
    crowd(rig, 6)
    rig.recheck.open_round(rig.clock.now)
    first = rig.db.execute(
        "SELECT user_id FROM enterprise_recheck_round ORDER BY slot LIMIT 1"
    ).fetchone()[0]
    name = next(name for name, made in rig.people.items() if made["user"]["user_id"] == first)
    rig.provider.refused.add("sub-" + name)

    did = rig.recheck.tick()

    # one tick: the first slot said no, the other five were pulled forward, the round closed
    assert did == {"checked": 6, "closed": 1}
    assert rig.recheck.status()["last_round"]["links"] == 6


def test_the_schedule_survives_a_restart(rig):
    crowd(rig, 6)
    rig.recheck.tick()
    rig.clock.now += 3600
    rig.recheck.tick()
    done = rig.recheck.status()["open_round"]["done"]
    assert done >= 2

    rig.restart()

    assert rig.recheck.status()["open_round"]["done"] == done
    summary = rig.round()
    assert summary["links"] == 6 and summary["yes"] == 6
    assert len(rig.provider.grants) == 6  # nobody twice
    assert rig.link("user00")["checked"] is not None


def test_recheck_now_for_everyone_and_for_one(rig):
    crowd(rig, 4)
    rig.round()
    count = len(rig.provider.grants)

    rig.recheck.ask_now(rig.people["user01"]["user"]["user_id"])
    rig.recheck.tick()
    assert len(rig.provider.grants) == count + 1

    rig.recheck.ask_now(None)
    rig.recheck.tick()
    assert len(rig.provider.grants) == count + 1 + 4


def test_recheck_now_for_one_ends_a_refused_person_at_once(rig):
    crowd(rig, 4)
    rig.round()
    rig.provider.refused.add("sub-user01")

    rig.recheck.ask_now(rig.people["user01"]["user"]["user_id"])
    rig.recheck.tick()

    assert ended(rig, "user01") and not ended(rig, "user02")


# ----- the journal never holds a token ------------------------------------------------------


def test_the_journal_and_the_state_hold_no_token_and_no_payload(rig):
    crowd(rig, 5)
    rig.provider.refused.add("sub-user00")
    rig.round()
    rig.provider.fail = "token"
    rig.round()

    text = " ".join(rig.audit) + " ".join(rig.logs) + json.dumps(rig.recheck.status())
    for token in (*rig.provider.owners, rig.secret, rig.people["user00"]["key"]):
        assert token not in text
    assert "provider-access" not in text and "eyJ" not in text


# ----- enforcement where keys and bindings are checked --------------------------------------


def test_the_secondary_honours_a_suspension_within_sixty_seconds(rig):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    headers = {"authorization": "Bearer " + rig.people["alice"]["key"]}

    def primary(method, url, sent, body):
        status, _headers, document = rig.oauth.handle(method, url.split("8000", 1)[1], sent, body)
        return status, document

    seconds = [1000.0]
    secondary = AccountsSecondary(
        "https://10.0.0.1:8000", transport=primary, clock=lambda: seconds[0]
    )
    assert secondary.live_check(headers)[0] == 200

    rig.provider.refused.add("sub-alice")
    rig.round()
    seconds[0] += 59
    assert secondary.live_check(headers)[0] == 200  # inside the cache: at most 60 s stale
    seconds[0] += 2
    assert secondary.live_check(headers)[0] == 401


def test_the_primary_refuses_a_suspended_key_at_every_route(rig):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    rig.provider.refused.add("sub-alice")
    rig.round()
    alice = rig.people["alice"]

    for credential in (alice["key"], alice["binding"]["key"]):
        status, _headers, _body = rig.oauth.handle(
            "GET", "/ragon/v1/users/me", {"authorization": f"Bearer {credential}"}, b""
        )
        assert status == 401
    assert (
        rig.oauth.bindings.verified(alice["binding"]["key"], alice["user"]["user_id"], "user")
        is False
    )


# ----- the command line ---------------------------------------------------------------------


def command(rig, *words, stdin: str = "", monkeypatch=None) -> tuple[int, str]:
    parser = argparse.ArgumentParser()
    node = parser.add_subparsers(dest="c").add_parser("node").add_subparsers(dest="n")
    AccountsEnterpriseAdmin.add_parser(node)
    args = parser.parse_args(["node", "sso", *words])
    out = io.StringIO()
    import sys

    old = sys.stdout, sys.stdin
    sys.stdout, sys.stdin = out, io.StringIO(stdin)
    try:
        status = AccountsEnterpriseAdmin.run(args, rig.store)
    finally:
        sys.stdout, sys.stdin = old
    return status, out.getvalue()


def test_the_commands_status_now_interval_confirm_release_off_and_on(rig, monkeypatch):
    monkeypatch.setattr(
        "dreamference.node.node_settings.NodeSettings.pinned_primary", staticmethod(lambda: None)
    )
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})
    rig.round()
    admin = "--admin", "root"

    status, text = command(rig, "recheck", "status")
    assert status == 0 and "every 4 h" in text and "confirm the endings" in text

    assert command(rig, "recheck", "interval", "2", *admin)[0] == 1  # no password given
    assert command(rig, "recheck", "interval", "2", *admin, stdin=PASSWORD + "\n")[0] == 0
    assert rig.recheck.hours() == 2
    assert command(rig, "recheck", "interval", "30", *admin, stdin=PASSWORD + "\n")[0] == 1

    status, text = command(rig, "recheck", "now", "user05")
    assert status == 0 and "checked now" in text
    assert command(rig, "recheck", "now")[0] == 1
    assert command(rig, "recheck", "now", "--all")[0] == 0
    assert command(rig, "recheck", "now", "ghost")[0] == 1

    assert command(rig, "recheck", "release", *admin, stdin=PASSWORD + "\n")[0] == 0
    assert rig.recheck.held_users() == []
    rig.round()
    status, text = command(rig, "recheck", "confirm", *admin, stdin=PASSWORD + "\n")
    assert status == 0 and "3 people ended" in text and ended(rig, "user00")

    assert command(rig, "recheck", "off", "--reason", "x", *admin, stdin="wrong\n")[0] == 1
    assert rig.recheck.off_reason() == ""
    assert (
        command(rig, "recheck", "off", "--reason", "audit", *admin, stdin=PASSWORD + "\n")[0] == 0
    )
    assert "OFF (audit)" in command(rig, "recheck", "status")[1]
    assert command(rig, "recheck", "on", *admin, stdin=PASSWORD + "\n")[0] == 0
    assert rig.recheck.off_reason() == ""


def test_a_link_store_without_links_has_nothing_to_do(rig):
    assert rig.recheck.tick() == {"checked": 0, "closed": 0}
    assert rig.recheck.status()["open_round"] == {"links": 0, "done": 0}
    assert isinstance(AccountsStore, type) and isinstance(AccountsEnterpriseLinks, type)


# ----- the optional assignment claim --------------------------------------------------------


@pytest.mark.parametrize(
    ("claims", "found"),
    [
        ({"roles": ["assigned", "x"]}, True),
        ({"roles": ["x"]}, False),
        ({"roles": "assigned"}, True),
        ({"realm_access": {"roles": ["assigned"]}}, True),
        ({"realm_access": {"roles": []}}, False),
        ({"realm_access": "assigned"}, False),
        ({}, False),
        ({"roles": [["assigned"]]}, False),
    ],
)
def test_the_claim_is_found_by_name_or_dotted_path(claims, found):
    name = "realm_access.roles" if "realm_access" in claims else "roles"
    assert EnterpriseAssignment.carries(claims, name, "assigned") is found


def test_without_the_setting_nothing_is_asked_of_the_provider(rig):
    rig.person("alice")

    rig.round()

    assert rig.link("alice")["check_result"] == "yes"
    assert rig.recheck.assignment.setting() is None


def test_a_missing_claim_is_a_no_and_a_present_one_a_yes(rig):
    for name in ("alice", "bob", "carol", "dave", "erin", "fay"):
        rig.person(name)
    rig.recheck.assignment.configure("roles", "assigned")
    for name in ("alice", "bob", "carol", "dave", "erin"):
        rig.provider.claims_by_sub["sub-" + name] = {"roles": ["assigned"]}

    summary = rig.round()

    assert (summary["yes"], summary["no"], summary["ended"]) == (5, 1, 1)
    assert ended(rig, "fay") and not ended(rig, "alice")
    assert any("result=no-unassigned" in line for line in rig.journal())


def test_userinfo_may_carry_the_claim_when_the_id_token_does_not(rig):
    for name in ("alice", "bob", "carol", "dave"):
        rig.person(name)
    rig.recheck.assignment.configure("roles", "assigned")
    rig.provider.userinfo_extra["Bearer-any"] = {}
    original = rig.provider.refresh

    def refresh(token):
        status, answer = original(token)
        if status == 200:
            rig.provider.userinfo_extra["Bearer " + answer["access_token"]] = {
                "roles": ["assigned"]
            }
        return status, answer

    rig.provider.refresh = refresh

    summary = rig.round()

    assert (summary["yes"], summary["no"]) == (4, 0)
    assert any(call[1].endswith("/userinfo") for call in rig.provider.calls)


def test_a_userinfo_failure_while_checking_the_claim_is_unknown(rig):
    rig.person("alice")
    rig.recheck.assignment.configure("roles", "assigned")
    rig.provider.fail = "userinfo"

    summary = rig.round()

    assert (summary["unknown"], summary["no"]) == (1, 0)
    assert not ended(rig, "alice")


@pytest.mark.parametrize(
    "trouble",
    [
        (503, {"error": "temporarily_unavailable"}),
        (500, {"error": "server_error"}),
        (429, {"error": "rate_limit_exceeded"}),
        (401, {"error": "invalid_token"}),
        (200, {"roles": []}),
        (200, {"sub": "someone-else", "roles": ["assigned"]}),
    ],
)
def test_userinfo_trouble_while_checking_the_claim_is_unknown_never_a_no(rig, trouble):
    rig.person("alice")
    rig.recheck.assignment.configure("roles", "assigned")
    rig.provider.userinfo_trouble = trouble

    summary = rig.round()

    assert (summary["unknown"], summary["no"]) == (1, 0)
    assert rig.link("alice")["check_result"] == "unknown"
    assert not ended(rig, "alice")


def test_no_access_token_for_userinfo_is_unknown_never_a_no(rig):
    rig.person("alice")
    rig.recheck.assignment.configure("roles", "assigned")
    original = rig.provider.refresh

    def refresh(token):
        status, answer = original(token)
        answer.pop("access_token", None)
        return status, answer

    rig.provider.refresh = refresh

    summary = rig.round()

    assert (summary["unknown"], summary["no"]) == (1, 0)
    assert not ended(rig, "alice")


def test_a_recovered_hold_does_not_hold_one_genuine_leaver(rig):
    crowd(rig, 10)
    rig.provider.refused.update({"sub-user00", "sub-user01", "sub-user02"})
    rig.round()
    assert len(rig.recheck.held_users()) == 3
    rig.provider.refused.clear()
    rig.provider.refused.add("sub-user05")
    rig.clock.now += 5 * 3600

    summary = rig.round()

    assert (summary["no"], summary["held"], summary["ended"]) == (1, 0, 1)
    assert ended(rig, "user05") and not ended(rig, "user00")
    assert rig.recheck.held_users() == []


def test_a_misconfigured_claim_ends_nobody_the_guard_holds_the_round(rig):
    crowd(rig, 10)
    rig.recheck.assignment.configure("roles", "typo-role")

    summary = rig.round()

    assert (summary["no"], summary["held"], summary["ended"]) == (10, 10, 0)


def test_sign_in_is_refused_without_the_claim_and_the_test_shows_it(rig):
    rig.recheck.assignment.configure("roles", "assigned")

    shown = rig.finish(rig.start())  # a configuration test shows, and does not refuse
    assert shown["ok"] and shown["identity"]["assignment"] == "missing"

    answer = rig.finish(rig.start("signin"))
    assert (answer["ok"], answer["reason"]) == (False, "unassigned")

    rig.provider.claim_changes = {"roles": ["assigned"]}
    assert rig.finish(rig.start())["identity"]["assignment"] == "present"
    assert rig.finish(rig.start("signin"))["reason"] == "first-sign-in"

    rig.recheck.assignment.clear()
    assert rig.finish(rig.start())["identity"]["assignment"] == "off"


def test_the_assignment_commands_take_the_second_step(rig, monkeypatch):
    monkeypatch.setattr(
        "dreamference.node.node_settings.NodeSettings.pinned_primary", staticmethod(lambda: None)
    )
    admin = "--admin", "root"

    assert command(rig, "assignment", "set", "roles", "assigned", *admin, stdin="wrong\n")[0] == 1
    assert rig.recheck.assignment.setting() is None
    assert (
        command(rig, "assignment", "set", "roles", "assigned", *admin, stdin=PASSWORD + "\n")[0]
        == 0
    )
    assert rig.recheck.assignment.setting() == ("roles", "assigned")
    assert "roles must carry assigned" in command(rig, "assignment", "status")[1]
    assert command(rig, "assignment", "off", *admin, stdin=PASSWORD + "\n")[0] == 0
    assert "off" in command(rig, "assignment", "status")[1]
    assert command(rig, "assignment", "set", "roles", " ", *admin, stdin=PASSWORD + "\n")[0] == 1
