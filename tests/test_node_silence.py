"""A turn whose model node goes away ends (tracker #1260, ragon-rs/src/node_silence.rs).

Each test runs the built `ragon` (`RAGON_BIN`, else `ragon` on PATH) against a node on loopback that
answers the launcher's questions and then fails in one way. The limits are set to seconds, and a run
that outlives its deadline is killed and fails. With `RAGON_RELEASE_GATE=1` a missing binary fails
instead of skipping.
"""

import asyncio
import contextlib
import json
import mmap
import os
import queue
import re
import shutil
import subprocess
import threading
import time
from pathlib import Path

import pytest

from tests.built_ragon import built_here
from tests.remote_conform import MockModel, environment

pytestmark = [pytest.mark.installed_binary, built_here(shutil.which("ragon"))]

HEADERS = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n"
FIRST_EVENT = (
    b'event: response.created\ndata: {"type":"response.created","response":{"id":"r"}}\n\n'
)
CUT_AFTER = {"cuts": b"", "cuts the answer": HEADERS + FIRST_EVENT}
REJECTED = b'{"error":{"message":"the standin rejects this","type":"invalid_request_error"}}'
REJECTION = (
    b"HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close\r\n"
    b"Content-Length: %d\r\n\r\n%s" % (len(REJECTED), REJECTED)
)


class Node(MockModel):
    """A model server whose every turn goes wrong in the way `how` names."""

    def __init__(self, how: str, delay: float = 0):
        super().__init__()
        self.how, self.delay, self.turns = how, delay, 0

    def close(self):
        """Cuts what is still open and ends the loop; `stop` would wait for a silent request."""

        async def cut():
            self.server.close()
            rest = asyncio.all_tasks() - {asyncio.current_task()}
            for task in rest:
                task.cancel()
            await asyncio.gather(*rest, return_exceptions=True)

        asyncio.run_coroutine_threadsafe(cut(), self.loop).result(10)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(10)
        self.loop.close()

    async def _serve(self, reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        if not head.startswith(b"POST "):
            replay = asyncio.StreamReader()
            replay.feed_data(head)
            replay.feed_eof()
            return await super()._serve(replay, writer)
        self.turns += 1
        if self.how == "answers":
            return await self._answer(head, reader, writer)
        if self.how == "refuses":
            # The node goes down in the middle of the turn: this request is cut, the next find no one.
            self.server.close()
            writer.transport.abort()
            return None
        if self.how in CUT_AFTER:
            # Every connection is taken and cut: the first after these bytes, each retry at once.
            if self.turns == 1:
                writer.write(CUT_AFTER[self.how])
                await writer.drain()
            writer.transport.abort()
            return None
        if self.how == "slow":
            await asyncio.sleep(self.delay)
            return await self._answer(head, reader, writer)
        if self.how in ("silent after the headers", "rejects"):
            writer.write(HEADERS if self.how != "rejects" else REJECTION)
            await writer.drain()
        # Reads on, answers nothing, until the client hangs up.
        while self.how != "rejects" and await reader.read(65536):
            pass
        writer.close()
        return None

    async def _answer(self, head, reader, writer):
        replay = asyncio.StreamReader()
        replay.feed_data(head)
        length = int(re.search(rb"content-length: *(\d+)", head, re.I).group(1))
        replay.feed_data(await reader.readexactly(length))
        return await super()._serve(replay, writer)


def _ends_silent_turns(program: str) -> bool:
    """Whether this build has what is tested: an installed `ragon` may be older than this checkout."""
    with (
        Path(program).open("rb") as file,
        mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as code,
    ):
        return code.find(b"The turn was stopped: ") >= 0


def _binary() -> str:
    given = os.environ.get("RAGON_BIN")
    if given:
        return given
    found = shutil.which("ragon")
    if found and _ends_silent_turns(found):
        return found
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN) was given")
    pytest.skip("no ragon binary with the limit for a silent node: set RAGON_BIN")


def test_an_installed_ragon_without_the_limit_is_not_tested(tmp_path, monkeypatch):
    # It would go on reconnecting until each test's deadline (#1723).
    program = tmp_path / "ragon"
    program.write_bytes(b"#!/bin/sh\nexit 0\n")
    program.chmod(0o755)
    monkeypatch.setattr(shutil, "which", lambda name: str(program))
    monkeypatch.delenv("RAGON_BIN", raising=False)
    monkeypatch.delenv("RAGON_RELEASE_GATE", raising=False)
    with pytest.raises(pytest.skip.Exception):
        _binary()
    monkeypatch.setenv("RAGON_RELEASE_GATE", "1")
    with pytest.raises(pytest.fail.Exception):
        _binary()
    monkeypatch.setenv("RAGON_BIN", str(program))
    assert _binary() == str(program), "a build that was named is tested as it is"
    monkeypatch.delenv("RAGON_BIN")
    program.write_bytes(b"\x7fELF The turn was stopped: ")
    assert _binary() == str(program)


