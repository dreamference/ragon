"""The real accounts service for the browser tests (tests/browser_real.rs).

Starts the shipped `AccountsService` over a fresh store, seeds the named users and extra sign-in
sessions through its own /oauth/token route, prints one JSON line `{"port": N, "refresh": {user:
[tokens]}, "sessions": {user: [ids]}, "users": {user: user id}}` and serves until its stdin closes.

    accounts_upstream.py serve STORE_DIR USER:PASSWORD[:EXTRA_SESSIONS[:USAGE_ROWS]] ...
    accounts_upstream.py probe STORE_DIR login USER PASSWORD | refresh TOKEN | key KEY

`probe` asks the same store, through the service's own routes, whether a credential still works and
prints {"ok": bool}: the state check the browser tests make after the page has acted.
"""

import json
import sys
import threading
import urllib.parse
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
        ok = (
            token(oauth, {"grant_type": "password", "username": argv[1], "password": argv[2]})[0]
            == 200
        )
    elif kind == "refresh":
        ok = token(oauth, {"grant_type": "refresh_token", "refresh_token": argv[1]})[0] == 200
    else:
        ok = store.verify_key(argv[1]) is not None
    print(json.dumps({"ok": ok}))
    return 0


def main() -> int:
    mode, state = sys.argv[1], Path(sys.argv[2])
    state.mkdir(parents=True, exist_ok=True)
    store = AccountsStore(state / "accounts.db", primary_name="box")
    oauth = AccountsService.build(store)
    if mode == "probe":
        return probe(oauth, store, sys.argv[3:])
    refresh: dict[str, list[str]] = {}
    session_ids: dict[str, list[int]] = {}
    user_ids: dict[str, str] = {}
    for spec in sys.argv[3:]:
        name, password, *extra = spec.split(":")
        store.create_user(name, password)
        user_ids[name] = store.user_by_name(name)["user_id"]
        refresh[name] = []
        session_ids[name] = []
        for n in range(int(extra[0]) if extra else 0):
            # A distinct machine label per session: the Sessions table shows it, so the browser can pick a row by it.
            fields = {
                "grant_type": "password",
                "username": name,
                "password": password,
                "machine": f"{name}-s{n}",
            }
            status, payload = token(oauth, fields)
            assert status == 200, payload
            refresh[name].append(payload["refresh_token"])
            # The id the page's Revoke button names for this session.
            session_ids[name].append(
                oauth.session_of({"authorization": "Bearer " + payload["access_token"]})
            )
        for _ in range(int(extra[1]) if len(extra) > 1 else 0):
            store.record_usage(name, "web", 7, 5)
    httpd = AccountsService.server(oauth, 0)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    print(
        json.dumps(
            {
                "port": httpd.server_address[1],
                "refresh": refresh,
                "sessions": session_ids,
                "users": user_ids,
            }
        ),
        flush=True,
    )
    sys.stdin.read()
    return 0


if __name__ == "__main__":
    sys.exit(main())
