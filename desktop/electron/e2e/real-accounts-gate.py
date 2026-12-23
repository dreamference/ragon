"""Serve the accounts service and model gate for the Desktop account tests.

Both listen on disposable loopback ports and keep state under the test's HOME.
The first argument is the discovery stub's port. The gate URL is written to stdout.
The second, if given, is a private folder: it gets the names and passwords of one account of each kind,
an admin, a user, and one whose password an admin reset (`<kind>-user`, `<kind>-pass`).
"""

import asyncio
import secrets
import socket
import sys
import threading
from pathlib import Path

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate
from dreamference.vllm_server.model_gate_service import ModelGateService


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
    accounts = AccountsService.server(AccountsService.build(store), 0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    GATE_DIR.mkdir(parents=True, exist_ok=True)
    ModelGate.write_node_info()
    ModelGate.write_auth_settings()
    gate = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", upstream_port),
        str(GATE_DIR),
        accounts=("127.0.0.1", accounts.server_address[1]),
    )
    port = await gate.start()
    sys.stdout.write(f"GATE http://127.0.0.1:{port}\n")
    sys.stdout.flush()
    await asyncio.Event().wait()


if __name__ == "__main__":
    asyncio.run(serve(int(sys.argv[1]), Path(sys.argv[2]) if len(sys.argv) > 2 else None))  # noqa: PLR2004
