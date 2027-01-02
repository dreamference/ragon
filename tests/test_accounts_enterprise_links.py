"""Company sign-in, lane 2a (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §4.1, §4.3): links.

The same in-process provider and deterministic clock as lane 1's tests; passwords are made per run.
"""

import argparse
import io
import json
import secrets
import threading

import pytest
from enterprise_fake_provider import CLIENT_ID, ISSUER
from test_accounts_enterprise import (
    ANSWER_S,
    Node,
    _callback_fields,
    _hold_provider_response,
    _post_accounts,
)
from test_accounts_store import blank_password

from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_limiter import EnterpriseLimiter
from dreamference.accounts.accounts_enterprise_link_identity import EnterpriseLinkIdentity
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_secret_box import SECRET_KEY_FILE
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_forgejo_client import AccountsForgejoClient
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.lifecycle import AccountLifecycle

SUBJECT = "subject-0001"
PASSWORD = "local-" + secrets.token_urlsafe(18)
METHODS = "/ragon/v1/users/me/sign-in-methods"


class Primary(Node):
    """Lane 1's node with the links answering, and one local admin."""

    def __init__(self, path) -> None:
        super().__init__(path)
        self.pass_test()
        self.admin = self.store.create_user("root", PASSWORD)

    def restart(self) -> None:
        super().restart()
        self.flow.identity = EnterpriseLinkIdentity(self.flow.links)

    def sign_in(self) -> tuple[dict, dict]:
        """One browser round trip: the started transaction and the callback's answer."""
        started = self.start("signin")
        return started, self.finish(started)

    def choose(self, started: dict, username: str = "") -> tuple[int, dict]:
        return self.post("first", handle=started["handle"], username=username)

    def first(self, username: str = "dana") -> dict:
        started, answer = self.sign_in()
        assert answer["reason"] == "first-sign-in", answer
        status, tokens = self.choose(started, username)
        assert status == 200, tokens
        return tokens

    def user_id(self, tokens: dict) -> str:
        return self.oauth.signer.verify(tokens["access_token"])["sub"]

    def session(self, name: str, password: str = PASSWORD) -> dict:
        status, _headers, tokens = self.oauth.token(
            {"content-type": "application/json"},
            json.dumps(
                {
                    "grant_type": "password",
                    "username": name,
                    "password": password,
                    "client_id": "ragon",
                }
            ).encode(),
        )
        assert status == 200, tokens
        return tokens

    def call(
        self, method: str, path: str, tokens: dict, *, peer: str = "192.0.2.7", **fields
    ) -> tuple[int, dict]:
        status, _headers, answer = self.oauth.handle(
            method,
            path,
            {
                "content-type": "application/json",
                "authorization": "Bearer " + tokens["access_token"],
                "x-ragon-peer": peer,
            },
            json.dumps(fields).encode() if fields else b"",
        )
        return status, answer

    def start_link(self, tokens: dict, password: str = PASSWORD) -> tuple[int, dict]:
        return self.call(
            "POST", "/internal/enterprise/start", tokens, purpose="link", password=password
        )

    def linking(self, started: dict, **claims) -> dict:
        self.provider.claim_changes = {"auth_time": int(self.clock()), **claims}
        answer = self.finish(started)
        self.provider.claim_changes = {}
        return answer

    def linked_user(self, name: str = "alice") -> tuple[dict, dict]:
        user = self.store.create_user(name, PASSWORD)
        tokens = self.session(name)
        status, started = self.start_link(tokens)
        assert status == 200, started
        assert self.linking(started)["ok"]
        return user, tokens

    def people(self) -> list[str]:
        return [user["username"] for user in self.store.list_users()]


@pytest.fixture
def primary(tmp_path):
    return Primary(tmp_path / "accounts.db")


# ----- first sign-in ------------------------------------------------------------------------


