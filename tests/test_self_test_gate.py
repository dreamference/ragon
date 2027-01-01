"""Four facts about the built agent server that the bridges' self-test rests on (tracker #6846).

Piece 0 of specs/DREAMFERENCE_RAGON_CHAT.md, ST-L. The launcher and its app-server are the built
product; the model and the gate before it are one stand-in. A run is an ephemeral thread with the
settings of ST-5. Each test also looks at a person's thread, or at a run without the rule, and must
see there what it does not see in the run. The person's home is a git repository, and the run's folder
lies in it.

Run with `RAGON_BIN` naming a built `ragon`; `RAGON_RELEASE_GATE=1` turns a missing binary into a
failure.
"""

import json
import multiprocessing
import os
import shutil
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from http.server import ThreadingHTTPServer
from multiprocessing.connection import Connection
from pathlib import Path
from typing import NamedTuple

import pytest

from tests.built_ragon import scratch_folder
from tests.self_test_server import isolated
from tests.test_automation_run_one_real_app_server import StandIn, event
from tests.test_heartbeat_real_app_server import RAGON, AppServer

QUESTION = "What is 40 plus 23? Answer with the number only."
ANSWER = "sixty-three-by-the-stand-in"
TICKET = f"rst-{os.urandom(16).hex()}"
PERSON = "Remember the word heron."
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


class Asked(NamedTuple):
    """A model request."""

    authorization: str
    body: str


class GateServer(ThreadingHTTPServer):
    """What the stand-in saw, and what it is to answer."""

    def __init__(self) -> None:
        super().__init__(("127.0.0.1", 0), Gate)
        self.requests: list[Asked] = []
        # The paths of all other requests.
        self.looks: list[str] = []
        # For the question, one after the other; then `ANSWER`.
        self.answers: list[dict] = []
        self.takes_tools_out = False
        self.asked, self.go_on = threading.Event(), threading.Event()
        self.go_on.set()


class Gate(StandIn):
    """The model, with the gate's rule for a ticket before it: no tool call is passed on."""

    server: GateServer

    def do_GET(self) -> None:  # noqa: N802
        """Records the path and answers as the model does."""
        self.server.looks.append(self.path)
        super().do_GET()

    def do_POST(self) -> None:  # noqa: N802
        """Records the request and gives the next answer."""
        body = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
        server = self.server
        server.requests.append(Asked(self.headers.get("Authorization", ""), body))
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


class Run:
    """A run that has started: its app-server, its id, and what starts a thread and a turn in it."""

    def __init__(self, server: AppServer, run_id: str) -> None:
        self.server, self.run_id = server, run_id

    def start(self, folder: Path, **more) -> str:
        """The run's thread."""
        asked = {"cwd": str(folder), "ephemeral": True, **more}
        return self.server.request("thread/start", asked)["thread"]["id"]

    def turn(self, thread: str) -> None:
        """Asks the question."""
        turn(self.server, thread, QUESTION)


class Node:
    """A person's home, a built app-server for it or for a run, and the stand-in that they ask."""

    def __init__(self, base: Path) -> None:
        self.base, self.person, self.marks = base, base / "person", base / "marks"
        self.home = self.person / ".codex"
        (self.home / "self-test").mkdir(parents=True)
        self.marks.mkdir()
        subprocess.run(["git", "init", "-q", str(self.person)], check=True)
        self.began = time.time()
        self.gate = GateServer()
        threading.Thread(target=self.gate.serve_forever, daemon=True).start()
        self.host = f"http://127.0.0.1:{self.gate.server_address[1]}"
        self.env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(self.person),
            "CODEX_HOME": str(self.home),
            "DREAMFERENCE_VLLM_HOST": self.host,
            "DREAMFERENCE_CONFIG_PATH": str(base / "none.toml"),
            "DREAMFERENCE_RAGON_GMAIL": "false",
            "NO_COLOR": "1",
        }

    @property
    def requests(self) -> list[Asked]:
        """The model requests so far."""
        return self.gate.requests

    def folder(self, run_id: str) -> Path:
        """The folder of a run."""
        return self.home / "self-test" / run_id

    def server(self) -> AppServer:
        """The person's app-server."""
        return AppServer(RAGON, self.person, self.env)

    @contextmanager
    def run(self, run_id: str) -> Iterator[Run]:
        """A run."""
        with isolated(RAGON, self.home, run_id, self.host, TICKET) as server:
            yield Run(server, run_id)

    def start(self, server: AppServer, config: dict, *, ephemeral: bool = False) -> str:
        """A thread of the person."""
        asked = {"cwd": str(self.person), "ephemeral": ephemeral, "config": config}
        return server.request("thread/start", asked)["thread"]["id"]

    def record(self) -> list[Path]:
        """The record of the runs, which stays (ST-30), and the journal of a write to it."""
        runs = self.home / "self-test"
        return [runs / "self-test.sqlite3", runs / "self-test.sqlite3-journal"]

    def files(self, run_id: str) -> dict[str, tuple[int, int]]:
        """Each file of the node outside the run's folder, with its size and time; folders by name.

        Without the record of the runs: `left` looks into that.
        """
        found, folder, record = {}, self.folder(run_id), self.record()
        for root, folders, names in os.walk(self.base):
            if Path(root) == folder.parent and run_id in folders:
                folders.remove(run_id)
            for name in folders:
                found[os.path.relpath(Path(root, name), self.base)] = (0, 0)
            for name in names:
                if Path(root, name) in record:
                    continue
                with suppress(FileNotFoundError):
                    seen = Path(root, name).lstat()
                    found[os.path.relpath(Path(root, name), self.base)] = (
                        seen.st_size,
                        seen.st_mtime_ns,
                    )
        return found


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


