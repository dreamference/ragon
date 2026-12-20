"""The real accounts service for the browser tests (tests/browser_real.rs).

Starts the shipped `AccountsService` over a fresh store, seeds the named users and extra sign-in
sessions through its own /oauth/token route, prints one JSON line `{"port": N, "refresh": {user:
[tokens]}}` and serves until its stdin closes.

    accounts_upstream.py serve STORE_DIR USER:PASSWORD[:EXTRA_SESSIONS[:USAGE_ROWS]] ...
    accounts_upstream.py probe STORE_DIR login USER PASSWORD | refresh TOKEN | key KEY

`serve` with `--company=WEB_ORIGIN` (the https origin whose host and port the web server listens on) before the users also turns company sign-in on (mode optional) against the
repository's in-process test identity provider (tests/enterprise_fake_provider.py), opens one
pending Codex device code, and answers a second small HTTP server (`idp` in the ready line):
`GET /authorize?url=<authorization url>` is the provider's sign-in page for a person who has an
account there (it answers the redirect back), and `GET /device?code=C` says whether that device
code has been approved.

`probe` asks the same store, through the service's own routes, whether a credential still works and
prints {"ok": bool}: the state check the browser tests make after the page has acted.
"""

import json
import os
import secrets
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from dreamference.accounts import AccountsService, AccountsStore

CLIENT = "app_EMoamEEZ73f0CkXaXp7hrann"


def token(oauth, fields):
    body = urllib.parse.urlencode({**fields, "client_id": CLIENT}).encode()
    answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/x-www-form-urlencoded"}, body
    )
    return answer[0], answer[2]


def probe(oauth, store, argv) -> int:
    kind = argv[0]
    if kind == "login":
        ok = token(oauth, {"grant_type": "password", "username": argv[1], "password": argv[2]})[0] == 200
    elif kind == "refresh":
        ok = token(oauth, {"grant_type": "refresh_token", "refresh_token": argv[1]})[0] == 200
    else:
        ok = store.verify_key(argv[1]) is not None
    print(json.dumps({"ok": ok}))
    return 0


def company(oauth, repo: Path, web_origin: str) -> dict:
    """Company sign-in on, against the in-process provider; the provider's own front and a waiting device."""
    sys.path.insert(0, str(repo / "tests"))
    from enterprise_fake_provider import CLIENT_ID, ISSUER, FakeProvider
    from dreamference.accounts.accounts_enterprise_link_identity import EnterpriseLinkIdentity
    from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider

    secret = "client-secret-" + secrets.token_urlsafe(24)
    provider = FakeProvider(time.time, secret)
    flow = oauth.enterprise
    flow.state.clock = time.time
    flow.provider = EnterpriseProvider(provider, time.time)
    flow.identity = EnterpriseLinkIdentity(flow.links)
    flow.state.edit(issuer=ISSUER, client_id=CLIENT_ID, secret=secret, web_origin=web_origin)
    flow.state.edit(endpoints=flow.provider.discover(ISSUER, ""), approved=True)

    def post(step, **fields):
        status, _headers, answer = oauth.handle(
            "POST",
            f"/internal/enterprise/{step}",
            {"content-type": "application/json", "x-ragon-peer": "192.0.2.7"},
            json.dumps(fields).encode(),
        )
        assert status == 200, answer
        return answer

    # The provider test the admin runs before company sign-in may be switched on.
    started = post("start", purpose="test", ticket=flow.state.make_ticket(flow.state.staged_or_active()["revision"]))
    assert post("callback", handle=started["handle"], **provider.authorize(started["authorization_url"]))["ok"]
    flow.state.set_state("mode", "optional")
    _status, _headers, device = oauth.handle(
        "POST", "/api/accounts/deviceauth/usercode", {"content-type": "application/json"}, json.dumps({"client_id": "app_codex_device"}).encode()
    )

    class Front(BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802
            parts = urllib.parse.urlsplit(self.path)
            query = dict(urllib.parse.parse_qsl(parts.query))
            if parts.path == "/authorize":
                found = provider.authorize(query["url"])
                redirect = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(query["url"]).query))["redirect_uri"]
                answer = {"location": redirect + "?" + urllib.parse.urlencode(found)}
            else:
                entry = oauth.device.by_user_code(query["code"])
                answer = {"approved": bool(entry and entry.user)}
            body = json.dumps(answer).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args):
            pass

    front = ThreadingHTTPServer(("127.0.0.1", 0), Front)
    threading.Thread(target=front.serve_forever, daemon=True).start()
    return {"idp": front.server_address[1], "issuer": ISSUER, "device_code": device["user_code"]}


def main() -> int:
    mode, state = sys.argv[1], Path(sys.argv[2])
    state.mkdir(parents=True, exist_ok=True)
    store = AccountsStore(state / "accounts.db", primary_name="box")
    oauth = AccountsService.build(store)
    if mode == "probe":
        return probe(oauth, store, sys.argv[3:])
    flags = [arg for arg in sys.argv[3:] if arg.startswith("--company=")]
    specs = [spec for spec in sys.argv[3:] if not spec.startswith("--company=")]
    repo = Path(os.environ.get("RAGON_REPO_ROOT") or Path(__file__).resolve().parents[4])
    extra_ready = company(oauth, repo, flags[0].split("=", 1)[1]) if flags else {}
    refresh: dict[str, list[str]] = {}
    session_ids: dict[str, list[int]] = {}
    for spec in specs:
        name, password, *extra = spec.split(":")
        store.create_user(name, password)
        refresh[name] = []
        session_ids[name] = []
        for n in range(int(extra[0]) if extra else 0):
            # A distinct machine label per session: the Sessions table shows it, so the browser can pick a row by it.
            fields = {"grant_type": "password", "username": name, "password": password, "machine": f"{name}-s{n}"}
            status, payload = token(oauth, fields)
            assert status == 200, payload
            refresh[name].append(payload["refresh_token"])
            # The id the page's Revoke button names for this session.
            session_ids[name].append(oauth.session_of({"authorization": "Bearer " + payload["access_token"]}))
        for _ in range(int(extra[1]) if len(extra) > 1 else 0):
            store.record_usage(name, "web", 7, 5)
    httpd = AccountsService.server(oauth, 0)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    print(json.dumps({"port": httpd.server_address[1], "refresh": refresh, "sessions": session_ids, **extra_ready}), flush=True)
    sys.stdin.read()
    return 0


if __name__ == "__main__":
    sys.exit(main())
