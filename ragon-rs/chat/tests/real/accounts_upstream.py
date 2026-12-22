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
from typing import Final

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.accounts.accounts_bindings import AccountsBindings

CHATS: Final = {"alice": "7", "bob": "8"}
PROBE: Final = "probe"
UNBIND: Final = "unbind"


def _emit(payload: dict[str, object]) -> None:
    json.dump(payload, sys.stdout)
    sys.stdout.write("\n")
    sys.stdout.flush()


def _main() -> int:
    mode, state = sys.argv[1], Path(sys.argv[2])
    state.mkdir(parents=True, exist_ok=True)
    store = AccountsStore(state / "accounts.db", primary_name="box")
    bindings = AccountsBindings(store)
    if mode == PROBE:
        _emit({"ok": store.verify_key(sys.argv[3]) is not None})
        return 0
    if mode == UNBIND:
        user = store.user_by_name(sys.argv[3])
        _emit({"ok": bindings.remove(user["user_id"], sys.argv[4])})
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
    _emit({"port": httpd.server_address[1], "users": users})
    sys.stdin.read()
    return 0


if __name__ == "__main__":
    sys.exit(_main())