def without_ticket(requests: list[Asked]) -> list[Asked]:
    """The requests that do not have the ticket as their credential."""
    return [asked for asked in requests if asked.authorization != f"Bearer {TICKET}"]


def test_every_request_of_a_run_carries_the_ticket(node: Node) -> None:
    node.gate.answers = [function_call("exec_command", {"cmd": "true"})]
    with node.run("run-1") as run:
        # The launcher has looked at the model and the node, without a credential. That was all.
        looks = list(node.gate.looks)
        thread = run.start(node.folder("run-1"))
        # A warm-up would come now: nothing waits for it, so it gets the time.
        time.sleep(3)
        assert node.requests == []
        run.turn(thread)
        assert ended(run.server, thread)[0] == "completed"
    # The call and its result: a turn of more than one request.
    assert len(node.requests) >= 2
    assert without_ticket(node.requests) == []
    assert node.gate.looks == looks
    with node.server() as server:
        turn(server, node.start(server, {}), PERSON)
        wait_for("a person's request", lambda: without_ticket(node.requests))


def holding(paths: Iterator[Path], words: list[str]) -> list[str]:
    """Which of the files hold, or are named after, one of the words."""
    found = []
    for path in paths:
        text = b""
        with suppress(OSError):  # It went between the list and the look, or is another user's.
            if path.is_symlink():  # Some lead to the built program itself.
                text = os.fsencode(path.readlink())
            elif path.is_file():
                text = path.read_bytes()
        if any(word in str(path) or word.encode() in text for word in words):
            found.append(str(path))
    return found


def is_new(path: Path, began: float) -> bool:
    """Whether this user has written it since then."""
    with suppress(OSError):
        seen = path.lstat()
        return seen.st_uid == os.getuid() and seen.st_mtime >= began
    return False


def new_elsewhere(node: Node) -> Iterator[Path]:
    """What is new, and all in it, directly in the places outside the node where a program may write."""
    tops = map(Path, ("/tmp", "/var/tmp", "/dev/shm", f"/run/user/{os.getuid()}"))
    entries = [path for top in tops if top.is_dir() for path in top.iterdir()]
    for path in entries:
        if is_new(path, node.began) and path not in node.base.parents:
            yield from (path, *path.rglob("*"))


def left(node: Node, run_id: str, before: dict, words: list[str]) -> list[str]:
    """What a run has changed outside its folder."""
    now = node.files(run_id)
    changed = {name for name in {*before, *now} if before.get(name) != now.get(name)}
    return [
        *sorted(changed),
        *holding(iter(node.record()), words),
        *holding(new_elsewhere(node), words),
    ]


def asks_and_waits(node: Node, run: Run) -> str:
    """Starts a thread whose question is held at the model; its id."""
    node.gate.asked.clear()
    node.gate.go_on.clear()
    thread = run.start(node.folder(run.run_id))
    run.turn(thread)
    wait_for("the run's request", node.gate.asked.is_set)
    return thread


def test_nothing_is_left_after_a_run(node: Node) -> None:
    with node.server():  # Its first start writes much; what a run adds is the question.
        pass
    before = node.files("run-1")
    changes = {}
    with node.run("run-1") as run:
        thread = asks_and_waits(node, run)
        words = [thread, TICKET]
        changes["asked"] = left(node, "run-1", before, words)
        # Not in the folder either: a killed run would leave it there.
        changes["ticket"] = holding(node.base.rglob("*"), [TICKET])
        node.gate.go_on.set()
        completes(run.server, thread)
        changes["answered"] = left(node, "run-1", before, words)
    changes["closed"] = left(node, "run-1", before, words)
    changes["folder"] = [str(path) for path in node.folder("run-1").rglob("*")]
    assert {when: found for when, found in changes.items() if found} == {}
    with node.server() as server:
        person = node.start(server, {})
        turn(server, person, PERSON)
        completes(server, person)
    # Both searches find a person's thread.
    assert any("sessions" in name for name in left(node, "run-1", before, [person]))
    assert holding(node.base.rglob("*"), [person])


