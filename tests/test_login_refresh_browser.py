"""Audit row 86: an idle browser must adopt the successor the server returns, not keep the old refresh token.

The shipped sign-in page (ragon-rs/web/static/login.js) runs under node on a DOM stub against a fake
accounts server that rotates refresh tokens and, for a token the app-server already replaced, answers
with the session's newest tokens (the v1 browser refresh's reconciliation). After each reload the
browser must hold the newest tokens and present them next time.
"""

from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
LOGIN = ROOT / "ragon-rs" / "web" / "static" / "login.js"
DEVICE = LOGIN.with_name("device-session.js")
HARNESS = Path(__file__).resolve().parent / "login_refresh_harness.js"
NODE = shutil.which("node")

pytestmark = [
    pytest.mark.skipif(NODE is None, reason="node is not installed"),
    pytest.mark.installed_binary,
]


def run_page(
    reloads: int,
    advanced: int,
    js: str | None = None,
    refresh_status: int | None = None,
    session_status: int | None = None,
    during: str = "/refresh",
    **others: object,
) -> dict:
    payload = {
        "js": js or LOGIN.read_text(),
        "reloads": reloads,
        "advancedByAppServer": advanced,
        "appSession": True,
        "refreshStatus": refresh_status,
        "sessionStatus": session_status,
        "during": during,
        "deviceJs": DEVICE.read_text(),
        **others,
    }
    done = subprocess.run(
        [NODE, str(HARNESS)],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        timeout=60,
        check=True,
    )
    return json.loads(done.stdout)


def test_idle_browser_adopts_the_successor_after_the_app_server_advanced_the_session():
    out = run_page(reloads=1, advanced=2)  # the app-server refreshed twice: rt1 -> rt2 -> rt3
    refreshes = [c for c in out["sent"] if c["path"].endswith("/refresh")]
    assert [c["refresh"] for c in refreshes] == ["rt1"]
    # The server answered rt4 (the newest successor): the browser stores it and hands it on.
    assert out["stored"]["refresh_token"] == "rt4" and out["stored"]["access_token"] == "at4"
    handed = [c for c in out["sent"] if c["path"].endswith("/session")]
    assert [c["refresh"] for c in handed] == ["rt4"] and handed[0]["bearer"] == "Bearer at4"


def test_a_second_reload_presents_the_latest_successor_and_stays_signed_in():
    out = run_page(reloads=2, advanced=2)
    refreshes = [c["refresh"] for c in out["sent"] if c["path"].endswith("/refresh")]
    assert refreshes == ["rt1", "rt4"]  # the second load presents what the first stored
    assert out["stored"]["refresh_token"] == "rt5"


@pytest.mark.parametrize("status", [429, 502, 503])
def test_a_refresh_that_fails_for_now_keeps_the_session_and_asks_again(status):
    out = run_page(reloads=2, advanced=0, refresh_status=status)
    assert out["stored"]["refresh_token"] == "rt1"
    assert [c["refresh"] for c in out["sent"] if c["path"].endswith("/refresh")] == ["rt1", "rt1"]


@pytest.mark.parametrize("status", [400, 401])
def test_a_refused_refresh_drops_the_session(status):
    assert run_page(reloads=1, advanced=0, refresh_status=status)["stored"] is None


# A sign-out, a new sign-in, and new sign-ins that store the very token the old one had at the time.
NEWER = [
    None,
    {"access_token": "b1", "refresh_token": "s1", "at": 0},
    {"access_token": "b1", "refresh_token": "rt1", "at": 1},
    {"access_token": "b1", "refresh_token": "rt2", "at": 1},
]


@pytest.mark.parametrize("status", [None, 400, 502])
@pytest.mark.parametrize("newer", NEWER)
def test_an_answer_after_a_sign_out_or_a_new_sign_in_changes_nothing(status, newer):
    out = run_page(reloads=1, advanced=0, refresh_status=status, meanwhile=newer)
    assert out["stored"] == newer
    assert [c for c in out["sent"] if c["path"].endswith("/session")] == []


@pytest.mark.parametrize("status", [None, 401, 403, 409])
@pytest.mark.parametrize("newer", NEWER)
def test_a_hand_over_answered_after_a_sign_out_or_a_new_sign_in_changes_nothing(status, newer):
    out = run_page(reloads=1, advanced=0, session_status=status, during="/session", meanwhile=newer)
    sessions = [(c["method"], c["refresh"]) for c in out["sent"] if c["path"].endswith("/session")]
    # Had the node taken the overtaken session, it is given what the browser holds now.
    after = [("POST", newer["refresh_token"]) if newer else ("DELETE", None)]
    assert sessions == [("POST", "rt2")] + (after if status is None else [])
    assert out["stored"] == newer
    assert out["node"] == (newer["access_token"] if newer and status is None else None)


@pytest.mark.parametrize("status, kept", [(401, False), (403, False), (409, True)])
def test_only_a_refused_hand_over_drops_the_browsers_own_session(status, kept):
    out = run_page(reloads=1, advanced=0, session_status=status)
    assert (out["stored"] is not None) == kept


