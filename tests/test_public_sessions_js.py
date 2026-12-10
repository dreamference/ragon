"""public-sessions.js sign-out (PUBLIC_WEB PW-31): a refused or failed logout never redirects."""

import json
import shutil
import subprocess
from pathlib import Path

import pytest

JS = Path(__file__).resolve().parent.parent / "ragon-rs/web/static/public-sessions.js"
HARNESS = r"""
const fs = require("fs");
const [src, mode] = process.argv.slice(1);
const els = {};
const el = (id) => (els[id] ||= { id, textContent: "", className: "", handlers: {}, children: [], firstChild: null,
  addEventListener(t, f) { this.handlers[t] = f; }, appendChild() {} });
global.document = { getElementById: el, createElement: () => el("x" + Math.random()) };
const nav = []; const calls = [];
global.location = { assign: (u) => nav.push(u) };
global.encodeURIComponent = encodeURIComponent;
let csrfOk = mode !== "csrf-fails";
global.fetch = (url, opt) => { calls.push((opt && opt.method || "GET") + " " + url); return new Promise((res, rej) => {
  const done = (status, body) => res({ status, ok: status >= 200 && status < 300, json: async () => body });
  if (url === "/auth/csrf") return csrfOk ? done(200, { csrf: "tok" }) : done(500, {});
  if (url === "/auth/sessions") return done(200, { sessions: [] });
  if (url === "/auth/logout") {
    if (mode === "network") return rej(new Error("down"));
    return done(mode === "refused" ? 403 : mode === "error" ? 500 : 204, {});
  }
}); };
const tick = () => new Promise((r) => setTimeout(r, 20));
(async () => {
  new Function(fs.readFileSync(src, "utf8"))();
  if (mode !== "early") await tick();
  els["sign-out"].handlers.click();
  await tick();
  console.log(JSON.stringify({ nav, calls, msg: els["message"].textContent, cls: els["message"].className }));
})();
"""


def run(mode):
    out = subprocess.run(
        ["node", "-e", HARNESS, str(JS), mode],
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    return json.loads(out.stdout)


pytestmark = [
    pytest.mark.skipif(shutil.which("node") is None, reason="node missing"),
    pytest.mark.installed_binary,
]


@pytest.mark.parametrize("mode", ["refused", "error", "network"])
def test_a_refused_or_failed_logout_shows_a_retryable_failure_and_does_not_redirect(mode):
    r = run(mode)
    assert r["nav"] == []
    assert "still signed in" in r["msg"] and r["cls"] == "bad"


def test_a_confirmed_logout_redirects_to_sign_in():
    assert run("ok")["nav"] == ["/signin"]


def test_a_click_before_the_csrf_token_loads_waits_for_it_and_never_sends_without_it():
    r = run("early")
    assert r["nav"] == ["/signin"]
    logout = [c for c in r["calls"] if c.startswith("POST")]
    assert logout == ["POST /auth/logout"]
    assert r["calls"].index("GET /auth/csrf") < r["calls"].index("POST /auth/logout")


def test_without_a_csrf_token_no_logout_is_sent_and_the_failure_is_shown():
    r = run("csrf-fails")
    assert r["nav"] == [] and not any(c.startswith("POST") for c in r["calls"])
    assert r["cls"] == "bad"
