"""The Account page's script against the shapes the real accounts service sends (audit rows 19, 20, 21).

The page (ragon-rs/web/static/account.js) runs under node on a DOM stub; the answers it is given are
what the real `AccountsOauth` returns for a real store, not hand-written ones, so a rename of
`chat_kind`/`chat_identity` or a missing `kind` on either side turns this red.
"""

from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.accounts.accounts_oauth import KEY_NAME
from tests.test_accounts_oauth import (  # noqa: F401  (fixtures)
    ALICE_PW,
    CODEX_CLIENT,
    call,
    lines,
    oauth,
    post_form,
    post_json,
    sign_in,
    store,
    users,
)

ROOT = Path(__file__).resolve().parent.parent
PAGE = ROOT / "ragon-rs" / "web" / "static"
V1 = "/api/admin/v1/account"
NODE = shutil.which("node")


def run_page(
    answers: dict,
    kind: str,
    click: str | None = None,
    remove_row: int | None = None,
    click_rows: list | None = None,
    submits: list | None = None,
    **extra,
) -> dict:
    payload = {
        "js": (PAGE / "account.js").read_text(),
        "deviceJs": (PAGE / "device-session.js").read_text(),
        "html": (PAGE / "account.html").read_text(),
        "answers": answers,
        "kind": kind,
        "click": click,
        "submits": submits,
        "removeRow": remove_row,
        "clickRows": click_rows,
        **extra,
    }
    out = subprocess.run(
        [NODE, str(Path(__file__).parent / "account_page_harness.js")],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        check=True,
        timeout=60,
    )
    return json.loads(out.stdout)


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_pairing_and_the_bound_list_cross_the_page_and_the_real_service(oauth, store, users):  # noqa: F811
    token = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    bridge = post_json(
        oauth, "/ragon/v1/nodes", {"node_id": "0f8e1c52-aaaa-bbbb-cccc-123456789abc"}
    )[2]["key"]  # a node's service key redeems
    answers = {"GET /api/admin/v1/account": {"username": "t-alice", "role": "user"}}
    page = run_page(
        {**answers, "POST " + V1 + "/bindings": {"once": {"code": "ABC123"}}},
        "telegram",
        "pair-phone",
    )
    posts = [s for s in page["sent"] if s["method"] == "POST"]
    # What the page sent is what the real service accepts as a pairing request.
    status, _, made = post_json(
        oauth, "/ragon/v1/bindings", {"chat_kind": posts[0]["body"]["kind"]}, token
    )
    assert status == 200 and len(made["code"]) == 6, posts
    fields = {"code": made["code"], "chat_kind": "telegram", "chat_identity": "42"}
    redeemed = post_json(oauth, "/ragon/v1/bindings/redeem", fields, bridge)
    assert redeemed[0] == 200, (
        redeemed
    )  # audit row 20: never skipped, the list below is a real binding
    listed = call(oauth, "GET", "/ragon/v1/bindings", token)[2]
    assert listed["bindings"], listed
    shown = run_page({**answers, "GET " + V1 + "/bindings": listed}, "signal")["bindings"]
    # The Kind and Bound cells show the chat kind and identity, not a blank and the opaque id.
    assert shown[0][0] == "telegram" and shown[0][1] == "42"
    # Removing it through the page: the Remove button the page rendered sends the DELETE for this binding.
    bound_id = listed["bindings"][0]["id"]
    delete = "DELETE " + V1 + "/bindings/" + bound_id
    removal = run_page(
        {**answers, "GET " + V1 + "/bindings": listed, delete: {}}, "signal", remove_row=0
    )
    sent = [s for s in removal["sent"] if s["method"] == "DELETE"]
    assert [s["path"] for s in sent] == [V1 + "/bindings/" + bound_id], removal["sent"]
    # The service accepts what the page sent (its path id), and the backing list is then empty.
    status = call(
        oauth, "DELETE", "/ragon/v1/bindings/" + sent[0]["path"].rsplit("/", 1)[1], token
    )[0]
    assert status == 200
    assert call(oauth, "GET", "/ragon/v1/bindings", token)[2]["bindings"] == []


