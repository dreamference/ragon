"""A due heartbeat answers in its own chat with no client open (tracker #793).

Everything between the schedule and the chat is the built product: `ragon web serve` starts the
scheduler, which starts the shared `ragon app-server`, which `ragon-automation-run-one` drives.
Only the model is a stand-in. It asks for a command outside the sandbox before it answers, so the
run ends only when nobody has to approve anything. The chat's own approval policy is read from its
file before, during and after the heartbeat, also when a process dies in the middle.

Run with `RAGON_BIN` naming a built `ragon` that has `ragon-automation-run-one` beside it;
`RAGON_RELEASE_GATE=1` turns a missing binary into a failure.
"""

import asyncio
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager, suppress
from http.server import ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Queue

import pytest

from tests.remote_conform import Rpc
from tests.test_automation_run_one_real_app_server import StandIn, event

# Only a named build: the installed `ragon` may be older than this checkout.
RAGON = Path(os.environ.get("RAGON_BIN") or "RAGON_BIN-is-not-set")
RUNNER = "ragon-automation-run-one"
ASK = "Remember the word heron."
PROMPT = "Look at the build once more."
RESULT = "The build is still green."
HELP = "Look at the log for me."
OWN_HELP = "Ask a helper about the log."

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the scheduler's web server runs on Linux"),
]


class Model(StandIn):
    """Asks once to leave the sandbox in a scheduled turn, then reports.

    With `with_helper` it starts a helper chat, which asks instead, and waits for it. In a chat where
    `OWN_HELP` was asked, that turn started the helper, and the scheduled one only writes to it.
    """

    def do_GET(self):  # noqa: N802
        if self.path.startswith("/health"):
            self.send_response(200)
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            super().do_GET()

    def wanted_call(self, body: dict) -> tuple[str, str, dict] | None:
        """The tool call of this answer (its id, name and arguments), if it is not the last one."""
        items = body.get("input", [])
        text = json.dumps(items)
        scheduled = PROMPT in text
        answers = {
            item["call_id"]: item["output"]
            for item in items
            if item.get("type") == "function_call_output"
        }
        persons = OWN_HELP in text
        if persons or (scheduled and self.server.with_helper):
            if "call-spawn" not in answers:
                return "call-spawn", "spawn_agent", {"message": HELP}
            agent = json.loads(answers["call-spawn"])["agent_id"]
            if persons and scheduled and "call-send" not in answers:
                return "call-send", "send_input", {"target": agent, "message": "Hurry up."}
            if not persons and "call-wait" not in answers:
                return "call-wait", "wait_agent", {"targets": [agent], "timeout_ms": 60_000}
            return None
        if "call-out" in answers or not (scheduled or HELP in text):
            return None
        names = {tool.get("name") for tool in body.get("tools", [])}
        tool, key = (
            ("exec_command", "cmd") if "exec_command" in names else ("shell_command", "command")
        )
        arguments = {
            key: f"touch {self.server.outside}",
            "sandbox_permissions": "require_escalated",
            "justification": "write outside the project",
        }
        return "call-out", tool, arguments

    def do_POST(self):  # noqa: N802
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        self.server.requests.append(body)
        scheduled = PROMPT in json.dumps(body.get("input", []))
        call = self.wanted_call(body)
        if call:
            call_id, name, arguments = call
            item = {
                "type": "function_call",
                "id": f"fc-{call_id}",
                "call_id": call_id,
                "name": name,
                "arguments": json.dumps(arguments),
            }
            if name.endswith("_agent") or name == "send_input":
                item["namespace"] = "multi_agent_v1"
        else:
            if scheduled:
                self.server.asked.set()
                self.server.go_on.wait(60)
            text = RESULT if scheduled else "I will."
            item = {
                "type": "message",
                "id": "msg-1",
                "role": "assistant",
                "content": [{"type": "output_text", "text": text, "annotations": []}],
            }
        usage = {
            "input_tokens": 10,
            "output_tokens": 5,
            "total_tokens": 15,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens_details": {"reasoning_tokens": 0},
        }
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        response = {"id": f"resp-{len(self.server.requests)}"}
        self.wfile.write(event("response.created", response=response))
        self.wfile.write(event("response.output_item.done", output_index=0, item=item))
        self.wfile.write(event("response.completed", response={**response, "usage": usage}))


