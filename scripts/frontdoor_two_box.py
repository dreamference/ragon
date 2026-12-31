#!/usr/bin/env python3
r"""The two-box end-to-end suite of the FrontDoor (specs/DREAMFERENCE_FRONTDOOR.md §2.12, R61 and R63).

It is a client of a real cluster: a primary and at least one node that is Ready, with real models. It
sends model requests to the door, kills and starts nodes with the commands it is given, and reads the
primary's routing log to see which node had a request. Nobody else may use the cluster meanwhile.

    frontdoor_two_box.py CLUSTER.json [--only NAME,NAME] [--out REPORT.json]

CLUSTER.json (paths may start with `~`; the commands are argument lists, run without a shell):

    {"door": "https://ragon.local",        the cluster's name, as its clients use it
     "connect": "ADDRESS:PORT",            optional: go there for that name
     "ca": "trust.pem",                    the certificate the door is checked against
     "keys": ["one.key", "two.key", ...],  a file with an API key for each user, all different
     "user_cap": 2,                        the sessions one user may run, as Admin has it (K)
     "seats": 6,                           the seats of all Ready nodes and of the primary's model
     "routing_log": ["ssh", "PRIMARY", "cat", "GATE_STATE/runtime/routing.jsonl"],
     "nodes": {"NODE ID": {"stop": [...],  ends the node's gate or the box at once, without a drain
                           "start": [...],     does no harm to a node that runs
                           "direct": "https://NODE:8000", "direct_ca": "node-ca.pem"}},
     "slow_prompt_words": 20000,           a prompt the engine reads for some seconds
     "limit_s": 300}                       the longest a step may take

There must be keys for all seats at `user_cap` sessions each, and one more. To need fewer, lower the
caps of the nodes in Admin first.

Each scenario is one of `pass`, `fail`, `expected-fail` (what it needs has not landed; the issue is
named) or `unexpected-pass` (it has landed: take the scenario out of `OPEN_ISSUES`).

Exit codes: 0 every scenario passed or failed as expected, 1 one did not, 2 bad input. A run with
`--only` or with an expected failure is no proof of the whole bar.
"""

from __future__ import annotations

import argparse
import contextlib
import http.client
import json
import math
import socket
import ssl
import subprocess
import sys
import threading
import time
import uuid
from collections.abc import Callable, Iterator, Sequence
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlsplit

GOOD: Final[int] = 0
RED: Final[int] = 1
BAD_INPUT: Final[int] = 2

RESPONSES: Final[str] = "/v1/responses"
MODELS: Final[str] = "/v1/models"
QUEUE: Final[str] = "/ragon/v1/queue"
SESSION: Final[str] = "thread-id"
POSITION: Final[str] = "position"
GET: Final[str] = "GET"
POST: Final[str] = "POST"
OK: Final[int] = 200
NOT_FOUND: Final[int] = 404
# What a node that takes the primary only says to a client; 0 is no connection.
# In the reason of an SSL error: the other side speaks TLS and said no.
TLS_ALERT: Final[str] = "ALERT"
HTTPS_PORT: Final[int] = http.client.HTTPS_PORT
REFUSED: Final[tuple[int, ...]] = (0, 401, 403, NOT_FOUND)
# What is said to a route nobody has: by the engine behind the door, and by the door's gate. Every
# other 404 is a fault, such as that of a queue route that does not find the request.
NO_ROUTE: Final[tuple[dict[str, Any], ...]] = (
    {"error": {"message": f"no route for GET {QUEUE}", "type": "not_found"}},
    {
        "error": {
            "message": f"Unknown path {QUEUE}",
            "type": "invalid_request_error",
            "param": None,
            "code": "unknown_url",
        }
    },
)
# How long a request that must wait is watched: this, or this many times what the fastest
# request so far took to say anything.
WATCH_S: Final[float] = 3.0
SLOWER: Final[int] = 4
# The end of an answer and the head of the one that gets its seat come on two connections.
SETTLE_S: Final[float] = 1.0
# How long after sending a node is killed.
KILL_AFTER_S: Final[float] = 0.5
LOOK_S: Final[float] = 0.1
SHORT: Final[str] = "Answer with the word yes."
# An answer that lasts until its client leaves.
LONG: Final[str] = "Count from 1 to 20000. Write one number on each line and leave none out."
HTTPS: Final[str] = "https"
LAST_EVENTS: Final[tuple[str, ...]] = ("response.completed", "response.incomplete")
ERROR_EVENTS: Final[tuple[str, ...]] = ("error", "response.failed")
# The code of the error with which the primary ends a cut answer: the client may send it again (OP12).
CUT_CODE: Final[str] = "answer_interrupted"
LONG_TOKENS: Final[int] = 20000
MAX_LONG_TOKENS: Final[int] = 160000
LONG_GROWTH: Final[int] = 4
TRIES: Final[int] = 3
CONNECT_S: Final[float] = 10.0
LEAVE_S: Final[float] = 10.0
SHORT_TOKENS: Final[int] = 2000


