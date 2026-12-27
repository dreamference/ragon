"""An invite or a reset link, from the admin's action to the person's sign-in (tracker #3677).

The admin's real action makes the link, the real accounts service answers on loopback as
`ragon web` asks it, and the person signs in there. tests/test_invite_page_browser.py drives the
page itself.
"""

import json
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.invites import AccountsInvites
from tests.test_admin_accounts import PrimaryAccountsEnv

OPEN = "/internal/invite/open"
REDEEM = "/internal/invite/redeem"
PEER = "198.51.100.7"
OTHER_PEER = "198.51.100.8"
PASSWORD = "chosen-by-the-person"
TRIES = 10  # wrong codes in ten minutes, as for a device code (enterprise auth spec §6.1)


class Node:
    """A primary with its admin actions and its accounts service on an ephemeral port."""

    def __init__(self, home: Path):
        self.admin = PrimaryAccountsEnv(home)
        self.store = self.admin.open_store()
        self.lines = self.admin.audit_lines
        signer = AccountsJwt(home / "key.pem", AccountsService.issuer("box"), "node-1", "box")
        self.oauth = AccountsOauth(self.store, signer, log=self.lines.append)
        self.server = AccountsService.server(self.oauth, port=0)
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def link(self, action, **inputs):
        """The token and the code (a reset has none) that the admin's action shows once."""
        answer = self.admin.run(action, inputs, step_up=True)
        assert answer["ok"] is True, answer
        return answer["once"]["link"].split("token=", 1)[1], answer["once"].get("code")

    def invite(self, role="user", expires="1d"):
        return self.link("node.user.invite", role=role, expires=expires)

    def reset(self, name="ana"):
        return self.link("node.user.reset", name=name, handOver=True)[0]

    def ask(self, path, data, kind="application/json", peer=PEER):
        """Status, headers and body of a POST as `ragon web` sends it for the browser at `peer`."""
        headers = {"Content-Type": kind, "X-Ragon-Peer": peer}
        request = urllib.request.Request(self.base + path, data=data.encode(), headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=20) as answer:
                return answer.status, answer.headers, json.loads(answer.read())
        except urllib.error.HTTPError as error:
            return error.code, error.headers, json.loads(error.read())

    def open(self, secret, **asked):
        return self.ask(OPEN, json.dumps({"secret": secret}), **asked)

    def redeem(self, secret, password=PASSWORD, username="", **asked):
        document = {"secret": secret, "username": username, "password": password}
        return self.ask(REDEEM, json.dumps(document), **asked)

    def sign_in(self, name, password=PASSWORD, **asked):
        fields = {"grant_type": "password", "username": name, "password": password}
        data = urllib.parse.urlencode({**fields, "client_id": "ragon-web"})
        return self.ask("/oauth/token", data, "application/x-www-form-urlencoded", **asked)


@pytest.fixture
def node():
    made = Node(Path.home())
    yield made
    made.close()


def _code(answer):
    return answer[2]["error"]["code"]


def test_an_invited_person_sets_a_password_and_signs_in(node):
    token, _code_shown = node.invite()
    assert node.open(token)[::2] == (200, {"kind": "invite"})
    status, _headers, made = node.redeem(token, username="bea")
    assert (status, made["username"]) == (200, "bea")
    status, _headers, session = node.sign_in("bea")
    assert status == 200 and node.store.refresh_token_valid(session["refresh_token"])
    assert node.store.user_by_name("bea")["role"] == "user"


def test_a_reset_link_sets_a_new_password_and_ends_the_open_sessions(node):
    token = node.reset()
    # Signed in with the old password after the admin made the link.
    before = node.sign_in("ana", "member-pass")[2]["refresh_token"]
    assert node.store.refresh_token_valid(before)
    assert node.open(token)[::2] == (200, {"kind": "reset"})
    status, _headers, done = node.redeem(token)
    assert (status, done["username"]) == (200, "ana")
    assert not node.store.refresh_token_valid(before)
    assert node.sign_in("ana")[0] == 200
    assert node.sign_in("ana", "member-pass")[0] == 400


def test_the_short_code_works_in_place_of_the_link(node):
    _token, code = node.invite()
    assert node.open(code.lower())[2] == {"kind": "invite"}
    assert node.redeem(code, username="bea")[0] == 200
    assert node.sign_in("bea")[0] == 200


def test_a_wrong_used_old_or_revoked_link_gets_the_same_answer_everywhere(node):
    used = node.invite()[0]
    assert node.redeem(used, username="bea")[0] == 200
    spent = node.reset()
    assert node.redeem(spent)[0] == 200
    old, revoked = node.invite()[0], node.invite()[0]
    node.store.db.execute(
        "UPDATE invites SET expires = ? WHERE token_hash = ?",
        (time.time() - 1, AccountsInvites._hash(old)),
    )
    node.store.db.execute(
        "UPDATE invites SET revoked = ? WHERE token_hash = ?",
        (time.time(), AccountsInvites._hash(revoked)),
    )
    node.store.db.commit()
    answers = []
    for number, secret in enumerate((used, spent, old, revoked, "never-made", "", None, 7)):
        peer = f"198.51.100.{20 + number}"
        opened = node.open(secret, peer=peer)
        redeemed = node.redeem(secret, username="eve", peer=peer)
        assert opened[0] == redeemed[0] == 400
        answers += [opened[2], redeemed[2]]
    assert all(answer == answers[0] for answer in answers)
    assert answers[0]["error"]["code"] == "invalid_invite"
    words = json.dumps(answers[0])
    assert "ana" not in words and "bea" not in words


