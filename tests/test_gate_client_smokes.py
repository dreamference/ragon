"""Four real clients, unmodified, against a node front with a recorded back end (CA16, CL-58, CL-59).

The upstream Codex CLI, Cline, Continue and OpenHands each run one scripted task through the gate:
read a file, edit it, run its test. The engine's part is recorded (what it answers after each tool
result), the client's part is its own: its prompt, its tools, its parser and its files. Installed
by `tests/client_smokes/install.sh DIR`; without `RAGON_CLIENT_SMOKES=DIR` the file skips.
"""

import asyncio
import json
import os
import subprocess
import sys
import threading
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, RecordedEngine, chunks, completion

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.vllm_server.model_gate_service import ModelGateService

CLIENTS = Path(os.environ.get("RAGON_CLIENT_SMOKES", "/nonexistent"))
PROGRAMS = CLIENTS / "npm/node_modules/.bin"
TIMEOUT_S = 60
TASK = "calc.py has a bug: test_calc.py fails. Fix calc.py, then run python3 test_calc.py."
DONE = "Fixed calc.py; the test passes."
BROKEN = "def add(a, b):\n    return a - b\n"
FIXED = "def add(a, b):\n    return a + b\n"
CHECK = "from calc import add\n\nassert add(2, 3) == 5\nprint('test' + ' green')\n"
GREEN = "test green"
RISK = {"security_risk": "LOW", "summary": "work on calc.py"}

if not CLIENTS.is_dir():
    assert "RAGON_CLIENT_SMOKES" not in os.environ, f"no clients in {CLIENTS}"
    pytest.skip("the clients are not installed", allow_module_level=True)


class Node:
    """The gate with an accounts service, one user's key, and a script for the engine."""

    def __init__(self, folder, steps, gaps):
        self.steps = steps
        self.asked = []  # the tools called so far
        self.results = []  # what the client sent back for them
        self.engine = RecordedEngine().start()
        self.engine.server.chat = self.chat
        self.engine.server.responses = self.respond
        state = folder / "gate"
        state.mkdir()
        (state / "node.json").write_text(json.dumps({"openai_api_gaps": gaps}))
        (state / "auth.json").write_text(json.dumps({"enforce": True}))
        store = AccountsStore(folder / "a" / "accounts.db", primary_name="b", audit_sink=[].append)
        store.create_user("t-alice", "correct horse battery staple")
        self.key = store.mint_key("t-alice")
        self.accounts = AccountsService.server(AccountsService.build(store), port=0)
        threading.Thread(target=self.accounts.serve_forever, daemon=True).start()
        self.loop = asyncio.new_event_loop()
        self.service = ModelGateService(
            ("127.0.0.1", 0),
            ("127.0.0.1", self.engine.port),
            str(state),
            accounts=("127.0.0.1", self.accounts.server_address[1]),
        )
        port = self.loop.run_until_complete(self.service.start())
        self.url = f"http://127.0.0.1:{port}/v1"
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


def codex(node, home):
    settings = home / ".codex" / "config.toml"
    settings.parent.mkdir()
    settings.write_text(
        f'model = "{MODEL}"\nmodel_provider = "node"\n[model_providers.node]\nname = "node"\n'
        f'base_url = "{node.url}"\nwire_api = "responses"\nenv_key = "NODE_KEY"\n'
    )
    options = ["exec", "--skip-git-repo-check", "--dangerously-bypass-approvals-and-sandbox"]
    return [PROGRAMS / "codex", *options], {"NODE_KEY": node.key}


def cline(node, home):
    sign_in = ["auth", "-p", "openai", "-k", node.key, "-m", MODEL, "-b", node.url]
    assert run([PROGRAMS / "cline", *sign_in], home, home).returncode == 0
    options = ["-P", "openai", "-m", MODEL, "--auto-approve", "true", "--json"]
    return [PROGRAMS / "cline", *options], {"CLINE_TRUST_WORKSPACE": "1"}


def continue_cli(node, home):
    settings = home / "config.yaml"
    settings.write_text(
        "name: node\nversion: 1.0.0\nschema: v1\nmodels:\n  - name: node\n    provider: openai\n"
        f"    model: {MODEL}\n    apiBase: {node.url}\n    apiKey: {node.key}\n"
        "    roles: [chat]\n    capabilities: [tool_use]\n"
    )
    return [PROGRAMS / "cn", "-p", "--auto", "--config", settings], {
        "CONTINUE_TELEMETRY_ENABLED": "0"
    }


def openhands(node, home):
    options = ["--headless", "--json", "--override-with-envs", "-t"]
    return [CLIENTS / "python/bin/openhands", *options], {
        "LLM_API_KEY": node.key,
        "LLM_BASE_URL": node.url,
        "LLM_MODEL": f"openai/{MODEL}",
    }


def steps(client, repo):
    """The calls the engine makes: read the file, edit it, run the test, with the client's tools."""
    calc = str(repo / "calc.py")
    patch = "*** Begin Patch\n*** Update File: calc.py\n@@\n-    return a - b\n+    return a + b\n"
    old, new = "return a - b", "return a + b"
    run = "python3 test_calc.py"
    return {
        codex: [
            ("exec_command", {"cmd": "cat calc.py"}),
            ("exec_command", {"cmd": f"apply_patch <<'EOF'\n{patch}*** End Patch\nEOF"}),
            ("exec_command", {"cmd": run}),
        ],
        cline: [
            ("read_files", {"files": [{"path": calc}]}),
            ("editor", {"path": calc, "old_text": old, "new_text": new}),
            ("run_commands", {"commands": [run]}),
            ("submit_and_exit", {"summary": DONE, "verified": True}),
        ],
        continue_cli: [
            ("Read", {"filepath": calc}),
            ("Edit", {"file_path": calc, "old_string": old, "new_string": new}),
            ("Bash", {"command": run}),
        ],
        openhands: [
            ("file_editor", {"command": "view", "path": calc, **RISK}),
            (
                "file_editor",
                {"command": "str_replace", "path": calc, "old_str": old, "new_str": new, **RISK},
            ),
            ("terminal", {"command": run, **RISK}),
            ("finish", {"message": DONE, "summary": "done"}),
        ],
    }[client]


@pytest.mark.parametrize("gaps", [True, False], ids=["on", "off"])
@pytest.mark.parametrize("client", [codex, cline, continue_cli, openhands])
def test_a_client_reads_edits_and_runs_a_test_through_the_node(client, gaps, tmp_path):
    repo, home = tmp_path / "repo", tmp_path / "home"
    for folder in (repo, home):
        folder.mkdir()
    (repo / "calc.py").write_text(BROKEN)
    (repo / "test_calc.py").write_text(CHECK)
    node = Node(tmp_path, steps(client, repo), gaps)
    try:
        command, more = client(node, home)
        done = run([*command, TASK], home, repo, more)
    finally:
        node.stop()
    output = (done.stdout + done.stderr)[-3000:]
    assert done.returncode == 0, output
    assert (repo / "calc.py").read_text() == FIXED, output
    read, _, tested = [json.dumps(result) for result in node.results[:3]]
    assert "return a - b" in read
    assert GREEN in tested
    assert node.asked == [step[0] for step in node.steps]
    route = "/v1/responses" if client is codex else "/v1/chat/completions"
    assert {path for path, _, body in node.engine.seen if body is not None} == {route}