class NotAsAskedError(Exception):
    """The cluster did not do what the scenario asks for."""


class MissingError(NotAsAskedError):
    """What the scenario needs is not there at all."""


class TooLateError(NotAsAskedError):
    """Something did not happen in time."""


class SeatEndedError(NotAsAskedError):
    """An answer that was meant to keep running ended by itself."""

    def __init__(self, detail: str, *, completed: bool = False) -> None:
        """Records whether the engine completed the answer normally."""
        super().__init__(detail)
        self.completed = completed


class BadInputError(Exception):
    """The cluster file cannot be used."""


class Cluster:
    """The cluster file, checked."""

    def __init__(self, path: Path) -> None:
        """Reads the file and the keys.

        Raises:
            BadInputError: When a part is missing or there are too few keys.
        """
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            door = urlsplit(data["door"])
            self.host, self.port = door.hostname or "", door.port or 443
            self.address = (self.host, self.port)
            if connect := data.get("connect"):
                host, _, port = connect.rpartition(":")
                self.address = (host, int(port))
            self.context = ssl.create_default_context(cafile=self.file(data["ca"]))
            self.keys = [Path(self.file(name)).read_text().strip() for name in data["keys"]]
            self.user_cap, self.seats = int(data["user_cap"]), int(data["seats"])
            self.routing_log = self.command(data["routing_log"])
            self.nodes: dict[str, dict[str, Any]] = data["nodes"]
            for node in self.nodes.values():
                node["stop"], node["start"] = (
                    self.command(node["stop"]),
                    self.command(node["start"]),
                )
            self.slow_prompt_words = int(data.get("slow_prompt_words", 20000))
            self.limit_s = float(data.get("limit_s", 300))
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            raise BadInputError(f"{path.name}: {type(error).__name__}: {error}") from error
        if door.scheme != HTTPS or not self.host or not self.nodes:
            raise BadInputError("`door` is an https address, and `nodes` names at least one node")
        if len(set(self.keys)) != len(self.keys) or not all(self.keys):
            raise BadInputError("each key file holds the key of another user")
        if self.user_cap < 1 or self.seats <= self.user_cap:
            raise BadInputError("`seats` must be more than `user_cap`: the cap would not be seen")
        needed = math.ceil(self.seats / self.user_cap) + 1
        if len(self.keys) < needed:
            raise BadInputError(f"{self.seats} seats at {self.user_cap} each need {needed} keys")

    @staticmethod
    def file(name: str) -> str:
        """The path of a file the cluster file names."""
        return str(Path(name).expanduser())

    @staticmethod
    def command(argv: object) -> list[str]:
        """An argument list."""
        if not isinstance(argv, list) or not argv or not all(isinstance(a, str) for a in argv):
            raise ValueError("a command is a list of arguments")
        return argv


