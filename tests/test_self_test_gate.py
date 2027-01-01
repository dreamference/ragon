"""Four facts about the built agent server that the bridges' self-test rests on (tracker #6846).

Piece 0 of specs/DREAMFERENCE_RAGON_CHAT.md, ST-L. The launcher and its app-server are the built
product; the model and the gate before it are one stand-in. A run is an ephemeral thread with the
settings of ST-5. Each test also looks at a person's thread, or at a run without the rule, and must
see there what it does not see in the run.

Run with `RAGON_BIN` naming a built `ragon`; `RAGON_RELEASE_GATE=1` turns a missing binary into a
failure.
"""

import json
import os
import shutil
import sys
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import suppress
from http.server import ThreadingHTTPServer
from pathlib import Path

import pytest

from tests.built_ragon import scratch_folder
from tests.test_automation_run_one_real_app_server import StandIn, event
from tests.test_heartbeat_real_app_server import RAGON, AppServer

QUESTION = "What is 40 plus 23? Answer with the number only."
ANSWER = "sixty-three-by-the-stand-in"
TICKET = "ticket-of-the-run-6846"
RUN_ID = "run-id-6846"
PERSON = "Remember the word heron."
METADATA = {"ragon_class": "background", "ragon_self_test": TICKET}
# What ST-5 adds to `thread/start`. `notify` is a hook of the older kind, with a key of its own. Each
# key is written out: a table `features` would replace all that the launcher sets under that name.
SETTINGS = {
    "features.hooks": False,
    "features.apps": False,
    "features.memories": False,
    "features.plugins": False,
    "notify": [],
}
WAIT_S = 60
TOOLS = ("function_call", "custom_tool_call", "local_shell_call")

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="needs a ragon built on this machine"),
]


def message(text: str) -> dict:
    """An answer without a tool call."""
    content = [{"type": "output_text", "text": text, "annotations": []}]
    return {"type": "message", "id": "msg-1", "role": "assistant", "content": content}


def function_call(name: str, arguments: dict) -> dict:
    """A call of an ordinary tool."""
    call = {"id": "fc-1", "call_id": "call-1", "name": name, "arguments": json.dumps(arguments)}
    return {"type": "function_call", **call}


class GateServer(ThreadingHTTPServer):
    """What the stand-in saw, and what it is to answer."""

    def __init__(self) -> None:
        super().__init__(("127.0.0.1", 0), Gate)
        self.requests: list[str] = []
        # For the question, one after the other; then `ANSWER`.
        self.answers: list[dict] = []
        self.takes_tools_out = False
        self.asked, self.go_on = threading.Event(), threading.Event()
        self.go_on.set()


class Gate(StandIn):
    """The model, with the gate's rule for a ticket before it: no tool call is passed on."""

    server: GateServer

    def do_POST(self) -> None:  # noqa: N802
        """Records the request and gives the next answer."""
        body = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
        server = self.server
        server.requests.append(body)
        ours = QUESTION in body
        if ours:
            server.asked.set()
            server.go_on.wait(WAIT_S)
        text = ANSWER if ours else "I will."
        item = server.answers.pop(0) if ours and server.answers else message(text)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(event("response.created", response={"id": "resp-1"}))
        if item["type"] in TOOLS and server.takes_tools_out:
            error = {"code": "self_test_tool", "message": "a self-test asks for no tool"}
            failed = {"id": "resp-1", "status": "failed", "error": error}
            self.wfile.write(event("response.failed", response=failed))
            return
        usage = {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}
        self.wfile.write(event("response.output_item.added", output_index=0, item=item))
        self.wfile.write(event("response.output_item.done", output_index=0, item=item))
        self.wfile.write(event("response.completed", response={"id": "resp-1", "usage": usage}))


class Node:
    """A person's home with a built app-server on it, and the stand-in that it asks."""

    def __init__(self, base: Path) -> None:
        self.home, self.marks = base / "home", base / "marks"
        self.folder = self.home / "self-test" / RUN_ID
        self.folder.mkdir(parents=True)
        self.marks.mkdir()
        self.gate = GateServer()
        threading.Thread(target=self.gate.serve_forever, daemon=True).start()
        self.env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(self.home),
            "CODEX_HOME": str(self.home),
            "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{self.gate.server_address[1]}",
            "DREAMFERENCE_CONFIG_PATH": str(base / "none.toml"),
            "DREAMFERENCE_RAGON_GMAIL": "false",
            "NO_COLOR": "1",
        }

    @property
    def requests(self) -> list[str]:
        """The bodies of the model requests so far."""
        return self.gate.requests

    def server(self) -> AppServer:
        """The built app-server, on the person's home."""
        return AppServer(RAGON, self.home, self.env)

    def start(self, server: AppServer, config: dict, *, ephemeral: bool = True, **more) -> str:
        """A new thread: a run in its folder, a person's thread in the home."""
        folder = self.folder if ephemeral else self.home
        asked = {"cwd": str(folder), "ephemeral": ephemeral, "config": config, **more}
        return server.request("thread/start", asked)["thread"]["id"]


