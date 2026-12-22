# A node with accounts on and no account yet, for account-gate.real.test.ts: the shipped accounts
# service behind the shipped model gate, both on free loopback ports, everything they keep under
# $HOME (a scratch home the test makes; it must be set before this starts). The only argument is
# the model server's port. Prints the gate's URL once it serves, then serves until killed.

import asyncio
import socket
import sys
import threading
from pathlib import Path

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate
from dreamference.vllm_server.model_gate_service import ModelGateService


async def serve(upstream_port: int) -> None:
    # The first account updates this machine's mDNS advertisement, the one thing outside $HOME.
    NodeServiceFile.service_path = Path.home() / "ragon-node.service"
    NodeIdentity.ensure()
    store = AccountsStore(primary_name=socket.gethostname().split(".", 1)[0])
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
    print(f"GATE http://127.0.0.1:{port}", flush=True)
    await asyncio.Event().wait()


if __name__ == "__main__":
    asyncio.run(serve(int(sys.argv[1])))
