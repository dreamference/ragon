"""Serve the accounts service and model gate for the Desktop account tests.

Both listen on disposable loopback ports and keep state under the test's HOME.
The first argument is the discovery stub's port. The gate URL is written to stdout.
The second, if given, is a private folder: it gets the names and passwords of one account of each kind,
an admin, a user, and one whose password an admin reset (`<kind>-user`, `<kind>-pass`).
The gate speaks HTTPS with the node's own certificate, and its issuer is that address: no sign-in goes
anywhere else, and the launcher remembers the authority once somebody confirmed it.
"""

import asyncio
import json
import secrets
import socket
import sys
import threading
from pathlib import Path

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate
from dreamference.vllm_server.model_gate_service import NODE_FILE, ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

HOST = "127.0.0.1"


def add_accounts(store: AccountsStore, creds: Path) -> None:
    """Create the throwaway accounts and write their credentials for the spec to read."""
    kinds = ("admin", "user", "reset")  # a node's first account is its admin
    passwords = {kind: secrets.token_hex(9) for kind in kinds}
    for kind, password in passwords.items():
        store.create_user(f"t-e2e-{kind}", password)
    passwords["reset"] = store.reset_password("t-e2e-reset")
    for kind, password in passwords.items():
        (creds / f"{kind}-user").write_text(f"t-e2e-{kind}")
        (creds / f"{kind}-pass").write_text(password)


async def serve(upstream_port: int, creds: Path | None = None) -> None:
    """Start the disposable node and publish its gate URL to the test process."""
    # The first account updates this machine's mDNS advertisement, the one thing outside $HOME.
    NodeServiceFile.service_path = Path.home() / "ragon-node.service"
    NodeIdentity.ensure()
    store = AccountsStore(primary_name=socket.gethostname().split(".", 1)[0])
    if creds:
        add_accounts(store, creds)
    with socket.socket() as probe:
        probe.bind((HOST, 0))
        port = probe.getsockname()[1]
    issuer = f"https://{HOST}:{port}"

    class HttpsAccounts(AccountsService):
        """The normal accounts service, naming this gate's address as its issuer."""

        @classmethod
        def issuer(cls, primary_name: str) -> str:
            return issuer

    tls_dir = str(ModelGateTls.ensure(names=["localhost"]))
    accounts = HttpsAccounts.server(HttpsAccounts.build(store), 0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    GATE_DIR.mkdir(parents=True, exist_ok=True)
    ModelGate.write_node_info()
    (GATE_DIR / NODE_FILE).write_text(json.dumps({**ModelGate.node_info(), "issuer": issuer}))
    ModelGate.write_auth_settings()
    gate = ModelGateService(
        (HOST, port),
        (HOST, upstream_port),
        str(GATE_DIR),
        accounts=(HOST, accounts.server_address[1]),
        tls_dir=tls_dir,
    )
    port = await gate.start()
    sys.stdout.write(f"GATE https://{HOST}:{port}\n")
    sys.stdout.flush()
    await asyncio.Event().wait()


if __name__ == "__main__":
    creds_dir = Path(sys.argv[2]) if len(sys.argv) > 2 else None  # noqa: PLR2004
    asyncio.run(serve(int(sys.argv[1]), creds_dir))