def test_a_sign_in_on_a_browser_with_an_account_is_stored_once_the_node_takes_it():
    out = run_page(reloads=1, advanced=0, account=True)
    assert [c["bearer"] for c in out["sent"] if c["path"].endswith("/session")] == ["Bearer at9"]
    assert out["stored"]["refresh_token"] == "rt9" and out["stored"]["device"] is True
    assert out["account"] == "at9"


@pytest.mark.parametrize("newer", NEWER)
def test_a_sign_in_overtaken_by_a_sign_out_or_a_newer_one_is_not_stored(newer):
    out = run_page(reloads=1, advanced=0, during="/session", meanwhile=newer, account=True)
    assert out["stored"] == newer and out["account"] == (newer and "at1")


@pytest.mark.parametrize("status", [401, 403, 409])
def test_a_refused_sign_in_leaves_the_browsers_account_alone(status):
    out = run_page(reloads=1, advanced=0, session_status=status, account=True)
    assert out["stored"]["refresh_token"] == "rt1" and out["account"] == "at1"


# A second tab, side by side with the first on one storage: its own page, its own script.
@pytest.mark.parametrize("locks", ["web", "indexedDB"])
@pytest.mark.parametrize(
    "session", [None, {"access_token": "at1", "refresh_token": "rt1", "id": 5}]
)
def test_a_new_sign_in_replaces_the_account_another_tab_renews_meanwhile(locks, session):
    out = run_page(
        1, 0, during="/session", account=True, beside="reload", locks=locks, session=session
    )
    refreshed = [c["refresh"] for c in out["sent"] if c["path"].endswith("/refresh")]
    assert refreshed == ["rt1"], "the second tab renewed the old account"
    assert (out["stored"]["refresh_token"], out["account"], out["node"]) == ("rt9", "at9", "at9")


@pytest.mark.parametrize("locks", ["web", "indexedDB"])
@pytest.mark.parametrize("page", [{}, {"account": True}])
def test_a_sign_out_at_the_moment_another_tab_writes_its_session_stands(page, locks):
    out = run_page(1, 0, beside="signOut", write=1, locks=locks, **page)
    assert out["writes"] >= 1, "the first tab wrote its session"
    assert (out["stored"], out["account"], out["node"]) == (None, None, None)


@pytest.mark.parametrize("locks", ["web", "indexedDB"])
@pytest.mark.parametrize("refused", [{"refresh_status": 401}, {"session_status": 401, "write": 2}])
def test_a_sign_in_at_the_moment_another_tab_drops_the_old_session_stands(refused, locks):
    out = run_page(1, 0, beside="signIn", locks=locks, **{"write": 1, **refused})
    assert out["stored"]["refresh_token"] == "s1" and out["account"] == "b1"


@pytest.mark.parametrize(
    "fault",
    [
        "one step across tabs",
        "a renewal keeps the sign-in's id",
        "a grant replaces the sign-in, not its text",
    ],
)
def test_the_side_by_side_cases_catch_each_part_undone(fault):
    device, js = DEVICE.read_text(), LOGIN.read_text()
    if fault == "one step across tabs":
        broken = device.replace(
            "function exclusive(run) {", "async function exclusive(run) {\n    return run();"
        )
        assert broken != device
        out = run_page(1, 0, beside="signOut", write=1, deviceJs=broken)
        assert out["stored"]["refresh_token"] == "rt2", "the sign-out was undone"
        out = run_page(1, 0, beside="signIn", write=1, refresh_status=401, deviceJs=broken)
        assert out["stored"] is None, "the new sign-in was erased"
        return
    old, new = {
        "a renewal keeps the sign-in's id": ("session.id = tabs.signin(saved());", ""),
        "a grant replaces the sign-in, not its text": (
            "holds() !== replaced",
            "stored() !== before",
        ),
    }[fault]
    assert js.count(old) == 1
    broken = js.replace(old, new).replace(
        "var ours, replaced;", "var ours, replaced, before = stored();"
    )
    out = run_page(1, 0, js=broken, during="/session", account=True, beside="reload")
    assert out["stored"]["refresh_token"] == "rt2", "the new sign-in was discarded"


@pytest.mark.parametrize("status", [429, 502, 503])
def test_a_hand_over_that_could_not_be_checked_keeps_the_renewed_session(status):
    out = run_page(reloads=2, advanced=0, session_status=status)
    assert [c["refresh"] for c in out["sent"] if c["path"].endswith("/refresh")] == ["rt1", "rt2"]
    assert out["stored"]["refresh_token"] == "rt3"


def test_storing_the_old_session_instead_of_the_returned_one_is_caught():
    js = LOGIN.read_text()
    broken = js.replace(
        "refresh_token: set.refresh_token, at:",
        "refresh_token: JSON.parse(localStorage.getItem(KEY) || '{}').refresh_token || set.refresh_token, at:",
    )
    assert broken != js
    out = run_page(reloads=1, advanced=2, js=broken)
    assert out["stored"]["refresh_token"] != "rt4"
