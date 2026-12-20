"""A real accounts service on loopback for the chat pairing test.

Usage: accounts_host.py <state-dir>. Prints one JSON line (port, user key, machine service key,
node id) and then serves until killed.
"""

import json
import sys
from pathlib import Path

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsStore
from dreamference.accounts.accounts_service import AccountsService

NODE = "0f8e1c52-aaaa-bbbb-cccc-123456789abc"

state = Path(sys.argv[1])
state.mkdir(parents=True, exist_ok=True)
store = AccountsStore(state / "a.db", primary_name="box", audit_sink=lambda _line: None)
signer = AccountsJwt(state / "k.pem", AccountsService.issuer("box"), "node-1", "box")
oauth = AccountsOauth(store, signer)
store.create_user("alice", "pw-alice-1")
user_key = store.mint_key("alice", "k")
_status, _headers, node = oauth.handle(
    "POST",
    "/ragon/v1/nodes",
    {"content-type": "application/json"},
    json.dumps({"node_id": NODE}).encode(),
)
server = AccountsService.server(oauth, 0)
print(json.dumps({"port": server.server_address[1], "user_key": user_key, "service_key": node["key"]}), flush=True)
server.serve_forever()