def _set_up(home: Path, node: Node, *, idle: float, network: int) -> tuple[dict, Path]:
    """Starts the node and writes the limits; returns the environment and the working folder."""
    asyncio.run(node.start())
    env = environment(home, node.port)
    env["DREAMFERENCE_RAGON_NETWORK_WAIT"] = str(network)
    (home / "codex" / "config.toml").write_text(
        f"[model_providers.ragon]\nstream_idle_timeout_ms = {int(idle * 1000)}\n"
        "[features]\nmemories = false\n",
        encoding="utf-8",
    )
    work = home / "work"
    work.mkdir()
    return env, work


def _exec(home: Path, node: Node, *, idle: float, network: int, deadline: float, args=()):
    """Runs one `ragon exec` turn; returns (exit code, output, seconds)."""
    binary = _binary()
    env, work = _set_up(home, node, idle=idle, network=network)
    began = time.monotonic()
    try:
        done = subprocess.run(
            [binary, "exec", "--skip-git-repo-check", *args, "say pong"],
            cwd=work,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=deadline,
            encoding="utf-8",
            check=False,
        )
    except subprocess.TimeoutExpired as late:
        text = (late.stdout or b"").decode("utf-8", "replace")
        pytest.fail(f"the turn had not ended after {deadline} s: {text[-1500:]}")
    finally:
        node.close()
    return done.returncode, done.stdout, time.monotonic() - began


def _assert_ended(code: int, text: str, reason: str) -> None:
    assert code == 1, text
    _assert_last_line(text, reason)


def _assert_last_line(text: str, reason: str) -> None:
    last = re.findall(r"The turn was stopped: (.+)", text)
    assert len(last) == 1, text
    assert last[0].startswith("127.0.0.1 ") and reason in last[0], text
    assert re.search(r"ragon resume [0-9a-f]{8}-[0-9a-f-]{27}$", last[0].strip()), text


def test_a_node_that_refuses_connections_ends_the_turn(tmp_path):
    node = Node("refuses")
    code, text, _ = _exec(tmp_path, node, idle=300, network=4, deadline=40)
    assert node.turns == 1, "the node went down with the first request"
    _assert_ended(code, text, "could not be reached for")


@pytest.mark.parametrize("how", ["cuts", "cuts the answer"])
def test_a_node_that_cuts_every_connection_ends_the_turn_with_its_name_once(tmp_path, how):
    # Codex gives up by itself after five retries; its own error names neither the node nor a way back.
    node = Node(how)
    code, text, _ = _exec(tmp_path, node, idle=300, network=300, deadline=90)
    assert node.turns >= 2, text
    _assert_ended(code, text, "could not be reached for")
    assert "stream disconnected" not in text, text


def test_exec_json_gets_the_last_line_and_the_failed_turn_of_a_cut_connection(tmp_path):
    node = Node("cuts")
    code, text, _ = _exec(tmp_path, node, idle=300, network=300, deadline=90, args=("--json",))
    assert code == 1 and '"type":"turn.failed"' in text, text
    assert text.count("The turn was stopped: 127.0.0.1 could not be reached for") == 1, text


def test_what_a_node_says_against_a_request_is_shown(tmp_path):
    node = Node("rejects")
    code, text, _ = _exec(tmp_path, node, idle=300, network=300, deadline=60)
    assert code == 1 and "the standin rejects this" in text, text
    assert "The turn was stopped" not in text, text


def test_a_node_that_falls_silent_after_the_headers_ends_the_turn(tmp_path):
    # Codex itself gives up only after its idle timer has run out six times (60 s).
    node = Node("silent after the headers")
    code, text, _ = _exec(tmp_path, node, idle=10, network=300, deadline=45)
    _assert_ended(code, text, "sent nothing for")


def test_a_request_that_is_never_answered_is_noticed_and_ends_the_turn(tmp_path):
    node = Node("never answers")
    code, text, seconds = _exec(tmp_path, node, idle=34, network=300, deadline=70)
    assert text.count("Waiting for 127.0.0.1: nothing received for 30 seconds") == 1, text
    assert seconds >= 34, "the limit is the provider's idle timeout"
    _assert_ended(code, text, "sent nothing for")


