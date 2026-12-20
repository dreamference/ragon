"""The real accounts service for the messenger end-to-end tests (tests/real_web.rs).

Starts the shipped `AccountsService` over a fresh store with two users, binds one Telegram chat to
each through the shipped `AccountsBindings`, prints one JSON line
`{"port": N, "users": {name: {"user_id": ..., "binding_id": ..., "key": ...}}}` and serves until its
stdin closes.

    accounts_upstream.py serve STORE_DIR
    accounts_upstream.py probe STORE_DIR KEY      -> {"ok": bool}: does the store still accept KEY
    accounts_upstream.py unbind STORE_DIR USER ID -> removes the binding through the service's own code
"""

import json
import sys
import threading
from pathlib import Path

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.accounts.accounts_bindings import AccountsBindings

CHATS = {"alice": "7", "bob": "8"}


def main() -> int:
    mode, state = sys.argv[1], Path(sys.argv[2])
    state.mkdir(parents=True, exist_ok=True)
    store = AccountsStore(state / "accounts.db", primary_name="box")
    bindings = AccountsBindings(store)
    if mode == "probe":
        print(json.dumps({"ok": store.verify_key(sys.argv[3]) is not None}))
        return 0
    if mode == "unbind":
        user = store.user_by_name(sys.argv[3])
        print(json.dumps({"ok": bindings.remove(user["user_id"], sys.argv[4])}))
        return 0
    users = {}
    for name, chat in CHATS.items():
        store.create_user(name, f"{name}-pw-123456")
        user = store.user_by_name(name)
        bound = bindings.bind(user, "telegram", chat)
        users[name] = {"user_id": user["user_id"], "binding_id": bound["id"], "key": bound["key"]}
    oauth = AccountsService.build(store)
    httpd = AccountsService.server(oauth, 0)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    print(json.dumps({"port": httpd.server_address[1], "users": users}), flush=True)
    sys.stdin.read()
    return 0


if __name__ == "__main__":
    sys.exit(main())