def programs_of(folder: Path) -> list[str]:
    """The running programs that were started with the folder in their environment."""
    found = []
    for process in Path("/proc").glob("[0-9]*"):
        with suppress(OSError):  # It ended, or is another user's.
            if os.fsencode(folder) in (process / "environ").read_bytes():
                found.append(process.name)
    return found


def hold_a_run(home: Path, host: str, run_id: str, ticket: str, say: Connection) -> None:
    """A program of its own that starts a run, asks the question and never comes to the end."""
    with isolated(RAGON, home, run_id, host, ticket) as server:
        run = Run(server, run_id)
        thread = run.start(home / "self-test" / run_id)
        run.turn(thread)
        say.send(thread)
        threading.Event().wait()


def kill_in_a_run(node: Node, run_id: str) -> str:
    """Kills the program that started a run while its question is at the model; the thread's id."""
    node.gate.asked.clear()
    node.gate.go_on.clear()
    spawn = multiprocessing.get_context("spawn")
    hear, say = spawn.Pipe(duplex=False)
    given = (node.home, node.host, run_id, TICKET, say)
    program = spawn.Process(target=hold_a_run, args=given, daemon=True)
    program.start()
    say.close()
    try:
        if not hear.poll(2 * WAIT_S):
            pytest.fail("the run never started")
        thread = hear.recv()
        wait_for("the run's request", node.gate.asked.is_set)
    finally:
        program.kill()
        program.join()
    node.gate.go_on.set()
    return thread


def test_nothing_is_left_after_a_killed_run_and_the_next_start(
    node: Node, monkeypatch: pytest.MonkeyPatch
) -> None:
    folders = node.home / "self-test"
    kept, linked = folders / "selftest-notes", node.person / "linked"
    for path in (kept, linked):
        path.mkdir()
        (path / "note").write_text("a person's")
    with node.server():
        pass
    with node.run("run-0"):
        pass
    # A run that has ended, and a link of a person where its folder was.
    (folders / "run-0").symlink_to(linked)
    before = node.files("run-1")
    thread = kill_in_a_run(node, "run-1")
    assert left(node, "run-1", before, [thread, TICKET]) == []
    wait_for("the end of the run's programs", lambda: not programs_of(node.folder("run-1")))
    assert list(node.folder("run-1").iterdir())
    with node.run("run-2"):
        # Its lease has not run out: for all that the next start knows, it is alive.
        assert node.folder("run-1").exists()
    now = time.time
    monkeypatch.setattr(time, "time", lambda: now() + 91)
    with node.run("run-3") as run:
        assert not node.folder("run-1").exists()
        thread = run.start(node.folder("run-3"))
        run.turn(thread)
        completes(run.server, thread)
    assert node.files("run-none") == before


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
    with node.run("run-1") as run:
        server = run.server

        def reached(call: dict, taken_out: bool) -> tuple[bool, str]:
            """Whether the call was executed or came to the window, and how the turn ended."""
            mark.unlink(missing_ok=True)
            # More calls than the app-server asks again after an error.
            gate.answers = [call] * (20 if taken_out else 1)
            gate.takes_tools_out = taken_out
            thread = run.start(node.folder("run-1"), **free)
            run.turn(thread)
            if call["name"] == "window" and not taken_out:
                asked = server.until("the call", lambda m: m.get("method") == "item/tool/call")
                server._send({"id": asked["id"], "result": {"contentItems": [], "success": True}})
                return True, ended(server, thread)[0]
            status, seen = ended(server, thread)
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
    (node.person / "AGENTS.md").write_text("The fish is a pike-6846.\n")
    (node.home / "AGENTS.md").write_text("The other fish is a perch-6846.\n")
    skill = node.person / ".agents" / "skills" / "angling"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text("---\nname: angling\ndescription: tench-6846\n---\nFish.\n")
    (node.home / "memories").mkdir()
    (node.home / "memories" / "memory_summary.md").write_text("v1\nThe bird is a heron-6846.\n")


def test_a_run_starts_no_program_of_a_person_and_reads_nothing_of_theirs(node: Node) -> None:
    a_person_has_programs(node)
    names = {"SessionStart", "UserPromptSubmit", "Stop", "notify", "mcp", "app"}
    texts = ("heron-6846", "pike-6846", "perch-6846", "tench-6846", "browser_open")

    def marks() -> set[str]:
        return {path.name for path in node.marks.iterdir()}

    def read() -> set[str]:
        request = next(asked.body for asked in node.requests if QUESTION in asked.body)
        return {text for text in texts if text in request}

    with node.run("run-1") as run:
        thread = run.start(node.folder("run-1"))
        run.turn(thread)
        completes(run.server, thread)
    # The app-server has ended, and with it whatever it was still starting.
    assert marks() == set()
    assert read() == set()
    node.requests.clear()
    with node.server() as server:
        thread = node.start(server, {"bypass_hook_trust": True}, ephemeral=True)
        turn(server, thread, QUESTION)
        completes(server, thread)
        assert read() == set(texts)
        wait_for(f"all of {names}", lambda: marks() == names)
