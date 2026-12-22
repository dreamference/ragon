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
    **meanwhile: dict | None,
) -> dict:
    payload = {
        "js": js or LOGIN.read_text(),
        "reloads": reloads,
        "advancedByAppServer": advanced,
        "appSession": True,
        "refreshStatus": refresh_status,
        **meanwhile,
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


@pytest.mark.parametrize("status", [None, 400, 502])
@pytest.mark.parametrize("newer", [None, {"access_token": "b1", "refresh_token": "s1", "at": 0}])
def test_an_answer_after_a_sign_out_or_a_new_sign_in_changes_nothing(status, newer):
    out = run_page(reloads=1, advanced=0, refresh_status=status, meanwhile=newer)
    assert out["stored"] == newer
    assert [c for c in out["sent"] if c["path"].endswith("/session")] == []


def test_storing_the_old_session_instead_of_the_returned_one_is_caught():
    js = LOGIN.read_text()
    broken = js.replace(
        "refresh_token: set.refresh_token, at:",
        "refresh_token: JSON.parse(localStorage.getItem(KEY) || '{}').refresh_token || set.refresh_token, at:",
    )
    assert broken != js
    out = run_page(reloads=1, advanced=2, js=broken)
    assert out["stored"]["refresh_token"] != "rt4"
