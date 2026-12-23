"""The accounts service of the company sign-in browser run (ragon-rs/web/tests/browser_e2e.rs).

Run as `python3 -I web_browser_company_service.py <repo root> <store> <web origin>`: it starts the
real accounts service (the real store, key, enterprise flow and first-sign-in links) on a free
loopback port, with company sign-in configured, tested and switched to Optional. Only the identity
provider is a stand-in: the repository's in-process provider (tests/enterprise_fake_provider.py)
takes the place of the HTTPS transport, and a second loopback port plays its authorization page: the
driver asks it where the provider would send the browser back to (`GET /authorize?url=<URL>`).

Prints one JSON line `{"port": N, "idp": M}` when both listen, then serves until stdin closes.
"""

from __future__ import annotations

import json
import secrets
import socket
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def main(argv: list[str]) -> int:
    repo, store_path, origin = argv[1], Path(argv[2]), argv[3]
    sys.path[:0] = [repo, str(Path(repo) / "tests")]
    from enterprise_fake_provider import CLIENT_ID, ISSUER, Clock, FakeProvider

    from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
    from dreamference.accounts.accounts_service import AccountsService
    from dreamference.accounts.accounts_store import AccountsStore

    # The stand-in provider's name exists in no DNS. Its answer is this machine, so the check of the
    # browser's destination (`EnterpriseHttp.require_local_destination`) runs as it does for a real one.
    provider_host = urllib.parse.urlsplit(ISSUER).hostname
    lookup = socket.getaddrinfo

    def with_provider(host, *rest, **named):
        return lookup("127.0.0.1" if host == provider_host else host, *rest, **named)

    socket.getaddrinfo = with_provider

    class Live(Clock):
        def __call__(self) -> float:
            return time.time()

    clock = Live()
    secret = "browser-run-" + secrets.token_urlsafe(24)
    provider = FakeProvider(clock, secret)
    store = AccountsStore(store_path, primary_name="box")
    # The first account of a node is its admin, made locally; company sign-in refuses a node without one.
    store.create_user("node-admin", "node-admin-password-" + secrets.token_urlsafe(8))
    oauth = AccountsService.build(store)
    flow = oauth.enterprise
    flow.provider = EnterpriseProvider(provider, clock)
    flow.state.edit(issuer=ISSUER, client_id=CLIENT_ID, secret=secret, web_origin=origin)
    flow.state.edit(endpoints=flow.provider.discover(ISSUER, ""), approved=True)
    started = flow.start("test", "127.0.0.1", ticket=flow.state.make_ticket(flow.state.staged_or_active()["revision"]))
    query = provider.authorize(started["authorization_url"])
    status, _headers, answer = oauth.handle(
        "POST",
        "/internal/enterprise/callback",
        {"content-type": "application/json", "x-ragon-peer": "127.0.0.1"},
        json.dumps({"handle": started["handle"], **query}).encode(),
    )
    if status != 200 or not answer.get("ok"):
        raise SystemExit(f"the provider test did not pass: {status} {answer}")
    flow.state.set_state("mode", "optional")

    class Idp(BaseHTTPRequestHandler):
        def log_message(self, *_args: object) -> None:
            return

        def do_GET(self) -> None:  # noqa: N802
            asked = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query).get("url", [""])[0]
            query = provider.authorize(asked)
            back = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(asked).query))["redirect_uri"]
            body = json.dumps({"location": back + "?" + urllib.parse.urlencode(query), "issuer": ISSUER}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    accounts = AccountsService.server(oauth, 0)
    idp = ThreadingHTTPServer(("127.0.0.1", 0), Idp)
    for server in (accounts, idp):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    print(json.dumps({"port": accounts.server_address[1], "idp": idp.server_address[1]}), flush=True)
    sys.stdin.read()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
