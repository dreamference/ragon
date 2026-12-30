"""A node front for real clients: the gate, an accounts service with one user, a scripted engine.

Shared by `test_gate_client_smokes.py` and `test_gate_claude_sessions.py`, whose clients each fix
the same small repository. `settings` is what the front reads from its `node.json`.
"""

import asyncio
import json
import os
import sqlite3
import subprocess
import threading
from contextlib import closing

from recorded_engine import RecordedEngine, chunks, completion

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.node.node_identity import NodeIdentity
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

TIMEOUT_S = 60
USER = "t-alice"
PASSWORD = "correct horse battery staple"
TASK = "calc.py has a bug: test_calc.py fails. Fix calc.py, then run python3 test_calc.py."
DONE = "Fixed calc.py; the test passes."
BROKEN = "def add(a, b):\n    return a - b\n"
FIXED = "def add(a, b):\n    return a + b\n"
CHECK = "from calc import add\n\nassert add(2, 3) == 5\nprint('test' + ' green')\n"
GREEN = "test green"


class Node:
    """The gate with an accounts service, one user's key, and a script for the engine."""

    def __init__(self, folder, steps, settings, *, tls=False):
        self.steps = steps
        self.asked = []  # the tools called so far
        self.results = []  # what the client sent back for them
        self.engine = RecordedEngine().start()
        self.engine.server.chat = self.chat
        self.engine.server.responses = self.respond
        state = folder / "gate"
        state.mkdir()
        tls_dir = ModelGateTls.ensure(state / "tls", ["localhost"]) if tls else None
        self.fingerprint = (
            ModelGateTls.fingerprint((tls_dir / "ca.pem").read_bytes()) if tls_dir else None
        )
        if tls:
            # The accounts service signs for the node ID in the test's isolated home.
            settings = {**settings, "node_id": NodeIdentity.ensure()}
        (state / "node.json").write_text(json.dumps(settings))
        (state / "auth.json").write_text(json.dumps({"enforce": True}))
        store = AccountsStore(folder / "a" / "accounts.db", primary_name="b", audit_sink=[].append)
        store.create_user(USER, PASSWORD)
        self.key = store.mint_key(USER)
        self.database = folder / "a" / "accounts.db"
        self.accounts = AccountsService.server(AccountsService.build(store), port=0)
        threading.Thread(target=self.accounts.serve_forever, daemon=True).start()
        self.loop = asyncio.new_event_loop()
        self.service = ModelGateService(
            ("127.0.0.1", 0),
            ("127.0.0.1", self.engine.port),
            str(state),
            tls_dir=str(tls_dir) if tls_dir else None,
            accounts=("127.0.0.1", self.accounts.server_address[1]),
        )
        port = self.loop.run_until_complete(self.service.start())
        self.address = f"{self.service.listen[0]}:{port}"
        scheme = "https" if tls else "http"
        self.origin = f"{scheme}://{self.address}"
        self.url = f"{self.origin}/v1"
        self.thread = threading.Thread(target=self.loop.run_forever, daemon=True)
        self.thread.start()

    def next_step(self, tools, results):
        """The call that follows the tool results so far; None once the script is done."""
        if len(results) > len(self.results):
            self.results = results
        if len(results) == len(self.steps) or not tools:  # no tools: a side request, a title say
            return None
        name, given = self.steps[len(results)]
        assert name in tools, tools
        if len(self.asked) == len(results):
            self.asked.append(name)
        return name, given

    def chat(self, body):
        tools = [tool["function"]["name"] for tool in body.get("tools") or []]
        results = [m["content"] for m in body["messages"] if m["role"] == "tool"]
        step = self.next_step(tools, results)
        said, finish = {"content": DONE}, "stop"
        if step is not None:
            call = {"name": step[0], "arguments": json.dumps(step[1])}
            call = {"index": 0, "id": f"call_{len(results)}", "type": "function", "function": call}
            said, finish = {"tool_calls": [call]}, "tool_calls"
        return (chunks if body.get("stream") else completion)(said, finish=finish)

    def respond(self, body):
        tools = [tool.get("name") for tool in body.get("tools") or []]
        items = body["input"] if isinstance(body["input"], list) else []
        results = [i["output"] for i in items if i.get("type", "").endswith("_call_output")]
        step = self.next_step(tools, results)
        if step is None:
            text = {"type": "output_text", "text": DONE, "annotations": []}
            message = {"id": "m", "type": "message", "role": "assistant", "status": "completed"}
            return [{**message, "content": [text]}]
        item = {"id": f"i{len(results)}", "call_id": f"call_{len(results)}", "name": step[0]}
        return [{**item, "type": "function_call", "arguments": json.dumps(step[1])}]

    def key_names(self):
        with closing(sqlite3.connect(self.database)) as db:
            return [name for (name,) in db.execute("SELECT key_name FROM keys")]

    def revoke_keys(self):
        """Revokes every key; the gate forgets what it knew of them."""
        with closing(sqlite3.connect(self.database)) as db, db:
            db.execute("UPDATE keys SET revoked = 1 WHERE revoked IS NULL")
        self.service.auth.cache.clear()

    def stop(self):
        self.loop.call_soon_threadsafe(self.service.server.close)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(10)
        self.accounts.shutdown()
        self.accounts.server_close()
        self.engine.stop()


def run(command, home, folder, more=None):
    """Runs a client's command with a home of its own and nothing of the machine's settings."""
    env = {"HOME": str(home), "PATH": os.environ["PATH"], "TERM": "dumb", "LANG": "C.UTF-8"}
    return subprocess.run(
        [str(part) for part in command],
        cwd=folder,
        env={**env, **(more or {})},
        capture_output=True,
        text=True,
        timeout=TIMEOUT_S,
        stdin=subprocess.DEVNULL,
        check=False,
    )