def test_the_first_sign_in_makes_one_regular_user_and_later_ones_keep_the_id(primary):
    started, answer = primary.sign_in()
    assert answer["return_to"] == "/signin?company=new"
    assert answer["max_age"] == 300
    assert primary.people() == ["root"]

    status, shown = primary.choose(started)
    assert (status, shown["suggested"]) == (200, "user")

    status, tokens = primary.choose(started, "dana")
    assert status == 200, tokens
    user = primary.store.user_by_name("dana")
    assert user["role"] == "user"
    assert primary.user_id(tokens) == user["user_id"]
    assert "user=dana event=oidc-jit client=web result=ok" in primary.audit

    # the provider renames the person: still the same account
    primary.provider.claim_changes = {"preferred_username": "new.name", "email": "x@y.test"}
    again, answer = primary.sign_in()
    assert answer["reason"] == "ok", answer
    status, tokens = primary.post("handoff", handle=again["handle"])
    assert primary.user_id(tokens) == user["user_id"]
    assert primary.people() == ["dana", "root"]
    assert primary.flow.links.link_of(ISSUER, SUBJECT)["refresh"]


@pytest.mark.parametrize("username", ["", "dana"], ids=["preview", "submit"])
@pytest.mark.parametrize(
    "new_client", [CLIENT_ID, "replacement-client"], ids=["revision", "client"]
)
def test_pending_first_sign_in_requires_the_active_registration(primary, username, new_client):
    started, answer = primary.sign_in()
    assert answer["reason"] == "first-sign-in"
    staged = primary.state.edit(client_id=new_client)
    assert primary.state.activate(staged)
    primary.restart()

    status, refusal = primary.choose(started, username)

    assert (status, refusal.get("error")) == (400, "changed")
    assert primary.people() == ["root"]
    assert primary.flow.links.link_of(ISSUER, SUBJECT) is None


def test_pre_upgrade_pending_first_sign_in_requires_fresh_approval(primary):
    started, answer = primary.sign_in()
    assert answer["reason"] == "first-sign-in"
    pending = primary.flow.links.pending(started["handle"])
    legacy = {key: pending[key] for key in ("iss", "sub", "refresh", "return_to")}
    with primary.state.db as db:
        db.execute(
            "UPDATE enterprise_pending SET identity = ? WHERE handle_hash = ?",
            (json.dumps(legacy), primary.state.digest(started["handle"])),
        )
    primary.restart()

    status, refusal = primary.choose(started, "dana")

    assert (status, refusal.get("error")) == (400, "changed")
    assert primary.people() == ["root"]


@pytest.mark.parametrize(
    ("client_id", "review"), [("older-client", 0), (CLIENT_ID, 1)], ids=["client", "review"]
)
def test_pending_first_sign_in_respects_the_link_created_while_waiting(primary, client_id, review):
    waiting, answer = primary.sign_in()
    assert answer["reason"] == "first-sign-in"
    primary.first()
    with primary.state.db as db:
        db.execute(
            "UPDATE enterprise_links SET client_id = ?, review = ? WHERE iss = ? AND sub = ?",
            (client_id, review, ISSUER, SUBJECT),
        )

    status, refusal = primary.choose(waiting, "other")

    assert (status, refusal.get("error")) == (400, "changed")
    assert primary.people() == ["dana", "root"]


def test_two_pending_first_sign_ins_of_one_person_give_one_account(primary):
    one, _ = primary.sign_in()
    two, _ = primary.sign_in()

    first = primary.choose(one, "dana")[1]
    second = primary.choose(two, "other")[1]

    assert primary.user_id(first) == primary.user_id(second)
    assert primary.people() == ["dana", "root"]
    assert primary.choose(one, "third")[0] == 400


