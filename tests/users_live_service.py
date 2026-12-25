"""The real accounts service for `ragon-rs/tests/auth_users_live.rs`: serves until stdin closes.

Prints one JSON line with its address, the admin's access token and password.
"""

import json
import sys
import threading
from pathlib import Path

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore

PASSWORD = "first-password-long-enough"


def main(folder: Path) -> None:
    """Serves a store with the admin `alice` and the user `bob`."""
    store = AccountsStore(folder / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(folder / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    alice = store.create_user("alice", PASSWORD)
    store.create_user("bob", "second-password-long-enough")
    oauth = AccountsOauth(store, signer, log=lambda _l: None)
    service = AccountsService.server(oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    tokens = oauth.new_session(alice, "ragon", "test")
    up = {
        "url": f"http://127.0.0.1:{service.server_address[1]}",
        "token": tokens["access_token"],
        "password": PASSWORD,
    }
    sys.stdout.write(json.dumps(up) + "\n")
    sys.stdout.flush()
    sys.stdin.read()
    service.shutdown()


if __name__ == "__main__":
    main(Path(sys.argv[1]))