def test_a_name_that_cannot_be_revoked_from_the_page_is_not_minted():
    assert not KEY_NAME.match(".") and not KEY_NAME.match("..")
    assert KEY_NAME.match("a.b") and KEY_NAME.match(".hidden") and KEY_NAME.match("ci-1_x")


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_a_reset_account_completes_sign_in_from_the_page_with_its_new_password(oauth, store, users):  # noqa: F811
    """Audit row 8: the page asks for the replacement and sends it in the same grant, not only the old credentials."""
    one_time = store.reset_password("t-alice")
    form = {
        "grant_type": "password",
        "username": "t-alice",
        "password": one_time,
        "client_id": CODEX_CLIENT,
    }
    status, _, upstream = post_form(oauth, "/oauth/token", form)
    assert (status, upstream["error"]) == (
        400,
        "password_change_required",
    )  # the real service's refusal
    token_path = "/api/admin/v1/account/token"
    # The Admin adapter's shape for it: the upstream error code in {error: {code, message}}.
    refused = {
        "__status": 400,
        "__body": {"error": {"code": upstream["error"], "message": upstream["error_description"]}},
    }
    answers = {
        "POST " + token_path: [refused, {"access_token": "at"}],
        "GET /api/admin/v1/account": {"username": "t-alice", "role": "user"},
    }
    page = run_page(
        answers,
        "signal",
        submits=[
            {"username": "t-alice", "password": one_time},
            {"username": "t-alice", "password": one_time, "new_password": "brand-new-pw-3"},
        ],
    )
    first, second = [s["body"] for s in page["sent"] if s["path"] == token_path]
    assert "new_password" not in first and page["newPasswordRowHidden"] is False
    assert second["new_password"] == "brand-new-pw-3" and second["password"] == one_time
    # What the page sent in the second grant is what the real service accepts, then the old password is refused.
    status, _, granted = post_form(
        oauth, "/oauth/token", {**second, "grant_type": "password", "client_id": CODEX_CLIENT}
    )
    assert status == 200 and granted["access_token"]
    assert post_form(oauth, "/oauth/token", {**form, "password": one_time})[0] == 400


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_legacy_dot_only_key_names_are_revoked_one_by_one_from_the_page():
    """Audit row 21: each legacy dot-only key is revoked from its own Account button."""
    names = [".", "..", "...", "a.b"]
    path = {".": "~1", "..": "~2", "...": "...", "a.b": "a.b"}
    answers = {"GET " + V1: {"username": "t-alice", "role": "user"}}
    for i, name in enumerate(names):
        live = names[i:]
        answers["GET " + V1 + "/keys"] = {
            "keys": [{"name": n, "created": 1, "last_use": 0} for n in live]
        }
        answers["DELETE " + V1 + "/keys/" + path[name]] = {"changed": True}
        page = run_page(answers, "signal", click_rows=[["keys", 0]])
        assert [r[0] for r in page["keys"]] == live
        assert page["disabled"] == [False] * len(live)
        deletes = [
            (s["path"], s["headers"]["Admin-Confirm-Target"])
            for s in page["sent"]
            if s["method"] == "DELETE"
        ]
        assert deletes == [(V1 + "/keys/" + path[name], name)]


def test_the_service_revokes_legacy_dot_only_names_the_page_names(oauth, store, users):  # noqa: F811
    token = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    for name in (".", "..", "..."):
        store.mint_key("t-alice", name)
    for name in (".", "..", "..."):
        assert call(oauth, "DELETE", "/ragon/v1/users/me/keys/" + name, token) == (
            200,
            {},
            {"revoked": 1},
        )
    assert call(oauth, "GET", "/ragon/v1/users/me/keys", token)[2] == {"keys": []}