class Turn(threading.Thread):
    """One streamed model request, read in a thread of its own."""

    def __init__(self, suite: Suite, key: str, prompt: str, tokens: int, session: str) -> None:
        """Sends it at once."""
        super().__init__(daemon=True)
        self.link = suite.open(stream=True)
        # Kept: the connection forgets its socket once the answer's head is read.
        self.socket = self.link.sock
        self.headers = {"Authorization": f"Bearer {key}", "Content-Type": "application/json"}
        self.key, self.session = key, session
        if session:
            self.headers[SESSION] = session
        self.body = json.dumps(
            {
                "model": suite.model,
                "input": prompt,
                "stream": True,
                "max_output_tokens": tokens,
            }
        )
        # `heard`: the answer's head is here, which a request that waits for a seat does not get.
        self.heard, self.began, self.ended = (threading.Event() for _ in range(3))
        self.sent_at, self.heard_s = time.monotonic(), 0.0
        self.status = 0
        self.completed = False
        self.left = False  # its client went away on purpose
        self.error = ""  # why it ended without its last event, also when only the connection broke
        self.told = ""  # the code of the error event in the stream
        self.start()

    def run(self) -> None:
        """Reads the answer to its end."""
        try:
            self.link.request(POST, RESPONSES, self.body, self.headers)
            with self.link.getresponse() as answer:
                self.status = answer.status
                self.heard_s = time.monotonic() - self.sent_at
                self.heard.set()
                if answer.status != OK:
                    self.error = self.code(answer.read())
                    return
                self.read(answer)
        except (OSError, ValueError, AttributeError, http.client.HTTPException) as error:
            self.error = self.error or type(error).__name__
        finally:
            # Closed, not only shut down: a node learns that its client left from the closed socket.
            self.link.close()
            self.ended.set()

    def read(self, answer: http.client.HTTPResponse) -> None:
        """Reads the events of an answer."""
        for line in iter(answer.readline, b""):
            if line.startswith(b"data:"):
                self.event(line[5:].strip())

    def event(self, data: bytes) -> None:
        """Notes the first token, the end and an error."""
        with contextlib.suppress(ValueError):
            said = json.loads(data)
            kind = said.get("type", "") if isinstance(said, dict) else ""
            if kind.endswith(".delta"):
                self.began.set()
            elif kind in LAST_EVENTS:
                self.completed = self.ended_well(kind, said.get("response"))
                if not self.completed:
                    self.error = "cut short"
            elif kind in ERROR_EVENTS or (isinstance(said, dict) and said.get("error")):
                self.error = self.told = self.code(data)

    @staticmethod
    def ended_well(kind: str, response: object) -> bool:
        """Whether an answer's last event is a whole answer's, or that of one at its token limit."""
        if not isinstance(response, dict) or response.get("stop_reason") == "repetition":
            return False
        details = response.get("incomplete_details")
        status = response.get("status")
        if status == "incomplete":
            return isinstance(details, dict) and details.get("reason") == "max_output_tokens"
        reason = details.get("reason") if isinstance(details, dict) else response.get("stop_reason")
        return kind == "response.completed" and status == "completed" and reason is None

    @staticmethod
    def code(data: bytes) -> str:
        """The code in an error answer; never its text, which may name a machine."""
        try:
            said = json.loads(data)
            error = said.get("error") or said.get("response", {}).get("error") or said
            return str(error.get("code") or error.get("type") or "error")
        except (ValueError, AttributeError):
            return "error"

    def leave(self) -> None:
        """Goes away as a client does that is closed."""
        self.left = True
        with contextlib.suppress(OSError, ValueError):
            self.socket.shutdown(socket.SHUT_RDWR)

    def __str__(self) -> str:
        """How it stands, for a failure's text."""
        end = "complete" if self.completed else self.error or "no end"
        return f"status {self.status or 'none'}, {end}"