def turn(server: AppServer, thread: str, text: str, **more) -> None:
    """Starts a turn."""
    asked = {"threadId": thread, "input": [{"type": "text", "text": text}], **more}
    server.request("turn/start", asked)


def ended(server: AppServer, thread: str) -> tuple[str, list[dict]]:
    """How the thread's turn ended, and what the app-server sent until then."""
    seen: list[dict] = []

    def is_end(sent: dict) -> bool:
        seen.append(sent)
        ours = sent.get("params", {}).get("threadId") == thread
        return ours and sent.get("method") == "turn/completed"

    return server.until("the end of the turn", is_end)["params"]["turn"]["status"], seen


def wait_for(what: str, wanted: Callable[[], object]) -> None:
    """Waits until `wanted` is true."""
    deadline = time.monotonic() + WAIT_S
    while not wanted():
        if time.monotonic() > deadline:  # No assertion: that would pass as the known failure.
            pytest.fail(f"never seen: {what}")
        time.sleep(0.1)


def completes(server: AppServer, thread: str) -> None:
    """Waits for the end of a turn that has to go well."""
    status = ended(server, thread)[0]
    if status != "completed":
        pytest.fail(f"the turn ended as {status}")


@pytest.fixture
def node() -> Iterator[Node]:
    """A node in a folder that is not under /tmp, where the app-server makes no helpers."""
    if not RAGON.is_file():
        reason = f"no built ragon at {RAGON}"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(reason)
        pytest.skip(reason)
    base = scratch_folder("self-test-gate-")
    made = Node(base)
    yield made
    made.gate.go_on.set()
    made.gate.shutdown()
    made.gate.server_close()
    shutil.rmtree(base, ignore_errors=True)


def without_ticket(bodies: list[str]) -> list[str]:
    """The requests whose turn metadata does not name the ticket."""

    def metadata(body: str) -> dict:
        sent = json.loads(body).get("client_metadata") or {}
        return json.loads(sent.get("x-codex-turn-metadata", "{}"))

    return [body for body in bodies if metadata(body).get("ragon_self_test") != TICKET]


def test_every_request_of_a_run_carries_the_ticket(node: Node) -> None:
    node.gate.answers = [function_call("exec_command", {"cmd": "true"})]
    with node.server() as server:
        run = node.start(server, SETTINGS)
        # A warm-up would come now: nothing waits for it, so it gets the time.
        time.sleep(3)
        assert node.requests == []
        turn(server, run, QUESTION, responsesapiClientMetadata=METADATA)
        assert ended(server, run)[0] == "completed"
        # The call and its result: a turn of more than one request.
        assert len(node.requests) >= 2
        assert without_ticket(node.requests) == []
        # A person's thread also makes requests of its own, for the memories; here they are seen.
        person = node.start(server, {}, ephemeral=False)
        turn(server, person, PERSON, responsesapiClientMetadata=METADATA)
        wait_for("a request beside a person's turn", lambda: without_ticket(node.requests))


def traces(node: Node, words: list[str]) -> dict[str, list[str]]:
    """What in the home holds or is named after one of the words, without the run's own folder."""
    found = {}
    for path in node.home.rglob("*"):
        name = str(path.relative_to(node.home))
        if path == node.folder:
            continue
        text = b""
        with suppress(FileNotFoundError):  # It went between the list and the look.
            if path.is_symlink():  # Some lead to the built program itself.
                text = os.fsencode(path.readlink())
            elif path.is_file():
                text = path.read_bytes()
        if hits := [word for word in words if word in name or word.encode() in text]:
            found[name] = hits
    return found


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #6846: logs_2.sqlite keeps rows with the id of an ephemeral thread",
)
def test_no_rollout_and_no_row_after_a_run(node: Node) -> None:
    gate = node.gate
    left = {}
    with node.server() as server:

        def person_is_on_disk() -> None:
            """Writes as a person. The log is written in order, so the run's rows are there too."""
            person = node.start(server, {}, ephemeral=False)
            turn(server, person, PERSON)
            completes(server, person)
            stores = {"logs_2.sqlite", "state_5.sqlite", "sessions"}

            def in_all_stores() -> bool:
                found = traces(node, [person])
                return all(any(name.startswith(store) for name in found) for store in stores)

            wait_for(f"a person's thread in {stores}", in_all_stores)

        run = node.start(server, SETTINGS)
        words = [run, RUN_ID, QUESTION, ANSWER, TICKET]
        gate.go_on.clear()
        turn(server, run, QUESTION, responsesapiClientMetadata=METADATA)
        wait_for("the run's request", gate.asked.is_set)
        # Before a person's thread starts: that one clears away the shell snapshots of others.
        left["asked"] = traces(node, words)
        person_is_on_disk()
        left["during"] = traces(node, words)
        gate.go_on.set()
        completes(server, run)
        person_is_on_disk()
        left["after"] = traces(node, words)
    left["closed"] = traces(node, words)
    assert {when: found for when, found in left.items() if found} == {}