SIGN_OUT = "POST " + V1 + ":sign-out"


@pytest.mark.skipif(NODE is None, reason="node is not installed")
@pytest.mark.parametrize(
    ("how", "message"), [("refuse", "Request failed."), ("fail", "network down")]
)
def test_sign_out_that_the_service_did_not_complete_leaves_the_page_signed_in_and_says_so(
    how, message
):
    # Audit row 59: a refused or unreachable revoke must leave the page signed in.
    answers = {
        "GET " + V1: {"username": "t-alice", "role": "user"},
        "GET " + V1 + "/keys": {"keys": []},
    }
    stored = {"ragon.account.refresh": "r1"}
    # A startup error must never satisfy the assertion about the sign-out error.
    before = run_page(answers, "telegram", stored=stored)
    assert (before["status"], before["statusClass"]) == ("", "")
    extra = {
        how: {SIGN_OUT: {"error": {"code": "accounts_unavailable"}} if how == "refuse" else True}
    }
    page = run_page(answers, "telegram", "signout", stored=stored, **extra)
    assert [s["body"] for s in page["sent"] if f"{s['method']} {s['path']}" == SIGN_OUT] == [
        {"token": "r1"}
    ]
    assert page["removed"] == [] and page["reloads"] == 0
    assert (page["status"], page["statusClass"]) == (message, "error")


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_sign_out_click_revokes_the_session_at_the_real_service_and_clears_the_page(oauth, users):  # noqa: F811
    first = sign_in(oauth, "t-alice", ALICE_PW)
    other = sign_in(oauth, "t-alice", ALICE_PW)
    assert call(oauth, "GET", "/ragon/v1/users/me", first["access_token"])[0] == 200
    stored = {"ragon.account.refresh": first["refresh_token"]}
    # Step 1: the click's request is captured; nothing is answered, so the page must not clear anything yet.
    probe = run_page({}, "telegram", "signout", stored=stored)
    assert probe["removed"] == [] and probe["reloads"] == 0
    sent = [s for s in probe["sent"] if s["path"] == V1 + ":sign-out"]
    assert len(sent) == 1
    # Step 2: the web server's handler is the `revokeRefresh` operation (ragon-rs/web/src/admin/surfaces.rs,
    # POST /account:sign-out). It is Rust and is NOT run here: this test stands in for it by relaying the body
    # as a form to /oauth/revoke and answering {"state": "signed_out"} on success, an error otherwise
    # (the same mapping as the Rust code); the real accounts service decides the revoke, and the page is
    # given that answer. A Rust-side test of the handler itself still needs a build host (see the PR notes).
    status, _, body = post_form(oauth, "/oauth/revoke", {"token": sent[0]["body"]["token"]})
    assert (status, body) == (200, {})
    answer = (
        {"state": "signed_out"} if status == 200 else {"error": {"code": "accounts_unavailable"}}
    )
    assert call(oauth, "GET", "/ragon/v1/users/me", first["access_token"])[0] == 401
    assert call(oauth, "GET", "/ragon/v1/users/me", other["access_token"])[0] == 200
    page = run_page({SIGN_OUT: answer}, "telegram", "signout", stored=stored)
    assert sorted(page["removed"]) == ["ragon.account.refresh", "ragon.account.token"]
    assert page["reloads"] == 1


def session(access: str, refresh: str, sid: int, **more: object) -> str:
    kept = {"access_token": access, "refresh_token": refresh, "at": 1, "id": sid, **more}
    return json.dumps(kept)


ACCOUNT = {"ragon.account.token": "a1", "ragon.account.refresh": "r1"}
DEVICE = {**ACCOUNT, "ragon.session": session("a1", "r1", 5, device=True, expires=9e15)}
NEWER = {"ragon.account.token": "b1", "ragon.account.refresh": "s1"}
NEWER_DEVICE = {**NEWER, "ragon.session": session("b1", "s1", 6, device=True, expires=9e15)}
RENEWED = {"ragon.account.token": "a2", "ragon.account.refresh": "r2"}
RENEWED["ragon.session"] = session("a2", "r2", 5, device=True, expires=9e15)
END_DEVICE = "DELETE /api/admin/v1/access/session"