def test_simultaneous_first_sign_ins_over_two_connections_give_one_account(primary):
    handles = []
    for _ in range(2):
        handles.append(primary.sign_in()[0]["handle"])
    barrier = threading.Barrier(2)
    made: list[str] = []

    def finish(handle: str, name: str) -> None:
        store = AccountsStore(primary.path, "primary", audit_sink=lambda _line: None)
        state = AccountsEnterpriseStore(store, primary.clock)
        links = AccountsEnterpriseLinks(state)
        barrier.wait()
        made.append(links.create_linked(handle, name)[0]["user_id"])

    threads = [
        threading.Thread(target=finish, args=(handle, name))
        for handle, name in zip(handles, ("dana", "dana2"), strict=True)
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()

    assert len(made) == 2 and made[0] == made[1]
    assert len(primary.people()) == 2


def test_another_issuer_with_the_same_subject_is_another_identity(primary):
    primary.first()
    links = primary.flow.links
    assert links.link_of("https://other.test/realms/x", SUBJECT) is None
    assert links.link_of(ISSUER.upper(), SUBJECT) is None
    assert links.link_of(ISSUER, SUBJECT.upper()) is None


def test_a_name_collision_is_offered_linking_and_makes_nothing(primary):
    primary.store.create_user("Dana", PASSWORD)
    started, _ = primary.sign_in()

    status, refusal = primary.choose(started, "dana")

    assert (status, refusal["error"]) == (409, "name-taken")
    assert "Sign-in methods" in refusal["error_description"]
    assert primary.flow.links.link_of(ISSUER, SUBJECT) is None
    assert any("event=oidc-collision" in line for line in primary.audit)
    assert primary.choose(started, "dana.k")[0] == 200


def test_a_work_account_never_makes_the_first_admin(tmp_path):
    node = Primary(tmp_path / "accounts.db")
    node.store.db.execute("DELETE FROM people")
    node.store.db.commit()

    _, answer = node.sign_in()

    assert answer["reason"] == "no-admin"
    assert node.store.list_users() == []


def test_a_company_account_has_no_password_at_all_not_the_empty_one(primary):
    tokens = primary.first()

    assert primary.store.verify_password("dana", "") is None
    assert primary.store.password_state("dana", "") == "none"
    assert not primary.oauth.step_up.has_password("dana")

    def change(peer: str, current: str) -> tuple[int, str]:
        status, answer = primary.call(
            "POST", "/ragon/v1/users/me/password", tokens, peer=peer, current=current, new=PASSWORD
        )
        return status, answer["error"]["code"]

    assert change("127.0.0.1", "") == (403, "no_password")
    assert change("192.0.2.7", PASSWORD) == (403, "no_password")
    # From elsewhere an empty password is refused alike for every account (#7303).
    assert change("192.0.2.7", "") == (403, "invalid_password")
    for refused in (
        lambda: primary.store.set_password("dana", PASSWORD),
        lambda: primary.store.reset_password("dana"),
        lambda: primary.store.set_role("dana", "admin"),
    ):
        with pytest.raises(AccountsError, match="temp-password"):
            refused()
    exported = AccountsStore(primary.path.parent / "copy.db", "primary", audit_sink=lambda _l: None)
    exported.import_json(primary.store.export_json())
    assert exported.password_state("dana", "") == "none"
    assert exported.user_by_name("dana")["user_id"] == primary.user_id(tokens)


def test_signal_pairing_preserves_the_company_only_session_exception(primary):
    tokens = primary.first()
    path = "/ragon/v1/bindings"

    status, answer = primary.call("POST", path, tokens, chat_kind="signal")
    assert status == 200 and answer["code"]

    user_id = primary.user_id(tokens)
    assert primary.store.revoke_sessions(user_id) >= 1
    assert primary.call("POST", path, tokens, chat_kind="signal")[0] == 401


def test_signal_pairing_requires_the_password_when_both_sign_in_methods_exist(primary):
    _, tokens = primary.linked_user()
    status, answer = primary.call("POST", "/ragon/v1/bindings", tokens, chat_kind="signal")
    assert status == 400
    assert answer["error"]["code"] == "password_required"


# ----- linking ------------------------------------------------------------------------------


def test_linking_takes_the_password_and_a_fresh_provider_login(primary):
    user = primary.store.create_user("alice", PASSWORD)
    tokens = primary.session("alice")

    status, refusal = primary.start_link(tokens, "not the password")
    assert (status, refusal["error"]) == (403, "wrong-password")
    status, started = primary.start_link(tokens)
    assert status == 200, started
    assert "max_age=0" in started["authorization_url"]
    answer = primary.linking(started)

    assert answer["ok"], answer
    assert primary.flow.links.link_of(ISSUER, SUBJECT)["user_id"] == user["user_id"]
    assert "user=alice event=oidc-link client=web result=ok" in primary.audit
    again, answer = primary.sign_in()
    assert primary.user_id(primary.post("handoff", handle=again["handle"])[1]) == user["user_id"]
    status, methods = primary.call("GET", METHODS, tokens)
    assert methods["company"]["subject"] == "su…01"
    assert methods["password"]


@pytest.mark.parametrize(
    ("auth_time", "reason"),
    [(None, "no-auth-time"), ("now", "no-auth-time"), (-61, "stale-login"), (3600, "stale-login")],
)
def test_linking_refuses_without_a_fresh_provider_login(primary, auth_time, reason):
    primary.store.create_user("alice", PASSWORD)
    _, started = primary.start_link(primary.session("alice"))
    value = int(primary.clock()) + auth_time if isinstance(auth_time, int) else auth_time

    answer = primary.linking(started, auth_time=value)

    assert answer["reason"] == reason, answer
    assert primary.flow.links.links() == []


def test_the_clock_tolerance_of_auth_time_is_sixty_seconds(primary):
    primary.store.create_user("alice", PASSWORD)
    _, started = primary.start_link(primary.session("alice"))

    assert primary.linking(started, auth_time=int(primary.clock()) - 59)["ok"]


def test_linking_needs_a_session_that_is_still_alive(primary):
    user = primary.store.create_user("alice", PASSWORD)
    _, started = primary.start_link(primary.session("alice"))
    primary.store.revoke_sessions(user["user_id"])

    assert primary.linking(started)["reason"] == "session-ended"


def test_a_subject_linked_elsewhere_and_a_second_link_are_refused(primary):
    primary.linked_user("alice")
    primary.store.create_user("bob", PASSWORD)

    _, started = primary.start_link(primary.session("bob"))
    assert primary.linking(started)["reason"] == "linked-elsewhere"
    _, refusal = primary.start_link(primary.session("alice"))
    assert refusal["error"] == "already-linked"


def test_an_empty_password_cannot_link_until_an_admin_sets_a_temporary_one(
    primary, monkeypatch, capsys
):
    primary.state.set_state("mode", "off")
    primary.store.create_user("eve", PASSWORD)
    tokens = primary.session("eve")
    blank_password(primary.store, "eve")
    primary.state.set_state("mode", "optional")
    status, refusal = primary.start_link(tokens, "")
    assert (status, refusal["error"]) == (403, "no-password")

    monkeypatch.setattr("sys.stdin", io.StringIO("wrong\n"))
    assert run(primary, "temp-password", "eve", "--admin", "root") == 1
    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    assert run(primary, "temp-password", "eve", "--admin", "root") == 0
    assert "(shown once): " in capsys.readouterr().out

    assert primary.store.user_by_name("eve")["must_change"]
    assert "user=eve event=temp-password client=admin:root result=ok" in primary.audit
    primary.store.set_password("eve", PASSWORD)
    status, started = primary.start_link(primary.session("eve"))
    assert status == 200, started
    assert primary.linking(started)["ok"]


# ----- unlink, removal, deny ------------------------------------------------------------------


def test_unlink_ends_company_sessions_only_and_keeps_no_deny_record(primary):
    user, local = primary.linked_user()
    started, _ = primary.sign_in()
    company = primary.post("handoff", handle=started["handle"])[1]

    status, _ = primary.call("DELETE", METHODS, local, password="wrong")
    assert status == 403
    status, answer = primary.call("DELETE", METHODS, local, password=PASSWORD)

    assert (status, answer) == (200, {"unlinked": True, "sessions_ended": 1})
    assert not primary.store.refresh_token_valid(company["refresh_token"])
    assert primary.store.refresh_token_valid(local["refresh_token"])
    assert primary.flow.links.link_for_user(user["user_id"]) is None
    assert primary.flow.links.deny_records() == []
    assert "user=alice event=oidc-unlink client=web result=ok" in primary.audit


def test_unlink_ends_a_company_session_after_its_refresh_token_rotated(primary):
    # HOOK ent-auth-l2: the note keys on the tokens rowid, which rotation keeps.
    _, local = primary.linked_user()
    started, _ = primary.sign_in()
    company = primary.post("handoff", handle=started["handle"])[1]
    token = company["refresh_token"]
    for _ in range(3):  # legacy offer, the offer redeemed (strict), one strict rotation
        status, _, answer = primary.oauth.handle(
            "POST",
            "/oauth/token",
            {"content-type": "application/json"},
            json.dumps({"grant_type": "refresh_token", "refresh_token": token}).encode(),
        )
        assert status == 200
        token = answer["refresh_token"]

    status, answer = primary.call("DELETE", METHODS, local, password=PASSWORD)

    assert (status, answer) == (200, {"unlinked": True, "sessions_ended": 1})
    assert not primary.store.refresh_token_valid(token)
    assert primary.store.refresh_token_valid(local["refresh_token"])


def test_an_unlink_while_the_provider_answers_opens_no_session(primary, monkeypatch):
    user, local = primary.linked_user()
    fields = _callback_fields(primary)
    with _hold_provider_response(primary, monkeypatch, fields) as blocked:
        port, release, callback, _clients = blocked
        status, answer = primary.call("DELETE", METHODS, local, password=PASSWORD)
        assert (status, answer["unlinked"]) == (200, True)
        assert not callback.done()
        release.set()
        # The company identity is nobody's now: it may choose a new name, and is not this person.
        assert callback.result(timeout=ANSWER_S)[1]["reason"] == "first-sign-in"
        handoff = _post_accounts(port, "/internal/enterprise/handoff", {"handle": fields["handle"]})
        assert handoff[0] == 400
    assert primary.store.refresh_token_valid(local["refresh_token"])
    assert sorted(primary.people()) == ["alice", "root"] and user["username"] == "alice"


def test_a_company_only_account_cannot_unlink(primary):
    tokens = primary.first()

    status, refusal = primary.call("DELETE", METHODS, tokens, password="")

    assert (status, refusal["error"]["code"]) == (403, "no-password")
    assert primary.flow.links.links()


@pytest.mark.parametrize("how", ["remove_user", "lifecycle"])
def test_a_removed_person_is_denied_until_an_admin_clears_it(primary, monkeypatch, how):
    tokens = primary.first()
    if how == "lifecycle":
        AccountLifecycle(primary.store).remove("dana", "root")
    else:
        primary.store.remove_user("dana")

    assert not primary.store.refresh_token_valid(tokens["refresh_token"])
    assert primary.flow.links.links() == []
    assert primary.sign_in()[1]["reason"] == "denied"
    if how == "lifecycle":
        AccountLifecycle(primary.store).restore("dana", "root")
        assert primary.flow.links.links() == []
        assert primary.sign_in()[1]["reason"] == "denied"
    dump = " ".join(
        str(tuple(row)) for row in primary.store.db.execute("SELECT * FROM enterprise_deny")
    )
    assert SUBJECT not in dump

    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    assert run(primary, "clear-deny", "dana", "--admin", "root") == 0
    # A restored account takes its identity back by linking; no second account is offered.
    expected = "denied" if how == "lifecycle" else "first-sign-in"
    assert primary.sign_in()[1]["reason"] == expected


def test_a_restored_account_links_back_only_after_the_audited_clear(primary, monkeypatch):
    user_id = primary.user_id(primary.first())
    AccountLifecycle(primary.store).remove("dana", "root")
    AccountLifecycle(primary.store).restore("dana", "root")
    primary.store.reset_password("dana", first=True)
    primary.store.set_password("dana", PASSWORD)

    _, refused = primary.start_link(primary.session("dana"))
    assert primary.linking(refused)["reason"] == "denied"
    assert primary.flow.links.deny_records()
    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    assert run(primary, "clear-deny", "dana", "--admin", "root") == 0
    assert "user=dana event=oidc-deny-clear client=admin:root result=ok" in primary.audit

    assert primary.sign_in()[1]["reason"] == "denied"
    primary.store.create_user("mallory", PASSWORD)
    _, other = primary.start_link(primary.session("mallory"))
    assert primary.linking(other)["reason"] == "denied"
    _, started = primary.start_link(primary.session("dana"))
    assert primary.linking(started)["ok"]

    assert primary.flow.links.link_of(ISSUER, SUBJECT)["user_id"] == user_id
    assert primary.flow.links.deny_records() == []


@pytest.mark.parametrize("with_key", [True, False])
def test_a_restored_account_directory_keeps_ids_and_a_lost_key_fails_closed(tmp_path, with_key):
    primary = Primary(tmp_path / "old" / "accounts.db")
    user_id = primary.user_id(primary.first())
    primary.flow.links.check_key()
    primary.store.db.execute(
        "INSERT INTO enterprise_deny VALUES (?, 'u', 'gone', 0, 0)",
        (primary.flow.links.deny_digest(ISSUER, "a-removed-subject"),),
    )
    primary.store.db.commit()
    link = primary.flow.links.link_of(ISSUER, SUBJECT)
    new = tmp_path / "new"
    new.mkdir()
    for file in (tmp_path / "old").iterdir():
        if with_key or file.name != SECRET_KEY_FILE:
            (new / file.name).write_bytes(file.read_bytes())
    store = AccountsStore(new / "accounts.db", "primary", audit_sink=lambda _line: None)
    links = AccountsEnterpriseLinks(AccountsEnterpriseStore(store, primary.clock))

    if with_key:
        assert links.signed_in(ISSUER, SUBJECT)["user_id"] == user_id
        assert links.open_refresh(link).startswith("provider-refresh-")
        assert links.denied(ISSUER, "a-removed-subject")
    else:
        with pytest.raises(EnterpriseError, match="secret key changed"):
            links.signed_in(ISSUER, SUBJECT)


def test_a_first_sign_in_keeps_where_the_browser_was_going_and_is_limited(primary):
    started = primary.post("start", purpose="signin", return_to="/device?company=1")[1]
    primary.finish(started)
    assert primary.choose(started)[1]["return_to"] == "/device?company=1"

    primary.flow.limiter = Refusing()

    assert primary.choose(started, "dana")[0] == 429
    assert primary.people() == ["root"]


class Refusing(EnterpriseLimiter):
    def admit(self, point: str, source: str) -> int:
        return 30


def test_a_service_account_is_never_signed_in_to(primary):
    primary.first()
    primary.store.db.execute("UPDATE people SET service = 1 WHERE username = 'dana'")
    primary.store.db.commit()

    assert primary.sign_in()[1]["reason"] == "service-account"


def test_a_suspension_lifts_on_a_company_sign_in_within_thirty_days(primary):
    tokens = primary.first()
    links = primary.flow.links
    links.suspend(primary.user_id(tokens))

    primary.clock.now += 29 * 86400
    assert primary.sign_in()[1]["reason"] == "ok"
    assert links.link_of(ISSUER, SUBJECT)["suspended"] is None

    links.suspend(primary.user_id(tokens))
    primary.clock.now += 31 * 86400
    assert primary.sign_in()[1]["reason"] == "suspended"


def another_client(primary) -> None:
    """The links now predate the active client registration."""
    primary.state.db.execute("UPDATE enterprise_links SET client_id = 'an-older-client'")
    primary.state.db.commit()


def test_a_changed_client_never_reinterprets_a_link_silently(primary):
    primary.first()
    another_client(primary)

    for _ in range(2):
        assert primary.sign_in()[1]["reason"] == "link-review"
    link = primary.flow.links.links()[0]
    assert (link["review"], link["client_id"]) == (1, "an-older-client")


def test_an_admin_approves_a_reviewed_link_with_the_second_step(primary, monkeypatch):
    primary.first()
    another_client(primary)
    assert primary.sign_in()[1]["reason"] == "link-review"

    monkeypatch.setattr("sys.stdin", io.StringIO("wrong\n"))
    assert run(primary, "approve-link", "dana", "--admin", "root") == 1
    assert primary.sign_in()[1]["reason"] == "link-review"
    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    assert run(primary, "approve-link", "dana", "--admin", "root") == 0

    assert primary.sign_in()[1]["reason"] == "ok"
    assert "user=dana event=oidc-link-approve client=admin:root result=ok" in primary.audit


def test_a_reviewed_link_is_replaced_by_fresh_proof_on_both_sides(primary):
    _, tokens = primary.linked_user()
    another_client(primary)
    assert primary.sign_in()[1]["reason"] == "link-review"

    status, started = primary.start_link(tokens)
    assert status == 200, started
    assert primary.linking(started)["ok"]

    assert primary.sign_in()[1]["reason"] == "ok"


def test_a_lost_key_without_deny_records_is_repaired_before_a_removal(tmp_path):
    primary = Primary(tmp_path / "accounts.db")
    primary.first()
    (tmp_path / SECRET_KEY_FILE).unlink()

    primary.restart()  # the service starting over a restored directory
    primary.store.remove_user("dana")

    assert primary.flow.links.denied(ISSUER, SUBJECT)


# ----- approvals already given (review finding 1) ---------------------------------------------


FORGEJO_URI = "https://forge.test/user/oauth2/ragon/callback"


class Approvals:
    """One approved, not yet redeemed, code of every kind the primary holds in memory."""

    def __init__(self, primary: Primary, tokens: dict) -> None:
        device = primary.oauth.device
        client, self.secret = AccountsForgejoClient.register("node-1", [FORGEJO_URI])
        primary.store.put_forgejo_client("node-1", client)
        self.standard = device.standard_code("tool")["device_code"]
        codex = device.codex_usercode("codex")
        self.codex = (codex["device_auth_id"], codex["user_code"])
        codex = device.codex_usercode("codex")
        self.exchanged = (codex["device_auth_id"], codex["user_code"])
        standard_user_code = next(
            e.user_code for e in device.entries.values() if e.device_code == self.standard
        )
        for user_code in (standard_user_code, self.codex[1], self.exchanged[1]):
            status, answer = primary.call(
                "POST", "/oauth/device/approve", tokens, user_code=user_code
            )
            assert status == 200, answer
        status, polled = device.codex_poll(*self.exchanged)
        assert status == 200
        self.polled = polled
        user_id = primary.user_id(tokens)
        self.forgejo = (client.client_id, device.issue_forgejo_code(
            user_id, client.client_id, FORGEJO_URI
        ))  # fmt: skip
        self.device = device

    def usable(self) -> list[str]:
        """The names of the codes that still turn into something."""
        found = []
        if self.device.device_grant(self.standard, "tool")[0] == "ok":
            found.append("standard")
        if self.device.codex_poll(*self.codex)[0] == 200:
            found.append("codex-poll")
        redirect = f"{self.device.issuer}/deviceauth/callback"
        code, verifier = self.polled["authorization_code"], self.polled["code_verifier"]
        if self.device.redeem(code, "codex", redirect, verifier)[1] is not None:
            found.append("codex-code")
        client_id, code = self.forgejo
        if self.device.redeem(code, client_id, FORGEJO_URI, "", self.secret)[1] is not None:
            found.append("forgejo")
        return found


def company_tokens(primary: Primary) -> dict:
    started, _ = primary.sign_in()
    return primary.post("handoff", handle=started["handle"])[1]


ALL_CODES = ["standard", "codex-poll", "codex-code", "forgejo"]


def test_an_approval_nothing_cancelled_still_works(primary):
    primary.linked_user()

    assert Approvals(primary, company_tokens(primary)).usable() == ALL_CODES


def test_unlinking_cancels_approvals_and_the_waiting_handoff(primary):
    _, local = primary.linked_user()
    approvals = Approvals(primary, company_tokens(primary))
    waiting, _ = primary.sign_in()

    assert primary.call("DELETE", METHODS, local, password=PASSWORD)[0] == 200

    assert approvals.usable() == []
    assert primary.post("handoff", handle=waiting["handle"])[0] == 400


@pytest.mark.parametrize("how", ["this_process", "another_process"])
def test_removal_cancels_approvals_and_handoffs_even_after_a_restore(primary, how):
    primary.first()
    approvals = Approvals(primary, company_tokens(primary))
    waiting, _ = primary.sign_in()
    store = primary.store
    if how == "another_process":
        store = AccountsStore(primary.path, "primary", audit_sink=lambda _line: None)

    AccountLifecycle(store).remove("dana", "root")
    AccountLifecycle(store).restore("dana", "root")

    assert approvals.usable() == []
    assert primary.post("handoff", handle=waiting["handle"])[0] == 400


# ----- the public route's errors (review finding 4) -------------------------------------------


def methods_answer(primary: Primary, method: str, credential: str, **fields) -> tuple:
    headers = {"content-type": "application/json"}
    if credential:
        headers["authorization"] = "Bearer " + credential
    return primary.oauth.handle(
        method, METHODS, headers, json.dumps(fields).encode() if fields else b""
    )


def test_the_sign_in_methods_route_answers_as_the_other_account_routes_do(primary):
    _, tokens = primary.linked_user()

    status, headers, answer = methods_answer(primary, "GET", "")
    assert (status, headers["WWW-Authenticate"]) == (401, 'Bearer realm="ragon"')
    assert answer["error"]["type"] == "invalid_request_error"

    key = primary.store.mint_key("alice", "tool")
    status, _, answer = methods_answer(primary, "GET", key)
    assert (status, answer["error"]["code"]) == (403, "forbidden")

    access = tokens["access_token"]
    status, _, answer = methods_answer(primary, "DELETE", access, password="wrong")
    assert (status, answer["error"]["code"]) == (403, "wrong-password")
    for _attempt in range(5):
        status, _, answer = methods_answer(primary, "DELETE", access, password="wrong")
    assert (status, answer["error"]["code"]) == (429, "locked")


def test_the_link_commands_mask_the_subject(primary, capsys):
    primary.first()

    assert run(primary, "links") == 0
    assert run(primary, "denied") == 0

    shown = capsys.readouterr().out
    assert "dana\tuser" in shown
    assert "su…01" in shown
    assert SUBJECT not in shown


def run(primary: Primary, *words: str) -> int:
    parser = argparse.ArgumentParser()
    subs = parser.add_subparsers(dest="node_command")
    AccountsEnterpriseAdmin.add_parser(subs)
    return AccountsEnterpriseAdmin.run(parser.parse_args(["sso", *words]), primary.store)


@pytest.mark.parametrize("mode", ["optional", "off"])
def test_an_admin_lifts_a_provider_suspension_with_the_second_step(
    primary, monkeypatch, capsys, mode
):
    """Tracker #2408: after 30 days, or with company sign-in Off, only an admin can."""
    alice, _ = primary.linked_user("alice")
    links = AccountsEnterpriseLinks(primary.state)
    links.suspend(alice["user_id"])
    primary.clock.now += 31 * 86400
    primary.state.set_state("mode", mode)
    assert primary.store.provider_suspended(alice["user_id"])

    monkeypatch.setattr("sys.stdin", io.StringIO("wrong\n"))
    assert run(primary, "lift-suspension", "alice", "--admin", "root") == 1
    assert primary.store.provider_suspended(alice["user_id"])
    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    assert run(primary, "lift-suspension", "alice", "--admin", "root") == 0

    assert not primary.store.provider_suspended(alice["user_id"])
    assert links.link_for_user(alice["user_id"])["suspended"] is None
    primary.session("alice")
    assert "user=alice event=lift-suspension client=admin:root result=ok" in primary.audit
    capsys.readouterr()
    monkeypatch.setattr("sys.stdin", io.StringIO(PASSWORD + "\n"))
    assert run(primary, "lift-suspension", "alice", "--admin", "root") == 1
    assert "is not suspended" in capsys.readouterr().out


def test_a_trailing_newline_does_not_dodge_the_name_collision(primary):
    primary.store.create_user("Dana", PASSWORD)
    started, _ = primary.sign_in()

    status, refusal = primary.choose(started, "dana\n")

    assert status in (400, 409), refusal
    assert primary.flow.links.link_of(ISSUER, SUBJECT) is None
    assert sorted(primary.people()) == ["Dana", "root"]