class AppServer:
    """A private `ragon app-server`: how the chat is made before, and read after, the heartbeat."""

    def __init__(self, ragon: Path, work: Path, env: dict[str, str], *args: str) -> None:
        self.proc = subprocess.Popen(
            [ragon, *args, "app-server"],
            cwd=work,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        self.lines: Queue[dict] = Queue()
        self.next_id = 0
        threading.Thread(target=self._read, daemon=True).start()

    def __enter__(self) -> "AppServer":
        client = {"name": "test", "title": None, "version": "0"}
        hello = {"clientInfo": client, "capabilities": {"experimentalApi": True}}
        try:
            self.request("initialize", hello)
        except BaseException:
            self.proc.kill()
            raise
        self._send({"method": "initialized"})
        return self

    def __exit__(self, *_exc: object) -> None:
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)

    def _read(self) -> None:
        for line in self.proc.stdout:
            with suppress(ValueError):
                self.lines.put(json.loads(line))

    def _send(self, message: dict) -> None:
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def until(self, what: str, wanted) -> dict:
        deadline = time.monotonic() + 60
        while (left := deadline - time.monotonic()) > 0:
            with suppress(Empty):
                message = self.lines.get(timeout=left)
                if wanted(message):
                    return message
        pytest.fail(f"the app-server never sent {what}")

    def request(self, method: str, params: dict) -> dict:
        self.next_id += 1
        wanted = self.next_id
        self._send({"id": wanted, "method": method, "params": params})
        answer = self.until(
            f"an answer to {method}", lambda m: m.get("id") == wanted and "method" not in m
        )
        assert "error" not in answer, answer
        return answer["result"]