# The answer to a sign-out arrives after another tab signed in anew (or only renewed the same sign-in).
@pytest.mark.skipif(NODE is None, reason="node is not installed")
@pytest.mark.parametrize(
    ("stored", "meanwhile", "left"),
    [
        (DEVICE, NEWER_DEVICE, NEWER_DEVICE),
        (DEVICE, NEWER, NEWER),
        (DEVICE, RENEWED, {}),
        (DEVICE, {}, {}),
        (ACCOUNT, NEWER_DEVICE, NEWER_DEVICE),
        (ACCOUNT, NEWER, NEWER),
        (ACCOUNT, {}, {}),
    ],
)
@pytest.mark.parametrize("click", ["signout", "delete"])
def test_a_late_sign_out_answer_ends_only_the_sign_in_it_was_asked_for(
    click, stored, meanwhile, left
):
    me = {"username": "t-alice", "role": "user"}
    call = END_DEVICE if "ragon.session" in stored else SIGN_OUT
    extra: dict = {"click": "signout"}
    if click == "delete":
        call = "DELETE " + V1
        extra = {"values": {"delete-confirm": "t-alice"}, "submit": "delete-form"}
    answers = {"GET " + V1: me, "GET " + V1 + "/keys": {"keys": []}, call: {}}
    page = run_page(answers, "telegram", stored=stored, meanwhile={call: meanwhile}, **extra)
    assert [c for c in page["sent"] if f"{c['method']} {c['path']}" == call], "it was asked"
    assert page["stored"] == left


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_a_refused_token_ends_no_sign_in_made_meanwhile():
    # Two requests are on their way: the later one went out with the new token, the refusal is of the old.
    refused = {"__status": 401, "__body": {}}
    stored = {"ragon.account.token": "a1"}
    read = "GET " + V1
    page = run_page({read: refused}, "telegram", stored=stored, meanwhile={read: NEWER})
    assert page["stored"] == NEWER


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_the_page_sends_the_password_a_signal_pairing_code_needs(oauth, users):  # noqa: F811
    token = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    answers = {
        "GET /api/admin/v1/account": {"username": "t-alice", "role": "user"},
        "POST " + V1 + "/bindings": {"once": {"code": "ABC123"}},
    }
    page = run_page(answers, "signal", "pair-phone", values={"pair-password": ALICE_PW})
    sent = next(s for s in page["sent"] if s["method"] == "POST")["body"]
    assert sent == {"kind": "signal", "password": ALICE_PW}
    fields = {"chat_kind": sent["kind"], "password": sent["password"]}
    status, _, made = post_json(oauth, "/ragon/v1/bindings", fields, token)
    assert status == 200 and len(made["code"]) == 6, made
    # Another chat never carries the password along.
    other = run_page(answers, "telegram", "pair-phone", values={"pair-password": ALICE_PW})
    assert [s["body"] for s in other["sent"] if s["method"] == "POST"] == [{"kind": "telegram"}]


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_revoke_all_lists_only_sign_ins():
    binding = {"id": "binding-ab", "chat_kind": "telegram", "chat_identity": "sample"}
    page = run_page(
        {
            "GET " + V1: {"username": "sample", "role": "user"},
            "GET " + V1 + "/sessions": {
                "sessions": [{"id": 1, "machine": "laptop", "current": True}, binding]
            },
            "GET " + V1 + "/bindings": {"bindings": [binding]},
        },
        "telegram",
        click="revoke-all",
    )
    assert [row[0] for row in page["sessions"]] == ["laptop"]
    assert len(page["revokeList"]) == 1 and "laptop" in page["revokeList"][0]
    assert "1 active session" in page["revokeSummary"]
    assert len(page["bindings"]) == 1
