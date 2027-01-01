"""A real accounts service and a real model gate on loopback, for the desktop's real-node tests.

Run with HOME set to the scratch node (`ragon-admin node id` and `node primary --self` done there):
starts the shipped `AccountsService` over the node's own accounts store, and the shipped
`ModelGateService` in front of it (its upstream answers only the model list: no model, no GPU), with the node document `ModelGate.node_info()` writes. Prints one JSON line
`{"port": N, "accounts": M}` and serves until its standard input closes.
  python gate.py <state dir>
"""
import asyncio
import json
import socket
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from dreamference.vllm_server.model_gate_service import NODE_FILE, ModelGateService


class Models(BaseHTTPRequestHandler):
    """The model server behind the gate: only its model list. Account flows never ask it for a turn."""

    def do_GET(self):  # noqa: N802
        body = json.dumps({"object": "list", "data": [{"id": "e2e-model", "object": "model", "max_model_len": 262144}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def main() -> int:
    state = Path(sys.argv[1])
    (state / "gate").mkdir(parents=True, exist_ok=True)
    store = AccountsStore(AccountsStore.default_path(), primary_name=socket.gethostname().split(".", 1)[0])
    # The node's own CA and certificate, made by the shipped producer. The gate and `ragon web` serve HTTPS
    # with them: a node with accounts is signed in to over HTTPS only.
    tls = ModelGateTls.ensure(names=["localhost", "127.0.0.1"])
    (state / "gate" / NODE_FILE).write_text(json.dumps(ModelGate.node_info()) + "\n")
    # The tokens' issuer is the gate's own loopback origin, the one the node's config names (the shipped
    # service issues `https://<host>.local:8000`, a name this scratch machine does not own).
    probe = socket.socket()
    probe.bind(("127.0.0.1", 0))
    gate_port = probe.getsockname()[1]
    probe.close()
    AccountsService.issuer = classmethod(lambda cls, primary_name: f"https://127.0.0.1:{gate_port}")  # type: ignore[method-assign]
    accounts = AccountsService.server(AccountsService.build(store), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    models = ThreadingHTTPServer(("127.0.0.1", 0), Models)
    threading.Thread(target=models.serve_forever, daemon=True).start()
    loop = asyncio.new_event_loop()
    service = ModelGateService(("127.0.0.1", gate_port), ("127.0.0.1", models.server_address[1]), str(state / "gate"), accounts=("127.0.0.1", accounts.server_address[1]), tls_dir=str(tls))
    port = loop.run_until_complete(service.start())
    threading.Thread(target=loop.run_forever, daemon=True).start()
    print(json.dumps({"port": port, "accounts": accounts.server_address[1]}), flush=True)
    sys.stdin.read()
    return 0


if __name__ == "__main__":
    sys.exit(main())