@pytest.fixture
def ragon(request) -> Path:
    """The built `ragon` and its runner in a folder of their own, as an install lays them out."""
    built = {name: RAGON.with_name(name) for name in (RAGON.name, RUNNER)}
    missing = [str(path) for path in built.values() if not path.is_file()]
    if missing:
        message = f"no built binaries at {missing}"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(message)
        pytest.skip(message)
    import pwd  # POSIX only, so not at the top: the file is collected on Windows too.

    # Not under /tmp: the app-server refuses to create its helper binaries there.
    # Resolved: `ragon web` takes a home it finds behind a link for a second one, with its own socket.
    cache = (Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache").resolve()
    base = Path(tempfile.mkdtemp(prefix="heartbeat-", dir=cache))
    request.addfinalizer(lambda: shutil.rmtree(base, ignore_errors=True))
    shutil.copy2(built[RAGON.name], base / "ragon")
    shutil.copy2(built[RUNNER], base / RUNNER)
    return base / "ragon"


def heartbeat(home: Path, thread: str) -> Path:
    """An hourly heartbeat for the chat that came due five seconds ago; returns its runs folder."""
    due = int(time.time()) * 1000 - 5000
    folder = home / "automations" / "beat"
    folder.mkdir(parents=True)
    fields = {
        "version": 1,
        "id": "beat",
        "kind": "heartbeat",
        "name": "Build watcher",
        "prompt": PROMPT,
        "status": "ACTIVE",
        "rrule": "FREQ=HOURLY",
        "target_thread_id": thread,
        "created_at": due - 3_600_000,
        "updated_at": due - 3_600_000,
    }
    text = "".join(f"{key} = {json.dumps(value)}\n" for key, value in fields.items())
    (folder / "automation.toml").write_text(text, encoding="utf-8")
    sidecars = home / "ragon-automations"
    sidecars.mkdir(exist_ok=True)
    state = {"last_tick_ms": due - 1000, "next_due_ms": {}}
    (sidecars / "scheduler.json").write_text(json.dumps(state), encoding="utf-8")
    return sidecars / "beat" / "runs"


def finished_run(runs: Path, web: subprocess.Popen) -> dict:
    deadline = time.monotonic() + 90
    record: dict = {}
    while time.monotonic() < deadline:
        assert web.poll() is None, "ragon web exited"
        for path in runs.glob("*.json"):
            with suppress(ValueError):
                record = json.loads(path.read_text(encoding="utf-8"))
        if record.get("ended_at_ms"):
            return record
        time.sleep(0.1)
    pytest.fail(f"the heartbeat did not finish: {record}")


def policies(home: Path, thread: str) -> list[str]:
    """The approval policies in the chat's file, of its turns and of its settings, in order."""
    (path,) = (home / "sessions").rglob(f"rollout-*{thread}.jsonl")
    found = []
    for line in path.read_text(encoding="utf-8").splitlines(keepends=True):
        if not line.endswith("\n"):
            break  # still being written
        item = json.loads(line)
        settings = item["payload"].get("thread_settings", item["payload"])
        if (
            item["type"] == "turn_context"
            or item["payload"].get("type") == "thread_settings_applied"
        ):
            found.append(settings["approval_policy"])
    return found


class Beat:
    """A chat that asks for approval, and `ragon web` with a heartbeat due in it."""

    def __init__(self, base: Path) -> None:
        self.ragon, self.work = base / "ragon", base / "work"
        self.home, self.run = base / "home" / ".ragon", base / "run"
        for folder in (self.home, self.work, self.run):
            folder.mkdir(parents=True, mode=0o700)
        config = "[features]\nchat_heartbeats = true\n"
        (self.home / "config.toml").write_text(config, encoding="utf-8")
        self.model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
        self.model.requests, self.model.outside = [], base / "outside"
        self.model.with_helper = False
        self.model.asked, self.model.go_on = threading.Event(), threading.Event()
        self.env = {
            "PATH": os.defpath,
            "HOME": str(self.home.parent),
            "CODEX_HOME": str(self.home),
            "XDG_RUNTIME_DIR": str(self.run),
            "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{self.model.server_address[1]}",
            "DREAMFERENCE_CONFIG_PATH": str(base / "none.toml"),
            "DREAMFERENCE_RAGON_GMAIL": "false",
            "NO_COLOR": "1",
        }

    def chat(self) -> AppServer:
        return AppServer(self.ragon, self.work, self.env)

    def policies(self) -> list[str]:
        return policies(self.home, self.thread)

    def kill(self, program: str, argument: str = "") -> None:
        """Kills the process of this test's folder that runs `program argument`."""
        wanted = str(self.ragon.with_name(program).resolve())
        for entry in Path("/proc").glob("[0-9]*"):
            with suppress(OSError):
                arguments = (entry / "cmdline").read_text().split("\0")[1:]
                if str((entry / "exe").readlink()) == wanted and argument in arguments:
                    os.kill(int(entry.name), signal.SIGKILL)
                    return
        pytest.fail(f"{program} {argument} is not running")

    def reopened(self) -> dict:
        with self.chat() as chat:
            return chat.request("thread/resume", {"threadId": self.thread})


@pytest.fixture
def beat(ragon):
    beat = Beat(ragon.parent)
    threading.Thread(target=beat.model.serve_forever, daemon=True).start()
    yield beat
    beat.model.shutdown()
    beat.model.server_close()


@contextmanager
def beating(beat: Beat):
    """Runs `ragon web`; inside, the heartbeat waits for the model's last answer."""
    with beat.chat() as chat:
        settings = {
            "cwd": str(beat.work),
            "approvalPolicy": "on-request",
            "sandbox": "workspace-write",
        }
        beat.thread = chat.request("thread/start", settings)["thread"]["id"]
        text = {"type": "text", "text": ASK, "text_elements": []}
        chat.request("turn/start", {"threadId": beat.thread, "input": [text]})
        chat.until("the end of the first turn", lambda m: m.get("method") == "turn/completed")
    beat.before = beat.policies()
    assert set(beat.before) == {"on-request"}

    beat.runs = heartbeat(beat.home, beat.thread)
    log_path = beat.ragon.with_name("web.log")
    with log_path.open("w") as log:
        beat.web = subprocess.Popen(
            [beat.ragon, "web", "serve", "--port", "0"],
            cwd=beat.work,
            env=beat.env,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=log,
            start_new_session=True,
        )
    try:
        assert beat.model.asked.wait(90), "the heartbeat's turn never went on after its request"
        yield
    finally:
        beat.model.go_on.set()
        beat.web.terminate()
        with suppress(subprocess.TimeoutExpired):
            beat.web.wait(timeout=10)
        with suppress(ProcessLookupError):
            os.killpg(beat.web.pid, signal.SIGKILL)
        beat.web.wait(timeout=5)
        print(log_path.read_text(encoding="utf-8")[-2000:])


def test_a_due_heartbeat_answers_in_its_chat_with_no_client_open(beat):
    with beating(beat):
        during = beat.policies()
        beat.model.go_on.set()
        record = finished_run(beat.runs, beat.web)

    assert record["state"] == "done", record
    assert record["thread_id"] == beat.thread
    assert record["final_message"] == RESULT
    assert record["approval_policy"] == "on-request"
    assert not beat.model.outside.exists(), "the command ran outside the sandbox unasked"
    # The model was given the chat so far, not a new one.
    scheduled = [json.dumps(r["input"]) for r in beat.model.requests if PROMPT in json.dumps(r)]
    assert scheduled and all(ASK in sent for sent in scheduled)

    # The chat's stored policy was the same all along.
    assert len(during) > len(beat.before), "the heartbeat's own turn is in the file"
    assert set(during) == set(beat.policies()) == {"on-request"}

    # Opened again, the chat shows the result and asks for approval as before.
    chat_now = beat.reopened()
    assert chat_now["approvalPolicy"] == "on-request"
    assert RESULT in json.dumps(chat_now["thread"]["turns"])


@pytest.mark.parametrize("victim", [(RUNNER,), ("ragon", "app-server")], ids=lambda v: v[-1])
def test_a_chat_still_asks_when_its_heartbeat_is_killed_in_the_middle(beat, victim):
    with beating(beat):
        beat.kill(*victim)
        # The rest goes down with it, as when the node restarts.
        with suppress(ProcessLookupError):
            os.killpg(beat.web.pid, signal.SIGKILL)

    assert set(beat.policies()) == {"on-request"}
    assert beat.reopened()["approvalPolicy"] == "on-request"


def test_a_policy_chosen_in_another_client_during_a_heartbeat_stays(beat):
    async def choose_never() -> dict:
        client = await Rpc.attach_unix(beat.run / "ragon" / "app-server.sock")
        try:
            await client.initialize(experimental_api=True)
            choice = {"threadId": beat.thread, "approvalPolicy": "never"}
            return await client.call("thread/settings/update", choice)
        finally:
            await client.close()

    with beating(beat):
        answer = asyncio.run(choose_never())
        assert "error" not in answer, answer
        beat.model.go_on.set()
        assert finished_run(beat.runs, beat.web)["state"] == "done"

    assert beat.reopened()["approvalPolicy"] == "never"


def test_what_a_helper_chat_of_a_heartbeat_asks_is_declined_too(beat):
    beat.model.with_helper = True
    with beating(beat):
        beat.model.go_on.set()
        assert finished_run(beat.runs, beat.web)["state"] == "done"

    assert not beat.model.outside.exists(), "the command ran outside the sandbox unasked"
    answers = [
        item["output"]
        for request in beat.model.requests
        for item in request["input"]
        if item.get("call_id") == "call-out" and item["type"] == "function_call_output"
    ]
    assert answers, "the helper chat never had an answer to its request"


class Person:
    """Somebody with the chat open: another client of the shared app-server."""

    def __init__(self, beat: Beat, rpc: Rpc) -> None:
        self.beat, self.rpc, self.asked = beat, rpc, None

    async def writes(self, text: str, *until: str) -> None:
        """Starts a turn with `text` and reads until each of the `until` messages has come."""
        seen = len(self.rpc.log)
        words = {"type": "text", "text": text, "text_elements": []}
        turn = await self.rpc.call("turn/start", {"threadId": self.beat.thread, "input": [words]})
        assert "error" not in turn, turn
        while missing := set(until) - {message.get("method") for _, message in self.rpc.log[seen:]}:
            assert await self.rpc.read(60), f"closed while waiting for {missing}"
        for _, message in self.rpc.log[seen:]:
            if str(message.get("method")).endswith("/requestApproval"):
                self.asked = message["id"]

    async def approves(self) -> None:
        """Allows what was asked; only a request nobody else has answered still runs the command."""
        assert not self.beat.model.outside.exists()
        await self.rpc.send({"id": self.asked, "result": {"decision": "accept"}})
        for _ in range(300):
            if self.beat.model.outside.exists():
                return
            await asyncio.sleep(0.1)
        pytest.fail("somebody else had answered the request")


async def beat_while(beat: Beat, method: str, act) -> tuple[dict, Person]:
    """One heartbeat on a shared app-server; `act(person)` runs before the runner's `method` goes on.

    The runner connects through a relay here, which holds that one message back.
    """
    beat.model.go_on.set()
    server, relay = beat.run / "server.sock", beat.run / "relay.sock"
    shared = subprocess.Popen(
        [beat.ragon, "app-server", "--listen", f"unix://{server}"],
        cwd=beat.work,
        env=beat.env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    held, streams = asyncio.Event(), []

    async def back(source, target):
        with suppress(OSError):
            while data := await source.read(1 << 16):
                target.write(data)
                await target.drain()
        target.close()

    async def connected(reader, writer):
        from test_model_gate_session_ws import frame, read_frame

        up_reader, up_writer = await asyncio.open_unix_connection(server)
        streams.append(asyncio.create_task(back(up_reader, writer)))
        with suppress(asyncio.IncompleteReadError, OSError):
            up_writer.write(await reader.readuntil(b"\r\n\r\n"))
            while True:
                opcode, payload = await read_frame(reader)
                if not held.is_set() and json.loads(payload).get("method") == method:
                    await act(person)
                    held.set()
                up_writer.write(frame(opcode, payload, masked=True))
                await up_writer.drain()
        up_writer.close()

    try:
        for _ in range(300):
            if server.exists():
                break
            await asyncio.sleep(0.1)
        rpc = await Rpc.attach_unix(server)
        await rpc.initialize(experimental_api=True)
        person = Person(beat, rpc)
        settings = {
            "cwd": str(beat.work),
            "approvalPolicy": "on-request",
            "sandbox": "workspace-write",
        }
        beat.thread = (await rpc.call("thread/start", settings))["result"]["thread"]["id"]
        await person.writes(ASK, "turn/completed")
        runs = heartbeat(beat.home, beat.thread)
        async with await asyncio.start_unix_server(connected, relay):
            runner = await asyncio.create_subprocess_exec(
                beat.ragon.with_name(RUNNER),
                *("run-1", "--automation", "beat"),
                cwd=beat.work,
                env={**beat.env, "RAGON_APP_SERVER_SOCKET": str(relay)},
            )
            await asyncio.wait_for(runner.wait(), 90)
            assert held.is_set(), f"the runner never sent {method}"
            record = json.loads((runs / "run-1.json").read_text(encoding="utf-8"))
            await person.approves()
            await rpc.close()
        return record, person
    finally:
        shared.kill()
        shared.wait(timeout=5)


def test_a_turn_a_person_started_first_stays_theirs(beat):
    async def act(person: Person) -> None:
        await person.writes(HELP, "item/commandExecution/requestApproval")

    record, person = asyncio.run(beat_while(beat, "turn/start", act))
    assert record["state"] == "skipped", record
    assert "joined the turn that was running" in record["skip_reason"]
    assert record.get("turn_id") is None
    ended = [
        m["params"]["turn"]["status"]
        for _, m in person.rpc.log
        if m.get("method") == "turn/completed"
    ]
    assert "interrupted" not in ended


def test_a_helper_a_person_started_stays_theirs_when_the_heartbeat_writes_to_it(beat):
    async def act(person: Person) -> None:
        await person.writes(OWN_HELP, "item/commandExecution/requestApproval", "turn/completed")

    record, _ = asyncio.run(beat_while(beat, "thread/resume", act))
    assert record["state"] == "done", record
    assert record["final_message"] == RESULT
    sent = [r for r in beat.model.requests if "call-send" in json.dumps(r["input"])]
    assert sent, "the heartbeat never wrote to the helper"