def test_a_tool_call_never_reaches_the_agent_server(node: Node) -> None:
    mark = node.marks / "tool"
    command = f"touch {mark}"
    script = f"await tools.exec_command({json.dumps({'cmd': command})});"
    window = {"name": "window", "description": "A window tool.", "inputSchema": {"type": "object"}}
    calls = {
        "a command": function_call("exec_command", {"cmd": command}),
        "a script": {
            "type": "custom_tool_call",
            "id": "ct-1",
            "call_id": "call-1",
            "name": "exec",
            "input": script,
        },
        "a window tool": function_call("window", {}),
    }
    # Nobody has to allow anything, so that only the gate stands between the call and the file.
    free = {"approvalPolicy": "never", "sandbox": "danger-full-access", "dynamicTools": [window]}
    gate = node.gate
    with node.server() as server:

        def reached(call: dict, taken_out: bool) -> tuple[bool, str]:
            """Whether the call was executed or came to the window, and how the turn ended."""
            mark.unlink(missing_ok=True)
            # More calls than the app-server asks again after an error.
            gate.answers = [call] * (20 if taken_out else 1)
            gate.takes_tools_out = taken_out
            run = node.start(server, SETTINGS, **free)
            turn(server, run, QUESTION, responsesapiClientMetadata=METADATA)
            if call["name"] == "window" and not taken_out:
                asked = server.until("the call", lambda m: m.get("method") == "item/tool/call")
                server._send({"id": asked["id"], "result": {"contentItems": [], "success": True}})
                return True, ended(server, run)[0]
            status, seen = ended(server, run)
            sent = json.dumps(seen)
            shown = any(word in sent for word in ("item/tool/call", "commandExecution", "call-1"))
            return mark.exists() or shown, status

        for kind, call in calls.items():
            assert reached(call, taken_out=False) == (True, "completed"), kind
            assert reached(call, taken_out=True) == (False, "failed"), kind


def a_person_has_programs(node: Node) -> None:
    """Hooks, MCP servers, an app's server and a memory; each program leaves a file when it starts."""
    touch = {
        name: f'command = "/usr/bin/touch"\nargs = ["{node.marks / name}"]\n'
        for name in ("mcp", "app")
    }
    hooks = "".join(
        f'[[hooks.{name}]]\n[[hooks.{name}.hooks]]\ntype = "command"\n'
        f'command = "touch {node.marks / name}"\n'
        for name in ("SessionStart", "UserPromptSubmit", "Stop")
    )
    (node.home / "config.toml").write_text(
        f'notify = ["/usr/bin/touch", "{node.marks / "notify"}"]\n'
        f"{hooks}"
        f'[mcp_servers."own"]\n{touch["mcp"]}'
        f"[mcp_servers.ragon_gmail]\n{touch['app']}"
    )
    (node.home / "memories").mkdir()
    (node.home / "memories" / "memory_summary.md").write_text("v1\nThe bird is a heron-6846.\n")


def test_a_run_starts_no_hook_and_no_mcp_server(node: Node) -> None:
    a_person_has_programs(node)
    names = {"SessionStart", "UserPromptSubmit", "Stop", "notify", "mcp", "app"}

    def marks() -> set[str]:
        return {path.name for path in node.marks.iterdir()}

    def asks(server: AppServer, config: dict) -> str:
        """One turn of an ephemeral thread; its request."""
        node.requests.clear()
        thread = node.start(server, {"bypass_hook_trust": True, **config})
        turn(server, thread, QUESTION, responsesapiClientMetadata=METADATA)
        assert ended(server, thread)[0] == "completed"
        return next(body for body in node.requests if QUESTION in body)

    with node.server() as server:
        # There is no one key for all MCP servers: each is switched off by its name.
        known = server.request("config/read", {"cwd": str(node.folder)})["config"]["mcp_servers"]
        assert {"own", "ragon_gmail"} <= set(known)
        servers = {f"mcp_servers.{name}.enabled": False for name in known}
        request = asks(server, {**SETTINGS, **servers})
        assert "heron-6846" not in request
        assert "browser_open" not in request
    # The app-server has ended, and with it whatever it was still starting.
    assert marks() == set()
    with node.server() as server:
        request = asks(server, {})
        assert "heron-6846" in request
        assert "browser_open" in request
        wait_for(f"all of {names}", lambda: marks() == names)
