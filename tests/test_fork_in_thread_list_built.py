"""A continued (forked) chat stays in the built `ragon app-server`'s list, also after a restart.

A fork keeps its history as a reference to its source, so it has no message of its own at first, and
the list leaves out a thread without a preview (codex-patches/0057). Set RAGON_STAND_IN_BIN to a
built `ragon`; the model is a loopback stand-in.
"""

from __future__ import annotations

import contextlib
import json
import os
import sqlite3
import subprocess
import threading
import time
from collections.abc import Iterator
from pathlib import Path

import pytest
from ragon_stand_in import StandInModel, ragon_home

pytestmark = pytest.mark.installed_binary

QUESTION = "Which colour is the badge?"
# One grey pixel.
PICTURE = (
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNoAAAAggCB"
    "d81ytgAAAABJRU5ErkJggg=="
)


class AppServer:
    """`ragon app-server` over its standard streams, one JSON message a line."""

    def __init__(self, ragon: str, project: Path, env: dict[str, str]) -> None:
        self.process = subprocess.Popen(
            [ragon, "app-server"],
            cwd=project,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        # A server that stops answering is ended, so that the blocking read below returns.
        self.limit = threading.Timer(90, self.process.kill)
        self.limit.start()
        self.sent = 0
        info = {"name": "fork-list-test", "version": "1"}
        self.call("initialize", {"clientInfo": info, "capabilities": {"experimentalApi": True}})
        self.write({"method": "initialized"})

    def __enter__(self) -> AppServer:
        return self

    def __exit__(self, *args: object) -> None:
        self.limit.cancel()
        assert self.process.stdin is not None
        self.process.stdin.close()
        try:
            self.process.wait(20)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def write(self, message: dict) -> None:
        assert self.process.stdin is not None
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def until(self, wanted) -> dict:
        assert self.process.stdout is not None
        for line in self.process.stdout:
            message = json.loads(line)
            if wanted(message):
                return message
        pytest.fail("the app-server ended before it answered")

    def call(self, method: str, params: dict) -> dict:
        self.sent += 1
        number = self.sent
        self.write({"id": number, "method": method, "params": params})
        answer = self.until(lambda m: m.get("id") == number and "method" not in m)
        assert "error" not in answer, (method, answer)
        return answer["result"]

    def turn(self, thread: str, text: str) -> None:
        self.ask(thread, {"type": "text", "text": text})

    def ask(self, thread: str, message: dict) -> None:
        self.call("turn/start", {"threadId": thread, "input": [message]})
        self.until(lambda m: m.get("method") == "turn/completed")

    def previews(self, **params: object) -> dict[str, str]:
        """The line of each listed thread, read page by page as the app does."""
        found: dict[str, str] = {}
        cursor = None
        while True:
            page = self.call("thread/list", {"limit": 50, **params, "cursor": cursor})
            for thread in page["data"]:
                assert thread["id"] not in found
                found[thread["id"]] = thread["preview"]
            cursor = page["nextCursor"]
            if cursor is None:
                return found


@pytest.fixture
def ragon() -> str:
    raw = os.environ.get("RAGON_STAND_IN_BIN")
    if raw is None:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail("RAGON_STAND_IN_BIN names no built ragon")
        pytest.skip("set RAGON_STAND_IN_BIN to a built ragon to run this")
    assert os.access(raw, os.X_OK), raw
    return str(Path(raw).resolve())


@pytest.fixture
def model() -> Iterator[StandInModel]:
    with StandInModel() as server:
        yield server


def change(root: Path, database: str, statement: str, thread: str) -> int:
    """Runs one statement on a stopped server's database; how many rows it changed."""
    (path,) = root.rglob(f"{database}_*.sqlite")
    with contextlib.closing(sqlite3.connect(path)) as store, store:
        return store.execute(statement, (thread,)).rowcount


def start(server: AppServer, project: Path) -> str:
    started = server.call("thread/start", {"cwd": str(project), "historyMode": "paginated"})
    assert started["thread"]["historyMode"] == "paginated"
    return started["thread"]["id"]


def test_a_fork_is_listed_before_and_after_a_restart_until_it_has_a_message_of_its_own(
    ragon, model, tmp_path
):
    project, _, env = ragon_home(tmp_path)
    env["DREAMFERENCE_VLLM_HOST"] = model.url
    with AppServer(ragon, project, env) as server:
        source = start(server, project)
        server.turn(source, QUESTION)
        answer = server.call("thread/fork", {"threadId": source})["thread"]
        fork = answer["id"]
        assert fork != source
        assert answer["preview"] == QUESTION
        # A copy of the copy inherits the same line.
        second = server.call("thread/fork", {"threadId": fork})["thread"]["id"]
        spoken = server.call("thread/fork", {"threadId": source})["thread"]["id"]
        server.turn(spoken, "And which size?")
        expected = {source: QUESTION, fork: QUESTION, second: QUESTION, spoken: "And which size?"}
        assert server.previews() == expected
    with AppServer(ragon, project, env) as server:
        assert server.previews() == expected
        # The first message of its own names the copy, as it does without a restart; a later one
        # does not.
        server.call("thread/resume", {"threadId": fork})
        server.turn(fork, "And which shape?")
        server.turn(fork, "Thanks.")
        assert server.previews() == {**expected, fork: "And which shape?"}


def test_a_fork_cut_after_a_compaction_shows_the_first_message_it_still_has(ragon, model, tmp_path):
    project, _, env = ragon_home(tmp_path)
    env["DREAMFERENCE_VLLM_HOST"] = model.url
    with AppServer(ragon, project, env) as server:
        source = start(server, project)
        server.turn(source, QUESTION)
        server.call("thread/compact/start", {"threadId": source})
        server.until(lambda m: m.get("method") == "turn/completed")
        server.turn(source, "And which shape?")
        server.turn(source, "And which size?")
        read = server.call("thread/read", {"threadId": source, "includeTurns": True})
        turns = [turn["id"] for turn in read["thread"]["turns"]]
        assert len(turns) == 4
        cut = server.call("thread/fork", {"threadId": source, "lastTurnId": turns[2]})["thread"]
        # Nothing is left before the first turn, so there is nothing to show.
        empty = server.call("thread/fork", {"threadId": source, "beforeTurnId": turns[0]})["thread"]
        assert (cut["preview"], empty["preview"]) == (QUESTION, "")
        assert server.previews() == {source: QUESTION, cut["id"]: QUESTION}


def test_a_fork_of_a_fork_that_was_made_without_a_line_gets_one(ragon, model, tmp_path):
    project, _, env = ragon_home(tmp_path)
    env["DREAMFERENCE_VLLM_HOST"] = model.url
    with AppServer(ragon, project, env) as server:
        source = start(server, project)
        server.turn(source, QUESTION)
        old = server.call("thread/fork", {"threadId": source})["thread"]["id"]
    # What an earlier version stored for a copy.
    assert change(tmp_path, "state", "UPDATE threads SET preview = '' WHERE id = ?", old) == 1
    with AppServer(ragon, project, env) as server:
        assert server.previews() == {source: QUESTION}
        time.sleep(1.1)
        new = server.call("thread/fork", {"threadId": old})["thread"]
        assert new["preview"] == QUESTION
        # The copy without a line takes no place on a page, whichever way the list is read.
        listed = {source: QUESTION, new["id"]: QUESTION}
        for order in ("asc", "desc"):
            for key in ("created_at", "updated_at"):
                pages = server.previews(limit=1, sortKey=key, sortDirection=order)
                assert pages == listed, (key, order)


def test_a_fork_cut_after_a_picture_does_not_show_a_later_message(ragon, model, tmp_path):
    project, _, env = ragon_home(tmp_path)
    env["DREAMFERENCE_VLLM_HOST"] = model.url
    with AppServer(ragon, project, env) as server:
        source = start(server, project)
        server.ask(source, {"type": "image", "url": PICTURE})
        read = server.call("thread/read", {"threadId": source, "includeTurns": True})
        turn = read["thread"]["turns"][0]["id"]
        spoken = server.call("thread/fork", {"threadId": source})["thread"]["id"]
        server.turn(spoken, "Said later.")
        cut = {"threadId": spoken, "lastTurnId": turn, "excludeTurns": True}
        fork = server.call("thread/fork", cut)["thread"]
        assert fork["preview"] == "[Image]"
        expected = {source: "[Image]", spoken: "Said later.", fork["id"]: "[Image]"}
        assert server.previews() == expected


def test_a_fork_is_made_when_its_line_cannot_be_read(ragon, model, tmp_path):
    project, _, env = ragon_home(tmp_path)
    env["DREAMFERENCE_VLLM_HOST"] = model.url
    with AppServer(ragon, project, env) as server:
        source = start(server, project)
        server.turn(source, QUESTION)
        read = server.call("thread/read", {"threadId": source, "includeTurns": True})
        turn = read["thread"]["turns"][0]["id"]
    broken = "UPDATE thread_items SET item_json = '{}' WHERE thread_id = ?"
    assert change(tmp_path, "thread_history", broken, source) > 0
    with AppServer(ragon, project, env) as server:
        cut = {"threadId": source, "lastTurnId": turn, "excludeTurns": True}
        fork = server.call("thread/fork", cut)["thread"]
        assert fork["preview"] == QUESTION
        assert server.previews() == {source: QUESTION, fork["id"]: QUESTION}