def test_two_people_with_one_link_get_one_account(node):
    token = node.invite()[0]
    answers = []
    threads = [
        threading.Thread(target=lambda n=n: answers.append(node.redeem(token, username=f"p{n}")[0]))
        for n in range(4)
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert sorted(answers) == [200, 400, 400, 400]


def test_a_reset_link_is_for_its_person_alone(node):
    token = node.reset()
    status, _headers, done = node.redeem(token, username="root")
    assert (status, done["username"]) == (200, "ana")
    assert node.sign_in("root")[0] == 400
    assert node.sign_in("root", "strong-admin-pass", peer=OTHER_PEER)[0] == 200


def test_a_new_reset_link_ends_the_one_before(node):
    first, second = node.reset(), node.reset()
    assert _code(node.redeem(first)) == "invalid_invite"
    assert node.redeem(second)[0] == 200


def test_a_removed_persons_reset_link_names_nobody(node):
    token = node.reset()
    assert node.open(token)[2] == {"kind": "reset"}
    assert node.admin.run("node.user.remove", {"name": "ana"}, step_up=True)["ok"] is True
    # The page offers no form for a password that could never be set (#3910).
    never_made = node.open("never-made")
    for answer in (node.open(token), node.redeem(token)):
        assert answer[0] == 400 and answer[2] == never_made[2]
        assert _code(answer) == "invalid_invite" and "ana" not in json.dumps(answer[2])


def test_wrong_links_are_limited_like_wrong_device_codes(node):
    token = node.invite()[0]
    for number in range(TRIES):
        ask = node.open if number % 2 else node.redeem
        assert ask(f"wrong-{number}")[0] == 400
    status, headers, refused = node.open(token)
    assert (status, refused["error"]["code"]) == (429, "rate_limited")
    assert 0 < int(headers["Retry-After"]) <= 900
    assert node.redeem(token, username="bea")[0] == 429
    assert node.redeem(token, username="bea", peer=OTHER_PEER)[0] == 200


def test_an_invite_is_no_way_to_try_out_names(node):
    token = node.invite()[0]
    for _ in range(TRIES):
        assert _code(node.redeem(token, username="ana")) == "name_taken"
    assert node.redeem(token, username="ana")[0] == 429


def test_opening_a_good_link_uses_nothing_up(node):
    token = node.invite()[0]
    for _ in range(TRIES + 2):
        assert node.open(token)[0] == 200
    assert node.redeem(token, username="bea")[0] == 200


def test_the_password_and_name_rules_are_those_of_an_account(node):
    token = node.invite()[0]
    assert _code(node.redeem(token, "", "bea")) == "password_refused"
    assert _code(node.redeem(token, "x" * 257, "bea")) == "password_refused"
    assert _code(node.redeem(token, username="no spaces")) == "bad_name"
    AccountsEnterpriseStore(node.store).set_state("mode", "optional")
    answer = node.redeem(token, "short", "bea")
    # The page explains the company's rule only while it is in force (tracker #3924).
    assert _code(answer) == "password_policy" and "12 characters" in json.dumps(answer[2])
    assert _code(node.redeem(token, "", "bea")) == "password_policy"
    reset = node.reset()
    assert _code(node.redeem(reset, "short")) == "password_policy"
    # A refused password uses up neither link.
    assert node.redeem(token, username="bea")[0] == 200
    assert node.redeem(reset)[0] == 200


def test_a_link_keeps_its_token_from_every_server_it_passes(node):
    for action, inputs in (
        ("node.user.invite", {"role": "user", "expires": "1d"}),
        ("node.user.reset", {"name": "ana", "handOver": True}),
    ):
        link = urllib.parse.urlsplit(node.admin.run(action, inputs, step_up=True)["once"]["link"])
        assert (link.path, link.query) == ("/invite", "") and link.fragment.startswith("token=")


def test_no_log_audit_line_or_other_answer_holds_the_secret(node, capfd):
    token, code = node.invite()
    reset = node.reset()
    node.open(token)
    node.redeem(token, username="bea")
    node.redeem(token, username="eve")
    node.redeem(reset)
    said = "".join(capfd.readouterr()) + json.dumps(node.lines)
    for action in ("node.user.list", "node.user.invites"):
        said += json.dumps(node.admin.run(action, {}))
    assert "invite-use" in said and "reset-use" in said
    for secret in (token, code, code.replace("-", ""), reset, PASSWORD):
        assert secret not in said


def test_only_a_post_with_the_secret_in_its_body_is_answered(node):
    token = node.invite()[0]
    for path in (OPEN, REDEEM):
        with pytest.raises(urllib.error.HTTPError) as error:
            urllib.request.urlopen(f"{node.base}{path}", timeout=20)
        assert error.value.code == 405
        assert node.ask(f"{path}?token={token}", "{}")[0] == 401
    assert node.redeem(token, username="bea")[0] == 200