def test_exec_json_gets_the_last_line_and_no_notice(tmp_path):
    # In `--json` a warning reads as an error, so only the end of the turn is worth one.
    node = Node("never answers")
    code, text, _ = _exec(tmp_path, node, idle=33, network=300, deadline=70, args=("--json",))
    assert code == 1 and "Waiting for" not in text, text
    assert text.count("The turn was stopped: 127.0.0.1 sent nothing for") == 1, text


def test_a_slow_first_answer_inside_the_limit_is_waited_for(tmp_path):
    node = Node("slow", delay=6)
    code, text, _ = _exec(tmp_path, node, idle=12, network=2, deadline=40)
    assert code == 0 and "pong" in text, text
    assert "The turn was stopped" not in text and node.turns == 1, text


class QueuedNode(Node):
    """FrontDoor status and a generation request held without response headers."""

    def __init__(self, *, answer: bool):
        super().__init__("slow", delay=9)
        self.answer = answer
        self.queued_at: float | None = None

    async def _serve(self, reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        if head.startswith(b"GET /ragon/v1/queue "):
            waiting = self.queued_at is not None and time.monotonic() - self.queued_at < self.delay
            body = b'{"position":1}' if waiting else b'{"position":null}'
            writer.write(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                b"Connection: close\r\nContent-Length: %d\r\n\r\n%s" % (len(body), body)
            )
            await writer.drain()
            writer.close()
            return
        if head.startswith(b"POST /v1/responses "):
            self.queued_at = time.monotonic()
            if not self.answer:
                self.how = "never answers"
        replay = asyncio.StreamReader()
        replay.feed_data(head)

        async def copy_body():
            while chunk := await reader.read(65536):
                replay.feed_data(chunk)
            replay.feed_eof()

        copying = asyncio.create_task(copy_body())
        try:
            await super()._serve(replay, writer)
        finally:
            copying.cancel()
            await asyncio.gather(copying, return_exceptions=True)


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #5775: confirmed queue wait trips node silence"
)
def test_confirmed_door_queue_does_not_trigger_silence(tmp_path):
    node = QueuedNode(answer=True)
    code, text, _ = _exec(tmp_path, node, idle=6, network=300, deadline=25)
    assert node.turns == 1, text
    assert code == 0 and "pong" in text, text

    silent_home = tmp_path / "silent"
    silent_home.mkdir()
    silent = QueuedNode(answer=False)
    code, text, seconds = _exec(silent_home, silent, idle=6, network=300, deadline=30)
    _assert_ended(code, text, "sent nothing for")
    assert seconds >= silent.delay, text


