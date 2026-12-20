"""A real `AccountsOauth` on loopback for `ragon-rs/chat/tests/accounts_live.rs`.

Usage: serve_accounts.py <state dir> [<root holding dreamference>]; with a root, the
served `dreamference` must be the one under it (never an older installed copy). Creates the user `ada`, registers a node (the service key a
bridge redeems with) and prints one JSON line `{"gate", "user_key", "service_key"}`, then serves
until killed. Every answer comes from `AccountsOauth.handle`, except `/ragon/v1/info`, which the node's gate serves.
"""

import json
import sys
import tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import dreamference
from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsStore
from dreamference.accounts.accounts_service import AccountsService

NODE = "0f8e1c52-aaaa-bbbb-cccc-123456789abc"


def main() -> None:
    if len(sys.argv) > 2 and sys.argv[2]:
        root = Path(sys.argv[2]).resolve()
        if root not in Path(dreamference.__file__).resolve().parents:
            sys.exit(f"dreamference is {dreamference.__file__}, not under {root}")
    state = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp())
    state.mkdir(parents=True, exist_ok=True)
    store = AccountsStore(state / "a.db", primary_name="box", audit_sink=lambda _line: None)
    signer = AccountsJwt(state / "k.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    store.create_user("ada", "pw-ada-123")
    user_key = store.mint_key("ada", "k")
    _, _, node = oauth.handle(
        "POST", "/ragon/v1/nodes", {"content-type": "application/json"}, json.dumps({"node_id": NODE}).encode()
    )

    class Handler(BaseHTTPRequestHandler):
        def serve(self) -> None:
            size = int(self.headers.get("content-length") or 0)
            body = self.rfile.read(size) if size else b""
            headers = {name.lower(): value for name, value in self.headers.items()}
            if self.path == "/ragon/v1/info":
                # The node's gate serves this (`ModelGate.node_info`), not AccountsOauth: the one
                # stand-in here, so a launcher command can see a node with accounts.
                info = {"node_id": NODE, "name": "box", "primary_id": NODE, "primary_name": "box"}
                status, extra, payload = 200, {}, {**info, "issuer": AccountsService.issuer("box"), "accounts": True}
            else:
                status, extra, payload = oauth.handle(self.command, self.path, headers, body)
            data = json.dumps(payload).encode()
            self.send_response(status)
            for name, value in extra.items():
                self.send_header(name, value)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = do_POST = do_DELETE = serve

        def log_message(self, *_args: object) -> None:
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    gate = f"http://127.0.0.1:{server.server_address[1]}"
    print(json.dumps({"gate": gate, "user_key": user_key, "service_key": node["key"]}), flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
