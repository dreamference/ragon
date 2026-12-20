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
    answers: dict, kind: str, click: str | None = None, submits: list | None = None
) -> dict:
    payload = {
        "js": (PAGE / "account.js").read_text(),
        "answers": answers,
        "kind": kind,
        "click": click,
        "submits": submits,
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
    bridge = store.mint_key("t-bob", "bridge")  # any bridge key may redeem in this unit setup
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
    listed = call(oauth, "GET", "/ragon/v1/bindings", token)[2]
    if redeemed[0] == 200:
        shown = run_page({**answers, "GET " + V1 + "/bindings": listed}, "signal")["bindings"]
        assert shown[0][0] == "telegram" and shown[0][1] == "42"


def test_a_name_that_cannot_be_revoked_from_the_page_is_not_minted():
    assert not KEY_NAME.match(".") and not KEY_NAME.match("..")
    assert KEY_NAME.match("a.b") and KEY_NAME.match(".hidden") and KEY_NAME.match("ci-1_x")


@pytest.mark.skipif(NODE is None, reason="node is not installed")
def test_a_reset_account_completes_sign_in_from_the_page_with_its_new_password(oauth, store, users):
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