class App:
    """`ragon app-server`, which the web page and the desktop app talk to, over its standard streams."""

    def __init__(self, env: dict, work: Path, args=()):
        self.proc = subprocess.Popen(
            [_binary(), *args, "app-server"],
            cwd=work,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        self.lines: queue.Queue = queue.Queue()
        threading.Thread(target=self._pump, daemon=True).start()
        self.warnings: list[str] = []
        self.warned: list[str | None] = []  # the conversation each warning names
        self.call("initialize", {"clientInfo": {"name": "test", "version": "0"}})
        self.send({"method": "initialized"})
        started = self.call("thread/start", {"cwd": str(work)})
        self.thread = started["result"]["thread"]["id"]
        self.provider = started["result"]["modelProvider"]

    def _pump(self) -> None:
        for line in self.proc.stdout:
            self.lines.put(json.loads(line))

    def send(self, message: dict) -> None:
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def until(self, wanted, timeout: float) -> dict | None:
        """The next message that is `wanted`, or None after `timeout` seconds."""
        end = time.monotonic() + timeout
        with contextlib.suppress(queue.Empty):
            while True:
                message = self.lines.get(timeout=max(0, end - time.monotonic()))
                if message.get("method") == "warning":
                    self.warnings.append(message["params"]["message"])
                    self.warned.append(message["params"]["threadId"])
                if wanted(message):
                    return message
        return None

    def call(self, method: str, params: dict) -> dict:
        self.send({"id": method, "method": method, "params": params})
        reply = self.until(lambda m: m.get("id") == method and "method" not in m, 40)
        assert reply and "result" in reply, reply
        return reply

    def turn(self, timeout: float) -> str | None:
        """Runs one turn; returns how it ended, or None when it had not after `timeout` seconds."""
        text = {"type": "text", "text": "say pong", "text_elements": []}
        self.call("turn/start", {"threadId": self.thread, "input": [text]})
        done = self.until(lambda m: m.get("method") == "turn/completed", timeout)
        return done and done["params"]["turn"]["status"]

    def close(self) -> None:
        self.proc.kill()
        self.proc.wait(10)


@pytest.mark.parametrize("how", ["never answers", "silent after the headers"])
def test_a_silent_node_ends_the_turn_of_the_web_and_desktop_apps(tmp_path, how):
    node = Node(how)
    env, work = _set_up(tmp_path, node, idle=6, network=300)
    app = App(env, work)
    try:
        assert app.turn(30) == "interrupted", app.warnings
        _assert_last_line("\n".join(app.warnings), "sent nothing for")
        # The app is still there, and so is the conversation.
        node.how = "answers"
        assert app.turn(30) == "completed", app.warnings
        # Said once, and in the conversation that was stopped: Work shows it there.
        said = zip(app.warned, app.warnings, strict=True)
        assert [thread for thread, text in said if "was stopped" in text] == [app.thread], (
            app.warnings
        )
    finally:
        app.close()
        node.close()


def test_a_slow_first_answer_is_waited_for_in_the_web_and_desktop_apps(tmp_path):
    node = Node("slow", delay=6)
    env, work = _set_up(tmp_path, node, idle=12, network=2)
    app = App(env, work)
    try:
        assert app.turn(30) == "completed", app.warnings
        assert node.turns == 1 and not any("was stopped" in w for w in app.warnings), app.warnings
    finally:
        app.close()
        node.close()


def test_a_provider_of_the_users_own_keeps_its_slow_first_answer(tmp_path):
    # Only Ragon's own provider has the limit before the headers: Codex sets none for the others.
    node = Node("slow", delay=10)
    env, work = _set_up(tmp_path, node, idle=300, network=300)
    with (tmp_path / "codex" / "config.toml").open("a") as config:
        config.write(
            '\n[model_providers.mine]\nname = "mine"\nwire_api = "responses"\n'
            f'base_url = "http://127.0.0.1:{node.port}/v1"\nstream_idle_timeout_ms = 6000\n'
        )
    app = App(env, work, ("-c", "model_provider=mine"))
    try:
        assert app.provider == "mine"
        assert app.turn(40) == "completed", app.warnings
        assert node.turns == 1 and not any("was stopped" in w for w in app.warnings), app.warnings
    finally:
        app.close()
        node.close()


def test_the_web_and_desktop_apps_go_on_waiting_for_the_network(tmp_path):
    # Codex shows that it waits, and the person ends it: the limit for the network is `exec`'s.
    node = Node("refuses")
    env, work = _set_up(tmp_path, node, idle=6, network=2)
    app = App(env, work)
    try:
        assert app.turn(20) is None, app.warnings
        assert not any("was stopped" in w for w in app.warnings), app.warnings
    finally:
        app.close()
        node.close()


@pytest.mark.skipif(os.name == "nt", reason="needs a pseudo-terminal")
def test_a_silent_node_ends_the_turn_in_the_terminal(tmp_path):
    pexpect, pyte = _terminal_modules()
    node = Node("never answers")
    env, work = _set_up(tmp_path, node, idle=6, network=300)
    with (tmp_path / "codex" / "config.toml").open("a") as config:  # no question about the folder
        config.write(f'\n[projects.{json.dumps(str(work.resolve()))}]\ntrust_level = "trusted"\n')
    screen = pyte.Screen(200, 60)
    stream = pyte.ByteStream(screen)
    child = pexpect.spawn(
        _binary(),
        ["--dangerously-bypass-approvals-and-sandbox"],
        cwd=str(work),
        env=dict(env, TERM="xterm-256color"),
        dimensions=(60, 200),
    )

    def wait(wanted: str, seconds: float) -> str:
        end = time.monotonic() + seconds
        ended = False
        while time.monotonic() < end and not ended:
            try:
                stream.feed(child.read_nonblocking(65536, timeout=0.2))
            except pexpect.TIMEOUT:
                pass
            except pexpect.EOF:
                ended = True
            text = "\n".join(line.rstrip() for line in screen.display)
            if wanted in text:
                return text
        how = "the program ended" if ended else f"after {seconds} s"
        pytest.fail(f"no {wanted!r}, {how}:\n{text}")

    def say(prompt: str) -> None:
        child.send(prompt)
        wait(prompt, 10)
        time.sleep(1)  # Enter right behind the text would be taken for a paste.
        child.send("\r")

    try:
        wait("\u203a", 60)
        time.sleep(2)
        say("say pong")
        text = wait("ragon resume", 40)
        assert text.count("The turn was stopped: 127.0.0.1 sent nothing for") == 1, text
        # The terminal app is still open and goes on with the conversation.
        node.how = "answers"
        say("and once more")
        text = wait("\u2022 pong", 40)
        assert text.count("The turn was stopped") == 1, text
    finally:
        child.close(force=True)
        node.close()


def _terminal_modules():
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        import pexpect
        import pyte

        return pexpect, pyte
    return pytest.importorskip("pexpect"), pytest.importorskip("pyte")
