"""`ragon exec` ends a turn whose model node goes away (tracker #1260, ragon-rs/src/node_silence.rs).

Each test runs the built `ragon` (`RAGON_BIN`, else `ragon` on PATH) against a node on loopback that
answers the launcher's questions and then fails in one way. The limits are set to seconds, and a run
that outlives its deadline is killed and fails. With `RAGON_RELEASE_GATE=1` a missing binary fails
instead of skipping.
"""

import asyncio
import os
import re
import shutil
import subprocess
import time
from pathlib import Path

import pytest

from tests.remote_conform import MockModel, environment

pytestmark = pytest.mark.installed_binary

HEADERS = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n"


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
        if self.how == "refuses":
            # The node goes down in the middle of the turn: this request is cut, the next find no one.
            self.server.close()
            writer.transport.abort()
            return None
        if self.how == "slow":
            await asyncio.sleep(self.delay)
            replay = asyncio.StreamReader()
            replay.feed_data(head)
            length = int(re.search(rb"content-length: *(\d+)", head, re.I).group(1))
            replay.feed_data(await reader.readexactly(length))
            return await super()._serve(replay, writer)
        if self.how == "silent after the headers":
            writer.write(HEADERS)
            await writer.drain()
        # Reads on, answers nothing, until the client hangs up.
        while await reader.read(65536):
            pass
        writer.close()
        return None


def _binary() -> str:
    found = os.environ.get("RAGON_BIN") or shutil.which("ragon")
    if found:
        return found
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN) was given")
    pytest.skip("no ragon binary: set RAGON_BIN")


def _exec(home: Path, node: Node, *, idle: float, network: int, deadline: float, args=()):
    """Runs one `ragon exec` turn; returns (exit code, output, seconds)."""
    binary = _binary()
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
    last = re.findall(r"The turn was stopped: (.+)", text)
    assert len(last) == 1, text
    assert last[0].startswith("127.0.0.1 ") and reason in last[0], text
    assert re.search(r"ragon resume [0-9a-f]{8}-[0-9a-f-]{27}$", last[0].strip()), text


def test_a_node_that_refuses_connections_ends_the_turn(tmp_path):
    node = Node("refuses")
    code, text, _ = _exec(tmp_path, node, idle=300, network=4, deadline=40)
    assert node.turns == 1, "the node went down with the first request"
    _assert_ended(code, text, "could not be reached for")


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