class Suite:
    """The scenarios and what they share."""

    def __init__(self, cluster: Cluster) -> None:
        """Asks the door for its model."""
        self.cluster = cluster
        self.model = ""
        self.long_tokens = LONG_TOKENS
        self.max_long_tokens = MAX_LONG_TOKENS
        self.seat_sessions: dict[tuple[str, int], str] = {}
        self._reuse_sessions: list[str] = []
        self.deadline = math.inf
        self.turns: list[Turn] = []
        self.sent: list[Turn] = []  # all of them, also those a scenario is done with
        self.lines = 0  # what the routing log had before the first of them

    def remaining(self) -> float:
        """The seconds left for the current step, bounded by the scenario's own deadline."""
        left = getattr(self, "deadline", math.inf) - time.monotonic()
        return min(self.cluster.limit_s, max(0.0, left))

    # -- the client ----------------------------------------------------------------------------------

    def open(self, *, stream: bool = False) -> http.client.HTTPConnection:
        """A connection to the door, checked against the cluster's authority."""
        limit = self.remaining()
        if limit <= 0:
            raise TooLateError(f"not within {self.cluster.limit_s:g} s: opening a connection")
        raw = socket.create_connection(self.cluster.address, min(CONNECT_S, limit))
        left = getattr(self, "deadline", math.inf) - time.monotonic()
        read_s = min(TRIES * self.cluster.limit_s, max(limit, left)) if stream else limit
        raw.settimeout(read_s)
        link = http.client.HTTPConnection(self.cluster.host, self.cluster.port)
        link.sock = self.cluster.context.wrap_socket(raw, server_hostname=self.cluster.host)
        return link

    def get(self, path: str, key: str, session: str = "") -> tuple[int, Any]:
        """The status and the JSON of one answer."""
        headers = {"Authorization": f"Bearer {key}", **({SESSION: session} if session else {})}
        link = self.open()
        try:
            link.request(GET, path, headers=headers)
            answer = link.getresponse()
            data = answer.read()
        finally:
            link.close()
        try:
            return answer.status, json.loads(data)
        except ValueError:
            return answer.status, None

    def find_model(self) -> None:
        """Takes the first model the door lists."""
        status, said = self.get(MODELS, self.cluster.keys[0])
        try:
            first = said["data"][0]
            self.model = first["id"]
        except (KeyError, IndexError, TypeError) as error:
            raise NotAsAskedError(f"the door lists no model (status {status})") from error
        if isinstance(room := first.get("max_model_len"), int) and room > SHORT_TOKENS:
            self.max_long_tokens = max(LONG_TOKENS, room - SHORT_TOKENS)
            self.long_tokens = min(self.long_tokens, self.max_long_tokens)
        # A primary has no routing log before the first request.
        with contextlib.suppress(NotAsAskedError):
            self.lines = len(self.rows())
        turn = self.send(self.cluster.keys[0], SHORT, SHORT_TOKENS)
        self.until("the end of the first answer", turn.ended.is_set)
        self.until("a routing log", self.has_log)

    def has_log(self) -> bool:
        """Whether the routing log can be read and has a new line."""
        with contextlib.suppress(NotAsAskedError):
            return len(self.rows()) > self.lines
        return False

    def send(self, key: str, prompt: str, tokens: int, session: str = "") -> Turn:
        """Starts a request."""
        turn = Turn(self, key, prompt, tokens, session)
        self.turns.append(turn)
        self.sent.append(turn)
        return turn

    def long_prompt(self) -> tuple[str, int]:
        """A prompt and token budget for an answer meant to run until its client leaves."""
        tokens = getattr(self, "long_tokens", LONG_TOKENS)
        prompt = (
            LONG
            if tokens == LONG_TOKENS
            else f"Count from 1 to {tokens}. Write one number on each line and leave none out."
        )
        return prompt, tokens

    def grow_hold(self) -> None:
        """Asks future seat-holding answers for more tokens after one ended early."""
        tokens = getattr(self, "long_tokens", LONG_TOKENS)
        most = getattr(self, "max_long_tokens", MAX_LONG_TOKENS)
        self.long_tokens = min(most, max(tokens, tokens * LONG_GROWTH))

    def hold(self, key: str) -> Turn:
        """Starts an answer that takes a seat until its client leaves, in a session of its own.

        Its prompt is its own from the first word on: an engine answers requests whose prompts begin
        alike one after another in one session, so that the seat's answer would not begin.
        """
        reuse = getattr(self, "_reuse_sessions", None)
        session = reuse.pop(0) if reuse else self.name()
        prompt, tokens = self.long_prompt()
        return self.send(key, f"{self.name()}\n{prompt}", tokens, session)

    def hold_in_session(self, key: str, session: str) -> Turn:
        """Calls `hold` while giving it a resident session to reuse when present."""
        self._reuse_sessions = [session] if session else []
        try:
            return self.hold(key)
        finally:
            self._reuse_sessions = []

    @staticmethod
    def name() -> str:
        """A session nobody had before."""
        return str(uuid.uuid4())

    def leave_all(self) -> None:
        """Ends what a scenario left behind."""
        for turn in self.turns:
            turn.leave()
        for turn in self.turns:
            turn.join(LEAVE_S)
        self.turns.clear()

    # -- the cluster ---------------------------------------------------------------------------------

    def run(self, command: list[str]) -> str:
        """Runs one of the operator's commands."""
        limit = self.remaining()
        if limit <= 0:
            raise TooLateError(
                f"not within {self.cluster.limit_s:g} s: a command of the cluster file"
            )
        try:
            done = subprocess.run(
                command, capture_output=True, text=True, timeout=limit, check=False
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            raise NotAsAskedError(
                f"a command of the cluster file: {type(error).__name__}"
            ) from error
        if done.returncode != 0:
            raise NotAsAskedError(f"a command of the cluster file ended with {done.returncode}")
        return done.stdout

    def rows(self) -> list[dict[str, Any]]:
        """The whole lines of the primary's routing log; one still being written is not one yet."""
        text = self.run(self.cluster.routing_log)
        return [json.loads(line) for line in text[: text.rfind("\n") + 1].splitlines() if line]

    def until(self, what: str, done: Callable[[], Any]) -> Any:  # noqa: ANN401
        """Waits for something and returns it."""
        end = time.monotonic() + self.remaining()
        while not (found := done()):
            if time.monotonic() > end:
                raise TooLateError(f"not within {self.cluster.limit_s:g} s: {what}")
            time.sleep(LOOK_S)
        return found

    def settled(self) -> int:
        """The number of lines in the routing log, once each request that is over has its line.

        The primary writes one line for each, also for a client that left, but a moment later.
        """
        due = self.lines + sum(turn.ended.is_set() for turn in self.sent)
        found = self.until(
            "a line in the routing log for each request",
            lambda: count if (count := len(self.rows())) >= due else 0,
        )
        if found > due:
            raise NotAsAskedError("somebody else uses the cluster: lines of others in the log")
        return found

    def answered(self, key: str, session: str = "") -> dict[str, Any]:
        """One short request, complete, and its line in the routing log."""
        before = self.settled()
        turn = self.send(key, SHORT, SHORT_TOKENS, session)
        self.until("the end of a short answer", turn.ended.is_set)
        if not turn.completed or turn.error:
            raise NotAsAskedError(f"a short request was not answered: {turn}")
        rows = self.until("a line in the routing log", lambda: self.rows()[before:])
        if len(rows) != 1:
            raise NotAsAskedError(
                "somebody else uses the cluster: more than one line in the routing log"
            )
        return rows[0]

    def at_home(self) -> tuple[str, str, str]:
        """A session with a history on a node: its name, its name in the log, and the node."""
        session = self.name()
        row = self.answered(self.cluster.keys[0], session)
        if row["node"] not in self.cluster.nodes:
            raise NotAsAskedError("no node of the cluster file answered: is one Ready?")
        return session, row["session"], row["node"]

    @contextlib.contextmanager
    def killed(self, node_id: str) -> Iterator[None]:
        """Kills a node; afterwards starts it and waits until it answers requests again."""
        node = self.cluster.nodes[node_id]
        getattr(self, "seat_sessions", {}).clear()
        try:
            # Inside: a stop that says it failed may have ended the node all the same.
            self.run(node["stop"])
            yield
        finally:
            self.leave_all()
            # The way back has its own time, also when the scenario has none left; it is added to it.
            deadline, began = self.deadline, time.monotonic()
            self.deadline = math.inf
            try:
                self.run(node["start"])
                self.until("the node takes requests again", lambda: self.takes_requests(node_id))
            finally:
                self.deadline = deadline + time.monotonic() - began

    def takes_requests(self, node_id: str) -> bool:
        """Whether the next request without a session went to the node."""
        return self.answered(self.cluster.keys[0])["node"] == node_id

    def refresh_seat(self, turn: Turn) -> Turn | None:
        """Starts a replacement when a held answer completed early; None if it ended otherwise."""
        if not turn.ended.is_set() or turn.left:
            return turn
        if not getattr(turn, "completed", False):
            if getattr(turn, "error", ""):
                raise NotAsAskedError(f"a request that takes a seat failed: {turn}")
            return None
        self.grow_hold()
        session = turn.session if isinstance(turn.session, str) else ""
        return self.hold_in_session(turn.key, session)

    def seats_running(self, held: list[Turn]) -> bool:
        """Replaces completed seat holders and reports whether every seat is running now."""
        for index, turn in enumerate(held):
            refreshed = self.refresh_seat(turn)
            if refreshed is None:
                return True
            held[index] = refreshed
        return all(
            turn.began.is_set() and not (turn.ended.is_set() and not turn.left) for turn in held
        )

    def remember_seats(self, held: Sequence[Turn]) -> None:
        """Keeps each user's seat session ids so retries reuse their resident engine slots."""
        sessions = getattr(self, "seat_sessions", None)
        if sessions is None:
            return
        counts: dict[str, int] = {}
        for turn in held:
            if isinstance(turn.session, str) and turn.session:
                slot = counts.get(turn.key, 0)
                counts[turn.key] = slot + 1
                sessions[(turn.key, slot)] = turn.session

    def take_seats(self, keys: Sequence[str], what: str) -> list[Turn]:
        """Starts one held answer per key and replaces any that completes before all run."""
        if getattr(getattr(self, "cluster", None), "routing_log", None) and self.sent:
            self.settled()
        sessions = getattr(self, "seat_sessions", {})
        counts: dict[str, int] = {}
        held: list[Turn] = []
        for key in keys:
            slot = counts.get(key, 0)
            counts[key] = slot + 1
            held.append(self.hold_in_session(key, sessions.get((key, slot), "")))
        self.until(what, lambda: self.seats_running(held))
        self.still_held(held)
        self.remember_seats(held)
        return held

    @contextlib.contextmanager
    def full(self) -> Iterator[tuple[list[Turn], Turn]]:
        """All seats taken, and one more request of another user."""
        cap, keys = self.cluster.user_cap, self.cluster.keys
        seat_keys = [keys[n // cap] for n in range(self.cluster.seats)]
        held: list[Turn] = []
        with self.holding(held):
            held.extend(self.take_seats(seat_keys, "an answer on every seat"))
            yield held, self.hold(keys[-1])

    @contextlib.contextmanager
    def holding(self, held: Sequence[Turn]) -> Iterator[None]:
        """No verdict of what is done inside stands when an answer that takes a seat ended by itself.

        The door then gave its seat to the next request, as it must. A request that gets no seat in
        time stays a fault: more free seats do not excuse the door.
        """
        try:
            yield
        except (MissingError, TooLateError, SeatEndedError):
            raise
        except NotAsAskedError:
            end = time.monotonic() + SETTLE_S
            while time.monotonic() < end:
                self.still_held(held)
                time.sleep(LOOK_S)
            raise
        self.still_held(held)

    def must_wait(self, turn: Turn, held: Sequence[Turn], why: str, *, placed: bool = True) -> bool:
        """Watches a request that must not be answered yet.

        A slow answer is not a wait: the fastest request so far shows how long an answer takes to
        begin, and the door must give the request a place in the queue. Not the slowest: an engine
        may keep a request for half a minute, and the held answers would end during the watch.

        `placed` is False for a request that its user's cap holds back: it competes for no seat,
        so the door must give it no place (R28).

        Returns:
            True when the door says that the request waits; False when the door has no route for the
            place, so that nothing shows a wait (`proven` says so at the scenario's end).
        """
        heads = [one.heard_s for one in (*held, *(one for one in self.sent if one.status == OK))]
        watch_s = max(WATCH_S, SLOWER * min(heads))
        left = getattr(self, "deadline", math.inf) - time.monotonic()
        if left <= 0:
            raise TooLateError(f"not within {self.cluster.limit_s:g} s: watching a waiting request")
        if turn.heard.wait(min(watch_s, left)):
            if turn.status == OK:
                raise NotAsAskedError(f"a request ran although {why}")
            self.until("the end of a refused request", turn.ended.is_set)
        if turn.ended.is_set():
            raise NotAsAskedError(f"a request was refused at once although it may wait: {turn}")
        try:
            place = self.position(turn)
        except MissingError:
            return False
        if placed and not place:
            raise NotAsAskedError(f"the door says that a request does not wait although {why}")
        if not placed and place is not None:
            raise NotAsAskedError(f"the door gives a request place {place} although {why}")
        return True

    @staticmethod
    def proven(waited: bool) -> None:
        """Ends a scenario whose other checks passed.

        Raises:
            MissingError: When nothing showed that the request waited.
        """
        if not waited:
            raise MissingError(
                "not shown: late headers alone do not show a wait, and the door has no route for "
                "the place in the queue"
            )

    @staticmethod
    def still_held(held: Sequence[Turn]) -> None:
        """The scenario says nothing when a seat became free by itself."""
        ended = [turn for turn in held if turn.ended.is_set() and not turn.left]
        if ended:
            completed = any(getattr(turn, "completed", False) for turn in ended)
            raise SeatEndedError(
                "not shown: an answer that takes a seat ended by itself",
                completed=completed,
            )

    @staticmethod
    def still_waits(*waiters: Turn) -> None:
        """Looks right before a seat is freed: the place may have been told as the request ran."""
        if any(turn.heard.is_set() for turn in waiters):
            raise NotAsAskedError("a request ran although all seats were taken")

    # -- the scenarios -------------------------------------------------------------------------------

    def node_dies_before_the_first_token(self) -> None:
        """R45: the primary sends the request to another node and the client notices nothing."""
        session, logged, home = self.at_home()
        prompt = " ".join(f"{self.name()[:4]}" for _ in range(self.cluster.slow_prompt_words))
        before = self.settled()
        turn = self.send(self.cluster.keys[0], f"{prompt}\n{SHORT}", SHORT_TOKENS, session)
        time.sleep(KILL_AFTER_S)
        # Asked before the stop: while the stop command still returns, another node may answer.
        began = turn.began.is_set()
        with self.killed(home):
            self.until("the end of the answer", turn.ended.is_set)
            # Cut after its first token: that token was of the node that died, so no retry is due.
            if began or (turn.began.is_set() and turn.told == CUT_CODE):
                raise NotAsAskedError(
                    "not shown: the answer began first; raise `slow_prompt_words`"
                )
            if turn.status != OK or not turn.completed or turn.error:
                raise NotAsAskedError(f"the client noticed that the node died: {turn}")
            rows = self.until("the request's line", lambda: self.rows()[before:])
            row = next((row for row in rows if row["session"] == logged), None)
            if row is None or row["retries"] != 1 or row["node"] == home:
                raise NotAsAskedError(
                    "not shown: the request was answered without a retry on another node"
                )

    def node_dies_in_the_answer(self) -> None:
        """OP12: the answer ends with an error, and the same session goes on on another node."""
        session, logged, home = self.at_home()
        prompt, tokens = self.long_prompt()
        turn = self.send(self.cluster.keys[0], prompt, tokens, session)
        self.until("the first token", turn.began.is_set)
        with self.killed(home):
            stopped_at = time.monotonic()
            self.until("the end of the cut answer", turn.ended.is_set)
            if turn.completed and time.monotonic() - stopped_at < SETTLE_S:
                raise SeatEndedError(
                    "not shown: an answer that takes a seat ended by itself",
                    completed=True,
                )
            if turn.completed or turn.told != CUT_CODE:
                raise NotAsAskedError(
                    f"a cut answer must end with the error event {CUT_CODE}: {turn}"
                )
            again = self.until("the session's next answer", lambda: self.next_row(session, logged))
            if again["node"] == home:
                raise NotAsAskedError("the session went back to the dead node")

    def next_row(self, session: str, logged: str) -> dict[str, Any] | None:
        """The line of a session's next request; None when that is the line of the one before."""
        row = self.answered(self.cluster.keys[0], session)
        return row if row["session"] == logged else None

    def queue_when_all_seats_are_taken(self) -> None:
        """R28: one more request waits and is answered when a seat is free."""
        with self.full() as (held, more):
            waited = self.must_wait(more, held, "all seats were taken")
            self.still_held(held)
            self.still_waits(more)
            held[0].leave()
            self.until("an answer once a seat is free", more.began.is_set)
        self.proven(waited)

    def queue_position(self) -> None:
        """R28: each user who waits sees the position in the queue, and it moves up."""
        with self.full() as (held, first):
            self.must_wait(first, held, "all seats were taken")
            self.has_position(first, 1)
            second = self.hold(first.key)
            self.must_wait(second, held, "all seats were taken")
            self.has_position(second, 2)
            self.has_position(first, 1)
            self.still_held(held)
            self.still_waits(first, second)
            held[0].leave()
            self.until("an answer once a seat is free", first.began.is_set)
            held.append(first)
            self.has_position(first, None)
            self.has_position(second, 1)
            self.still_waits(second)
            first.leave()
            # The door's part is done once the second request has the seat. An engine may take half a
            # minute to begin its answer, longer than the held ones last (#6943).
            self.until("the second request's seat", lambda: self.position(second) is None)
        self.until("the second answer once a seat is free", second.began.is_set)
        self.has_position(second, None)

    def has_position(self, turn: Turn, position: int | None) -> None:
        """Checks the position the door gives a request."""
        if (told := self.position(turn)) != position:
            raise NotAsAskedError(f"a request has position {told}, not {position}")

    def position(self, turn: Turn) -> object:
        """Asks for a request's position as its client does; None for one that does not wait.

        Raises:
            MissingError: When nothing has the route; any other error is a fault.
        """
        status, said = self.get(QUEUE, turn.key, turn.session)
        if status == NOT_FOUND and said in NO_ROUTE:
            raise MissingError(f"the door tells no position (status {status})")
        if status != OK or not isinstance(said, dict) or POSITION not in said:
            raise NotAsAskedError(f"the door was asked for a position: status {status}")
        return said[POSITION]

    def user_cap(self) -> None:
        """R26: a user's session over the cap waits, and nobody else does."""
        first, second = self.cluster.keys[:2]
        held: list[Turn] = []
        with self.holding(held):
            held.extend(self.take_seats([first] * self.cluster.user_cap, "the user's answers"))
            more = self.hold(first)
            waited = self.must_wait(more, held, "its user was at the cap", placed=False)
            other = self.send(second, SHORT, SHORT_TOKENS, self.name())
            self.until("the other user's answer", other.ended.is_set)
            if not other.completed:
                raise NotAsAskedError(f"another user was not answered: {other}")
            self.still_held(held)
            if more.heard.is_set():
                raise NotAsAskedError("a request ran although its user was at the cap")
            held[0].leave()
            self.until("an answer once the user is below the cap", more.began.is_set)
        self.proven(waited)

    def node_takes_the_primary_only(self) -> None:
        """R35, R36: a client with a good key gets nothing from a node itself."""
        for node_id, node in self.cluster.nodes.items():
            if not node.get("direct"):
                raise NotAsAskedError("not shown: `direct` is missing in the cluster file")
            self.until(
                "the node takes requests", lambda node_id=node_id: self.takes_requests(node_id)
            )
            for method, path in ((GET, MODELS), (POST, RESPONSES)):
                status = self.asked_directly(node, method, path)
                if status == OK:
                    raise MissingError(f"a node answers a client: {method} {path}")
                if status not in REFUSED:
                    raise NotAsAskedError(
                        f"a node did not refuse a client: {method} {path}, status {status}"
                    )

    def asked_directly(self, node: dict[str, Any], method: str, path: str) -> int:
        """The status a node gives a client; 0 when it takes no connection."""
        there = urlsplit(node["direct"])
        host, port, limit = there.hostname or "", there.port, self.cluster.limit_s
        if there.scheme == HTTPS:
            trust = ssl.create_default_context(cafile=Cluster.file(node["direct_ca"]))
            link: http.client.HTTPConnection = http.client.HTTPSConnection(
                host, port, timeout=10, context=trust
            )
        else:
            link = http.client.HTTPConnection(host, port, timeout=10)
        asked = {"model": self.model, "input": SHORT, "max_output_tokens": SHORT_TOKENS}
        headers = {
            "Authorization": f"Bearer {self.cluster.keys[0]}",
            "Content-Type": "application/json",
        }
        try:
            link.connect()
            # A node that took the connection and thinks for long has not refused.
            link.sock.settimeout(limit)
            link.request(method, path, json.dumps(asked) if method == POST else None, headers)
            return link.getresponse().status
        except ssl.SSLCertVerificationError as error:
            # Nothing was asked: an old `direct_ca` says nothing about what the node would answer.
            raise NotAsAskedError(
                f"the certificate of a node fails the check against `direct_ca`: {method} {path}"
            ) from error
        except TimeoutError as error:
            if link.sock is None:
                return 0
            raise NotAsAskedError(f"a node did not refuse a client: {method} {path}") from error
        except (OSError, http.client.HTTPException) as error:
            if there.scheme == HTTPS and TLS_ALERT not in (getattr(error, "reason", None) or ""):
                # No TLS refusal: a node that speaks plain HTTP here may answer everybody.
                # On the same port: 443 is HTTPS's own, and 80 is another service.
                at = there.netloc if there.port else f"{there.netloc}:{HTTPS_PORT}"
                plain = there._replace(scheme="http", netloc=at).geturl()
                return self.asked_directly({**node, "direct": plain}, method, path)
            return 0
        finally:
            link.close()


SCENARIOS: Final[dict[str, Callable[[Suite], None]]] = {
    "node-dies-before-the-first-token": Suite.node_dies_before_the_first_token,
    "node-dies-in-the-answer": Suite.node_dies_in_the_answer,
    "queue-when-all-seats-are-taken": Suite.queue_when_all_seats_are_taken,
    "queue-position": Suite.queue_position,
    "user-cap": Suite.user_cap,
    "node-takes-the-primary-only": Suite.node_takes_the_primary_only,
}
# What a scenario waits for (dreamference/ragon-tracker). Only `MissingError` counts as expected.
OPEN_ISSUES: Final[dict[str, int]] = {}


def attempt_scenario(suite: Suite, name: str) -> None:
    """Runs a scenario, starting over up to `TRIES` times when a held answer completes early.

    Each step waits at most `limit_s` and the whole scenario has one wall-clock budget of
    `TRIES * limit_s` (plus at most `LEAVE_S` to join closed turns).
    """
    for attempt in range(TRIES):
        if not suite.model:
            suite.find_model()
        try:
            SCENARIOS[name](suite)
            return
        except SeatEndedError as error:
            left = getattr(suite, "deadline", math.inf) - time.monotonic()
            if not error.completed or attempt + 1 >= TRIES or left <= WATCH_S:
                raise
            suite.grow_hold()
            suite.leave_all()
            if getattr(getattr(suite, "cluster", None), "routing_log", None) and suite.sent:
                suite.settled()


def run_scenario(suite: Suite, name: str) -> dict[str, Any]:
    """Runs one scenario and says how it went."""
    began, issue = time.monotonic(), OPEN_ISSUES.get(name)
    result, detail = "unexpected-pass" if issue else "pass", ""
    limit_s = getattr(getattr(suite, "cluster", None), "limit_s", None)
    if isinstance(limit_s, (int, float)):
        suite.deadline = began + TRIES * float(limit_s)
    try:
        attempt_scenario(suite, name)
    except MissingError as error:
        result, detail = "expected-fail" if issue else "fail", str(error)
    except NotAsAskedError as error:
        result, detail = "fail", str(error)
    except (OSError, ValueError, KeyError) as error:
        result, detail = "fail", type(error).__name__
    finally:
        suite.leave_all()
        if hasattr(suite, "deadline"):
            suite.deadline = math.inf
    row = {"scenario": name, "result": result, "seconds": round(time.monotonic() - began, 1)}
    return {**row, **({"issue": issue} if issue else {}), **({"detail": detail} if detail else {})}


def main(argv: Sequence[str] | None = None) -> int:
    """Runs the suite."""
    parser = argparse.ArgumentParser(description="The FrontDoor's two-box end-to-end suite")
    parser.add_argument("cluster", type=Path, help="the cluster file (see the top of this script)")
    parser.add_argument("--only", default="", help=f"some of: {', '.join(SCENARIOS)}")
    parser.add_argument("--out", type=Path, help="write the results there as JSON")
    args = parser.parse_args(argv)
    names = [name for name in args.only.split(",") if name] or list(SCENARIOS)
    try:
        if unknown := set(names) - set(SCENARIOS):
            raise BadInputError(f"no such scenario: {', '.join(sorted(unknown))}")
        suite = Suite(Cluster(args.cluster))
    except BadInputError as error:
        sys.stderr.write(f"bad input: {error}\n")
        return BAD_INPUT
    results = []
    for name in names:
        results.append(found := run_scenario(suite, name))
        issue = f" (#{found['issue']})" if found.get("issue") else ""
        detail = found.get("detail", "")
        sys.stdout.write(f"{found['result']:<15} {name}{issue} {found['seconds']} s {detail}\n")
        sys.stdout.flush()
    if args.out:
        args.out.write_text(json.dumps({"scenarios": results}, indent=1) + "\n", encoding="utf-8")
    red = [found for found in results if found["result"] not in ("pass", "expected-fail")]
    return RED if red else GOOD


if __name__ == "__main__":
    raise SystemExit(main())
