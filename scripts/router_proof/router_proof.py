# ruff: noqa: PLR2004 - JSON-RPC method names, members and states are the protocol's literals
"""The router's pause proof, client side (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.3, T17, S25).

One client connection through the primary's gate (the router) starts a thread on the primary `P`
and one on the secondary `S`, then breaks `S` with a shell command, checks the pause, holds input,
mends `S` and checks that the input is delivered once and nothing is lost. `run.sh` stages the
gates on two nodes and calls this; the tests call `Proof` on loopback.

Checks (each prints `PROOF PASS <check>` or `PROOF FAIL <check>: <why>`; nodes appear only as P/S):

- t17: both threads start, `thread/list` shows both (one merged list), the P thread answers.
- paused: the S thread gets `thread/status/changed` systemError and Codex's retrying `error` line
  naming node S and the time (UTC); the P thread keeps answering while S is down.
- list: during the outage `thread/list` still shows the S thread, its name "Paused since ...".
- held: a `turn/start` sent to the paused S thread gets no answer while S is down.
- delivered: after the mend it gets exactly one result, and its turn completes exactly once.
- kept: the input text is in the S thread's turns exactly once; both thread ids are as before; the
  list after holds every id it held before (nothing lost, nothing deleted).

Usage: router_proof.py --address HOST:PORT --server-name NAME --ca FILE --token-env VAR
       --model ID --break CMD --mend CMD [--on-ready CMD] [--on-paused CMD] [--wait SECONDS]
"""

import argparse
import asyncio
import base64
import contextlib
import json
import os
import secrets
import ssl
import subprocess
import sys
import time
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from dreamference.vllm_server.model_gate_router import Handshake, WsLink

PAUSE_WORDS = "node S is unreachable since"
PAUSED_NAME = "Paused since"
SHORT_S = 60.0
HELD_QUIET_S = 5.0

Hook = Callable[[], Awaitable[bool]]


def say(line: str) -> None:
    """One output line, flushed (the orchestrator reads them as they come)."""
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


class Client:
    """One JSON-RPC connection: requests by id, every message kept, waits on a condition."""

    def __init__(self, link: WsLink) -> None:
        """Starts reading the link."""
        self.link = link
        self.seen: list[dict[str, Any]] = []
        self.changed = asyncio.Condition()
        self.next_id = 100
        self.reader = asyncio.ensure_future(self.read())

    async def read(self) -> None:
        """Keeps every message (answers and notifications) until the link ends."""
        while (message := await self.link.recv()) is not None:
            async with self.changed:
                self.seen.append(message)
                self.changed.notify_all()

    async def send(self, method: str, params: dict[str, Any] | None = None) -> int:
        """Sends a request; returns its id."""
        self.next_id += 1
        body: dict[str, Any] = {"id": self.next_id, "method": method}
        if params is not None:
            body["params"] = params
        await self.link.send(body)
        return self.next_id

    async def until(
        self, test: Callable[[dict[str, Any]], bool], seconds: float
    ) -> dict[str, Any] | None:
        """The first message (seen or coming) that passes the test; None after `seconds`."""

        def found() -> dict[str, Any] | None:
            return next((m for m in self.seen if test(m)), None)

        async with self.changed:
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self.changed.wait_for(lambda: found() is not None), seconds)
            return found()

    async def answer(self, ident: int, seconds: float = SHORT_S) -> dict[str, Any] | None:
        """The answer to request `ident`."""
        return await self.until(lambda m: m.get("id") == ident and "method" not in m, seconds)

    async def call(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        """A request and its answer (an `error` member, or {} when none came)."""
        return await self.answer(await self.send(method, params)) or {}

    def answers(self, ident: int) -> int:
        """How many answers request `ident` got."""
        return sum(1 for m in self.seen if m.get("id") == ident and "method" not in m)

    def completions(self, turn: str) -> int:
        """How many `turn/completed` named the turn."""
        return sum(
            1
            for m in self.seen
            if m.get("method") == "turn/completed"
            and (m.get("params") or {}).get("turn", {}).get("id") == turn
        )


async def attach(
    address: tuple[str, int], server_name: str, ca: str, token: str
) -> tuple[WsLink, asyncio.StreamWriter]:
    """The client's upgrade at the primary's gate, TLS under the proof's CA, with the bearer."""
    context = ssl.create_default_context(cafile=ca)
    reader, writer = await asyncio.wait_for(
        asyncio.open_connection(*address, ssl=context, server_hostname=server_name), SHORT_S
    )
    key = base64.b64encode(secrets.token_bytes(16))
    writer.write(
        b"GET / HTTP/1.1\r\nHost: " + server_name.encode() + b"\r\nUpgrade: websocket\r\n"
        b"Connection: Upgrade\r\nSec-WebSocket-Key: " + key + b"\r\nSec-WebSocket-Version: 13\r\n"
        b"Authorization: Bearer " + token.encode() + b"\r\n\r\n"
    )
    await writer.drain()
    head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), SHORT_S)
    if not Handshake.verify(head, key):
        writer.close()
        status = head.split(b"\r\n", 1)[0].decode("latin-1", "replace")
        msg = f"the primary refused the attach: {status}"
        raise ConnectionError(msg)
    return WsLink(reader, writer, server_side=False), writer


def user_texts(thread: dict[str, Any]) -> list[str]:
    """The text of every user input in a thread's turns."""
    texts: list[str] = []
    for turn in thread.get("turns") or []:
        for item in turn.get("items") or []:
            if item.get("type") == "userMessage":
                texts += [c.get("text", "") for c in item.get("content") or [] if "text" in c]
    return texts


def listed(answer: dict[str, Any]) -> dict[str, str]:
    """Thread id to name (or preview) of a `thread/list` answer."""
    rows = (answer.get("result") or {}).get("data") or []
    return {r["id"]: r.get("name") or r.get("preview") or "" for r in rows if "id" in r}


class Proof:
    """The proof on one connection; `ok` is False after any FAIL line."""

    def __init__(self, client: Client, model: str | None, wait_s: float) -> None:
        """Keeps the connection, the model that places a thread on S, and the outage limit."""
        self.client = client
        self.model = model
        self.wait_s = wait_s
        self.ok = True
        self.stamp = f"router-proof-{int(time.time())}-{secrets.token_hex(3)}"
        self.threads: dict[str, str] = {}
        self.before: dict[str, str] = {}

    def check(self, name: str, passed: bool, why: str = "") -> bool:
        """Prints the check's line."""
        say(f"PROOF PASS {name}" if passed else f"PROOF FAIL {name}: {why}")
        self.ok = self.ok and passed
        return passed

    async def start(self, node: str, params: dict[str, Any]) -> bool:
        """Starts a thread and runs one turn in it, so the thread is real and listed."""
        started = await self.client.call("thread/start", params)
        thread = ((started.get("result") or {}).get("thread") or {}).get("id")
        if not self.check(f"t17 thread started on {node}", bool(thread), str(started.get("error"))):
            return False
        self.threads[node] = thread
        turn = await self.turn(thread, f"{self.stamp} {node} first: answer with one word")
        return turn is not None and await self.completed(turn, node, self.wait_s)

    async def turn(self, thread: str, text: str) -> str | None:
        """`turn/start` with one text input; the turn id, or None."""
        params = {"threadId": thread, "input": [{"type": "text", "text": text}]}
        answer = await self.client.call("turn/start", params)
        return ((answer.get("result") or {}).get("turn") or {}).get("id")

    async def completed(self, turn: str, node: str, seconds: float) -> bool:
        """Waits for the turn's `turn/completed`."""
        done = await self.client.until(
            lambda m: (
                m.get("method") == "turn/completed"
                and (m.get("params") or {}).get("turn", {}).get("id") == turn
            ),
            seconds,
        )
        return self.check(f"turn completed on {node}", done is not None, "no turn/completed")

    async def t17(self) -> bool:
        """Both threads, one merged list, the P thread answers."""
        info = {"clientInfo": {"name": "router-proof", "version": "1"}}
        init = await self.client.call("initialize", info)
        if not self.check("initialize", "result" in init, str(init.get("error"))):
            return False
        await self.client.link.send({"method": "initialized"})
        if not (await self.start("P", {}) and await self.start("S", {"model": self.model})):
            return False
        if not await self.resume_and_fork():
            return False
        self.before = listed(await self.client.call("thread/list", {}))
        missing = sorted(name for name, thread in self.threads.items() if thread not in self.before)
        both = not missing
        self.check(
            "t17 merged list shows both threads",
            both,
            f"{len(self.before)} rows, missing {missing}",
        )
        return self.check("t17 threads differ", self.threads["P"] != self.threads["S"]) and both

    async def resume_and_fork(self) -> bool:
        """`thread/resume` and `thread/fork` of the S thread reach S; the fork is a thread of its own."""
        resumed = await self.client.call("thread/resume", {"threadId": self.threads["S"]})
        self.check("t17 resume of the S thread", "result" in resumed, str(resumed.get("error")))
        forked = await self.client.call("thread/fork", {"threadId": self.threads["S"]})
        fork = ((forked.get("result") or {}).get("thread") or {}).get("id")
        if not self.check("t17 fork of the S thread", bool(fork), str(forked.get("error"))):
            return False
        self.threads["S fork"] = fork
        read = await self.client.call("thread/read", {"threadId": fork})
        if not self.check("t17 the fork answers", "result" in read, str(read.get("error"))):
            return False
        turn = await self.turn(fork, f"{self.stamp} S fork: answer with one word")
        return turn is not None and await self.completed(turn, "the S fork", self.wait_s)

    async def p_answers(self, when: str) -> bool:
        """The P thread answers a read."""
        read = await self.client.call("thread/read", {"threadId": self.threads["P"]})
        return self.check(f"P thread answers {when}", "result" in read, str(read.get("error")))

    async def paused(self) -> bool:
        """S's thread shows the pause (status and the retrying line); P keeps answering."""
        s = self.threads["S"]

        def status(m: dict[str, Any]) -> bool:
            params = m.get("params") or {}
            return (
                m.get("method") == "thread/status/changed"
                and params.get("threadId") == s
                and (params.get("status") or {}).get("type") == "systemError"
            )

        def line(m: dict[str, Any]) -> bool:
            params = m.get("params") or {}
            text = (params.get("error") or {}).get("message", "")
            return (
                m.get("method") == "error"
                and params.get("willRetry") is True
                and PAUSE_WORDS in text
            )

        shown = await self.client.until(status, SHORT_S * 3)
        self.check("paused: S thread status systemError", shown is not None, "no status change")
        said = await self.client.until(line, SHORT_S)
        self.check("paused: retrying line names node S and the time", said is not None, "no line")
        return shown is not None and said is not None and await self.p_answers("while S is down")

    async def outage(self, on_paused: Hook | None) -> int | None:
        """While S is down: the list row and a held turn; returns the held request's id."""
        rows = listed(await self.client.call("thread/list", {}))
        name = rows.get(self.threads["S"], "")
        self.check("list: S thread listed while paused", self.threads["S"] in rows, "missing")
        self.check("list: name says Paused since", name.startswith(PAUSED_NAME), "plain name")
        if on_paused is not None:
            self.check("tui: the client shows the pause line", await on_paused(), "not seen")
        params = {"threadId": self.threads["S"], "input": [{"type": "text", "text": self.marker}]}
        held = await self.client.send("turn/start", params)
        early = await self.client.answer(held, HELD_QUIET_S)
        self.check("held: no answer while S is down", early is None, json.dumps(early)[:200])
        return held if early is None else None

    @property
    def marker(self) -> str:
        """The held input's text: unique to this run."""
        return f"{self.stamp} S held: answer with one word"

    async def delivered(self, held: int) -> bool:
        """The held turn is answered once and completes once; the input is in the thread once."""
        answer = await self.client.answer(held, self.wait_s)
        turn = (((answer or {}).get("result") or {}).get("turn") or {}).get("id")
        self.check(
            "delivered: the held turn/start is answered", bool(turn), json.dumps(answer)[:200]
        )
        if not turn or not await self.completed(turn, "S after the mend", self.wait_s):
            return False
        await asyncio.sleep(HELD_QUIET_S)
        self.check(
            "delivered: one answer", self.client.answers(held) == 1, str(self.client.answers(held))
        )
        self.check("delivered: one completion", self.client.completions(turn) == 1, "twice")
        read = await self.client.call(
            "thread/read", {"threadId": self.threads["S"], "includeTurns": True}
        )
        texts = user_texts((read.get("result") or {}).get("thread") or {})
        return self.check(
            "kept: the input is in the thread once", texts.count(self.marker) == 1, str(len(texts))
        )

    async def kept(self) -> bool:
        """The proof's threads are all still listed, with the same ids (nothing lost or deleted)."""
        after = listed(await self.client.call("thread/list", {}))
        missing = sorted(set(self.threads.values()) - set(after))
        self.check("kept: every proof thread is listed", not missing, f"{len(missing)} missing")
        return await self.p_answers("after the mend") and not missing


async def outage_run(proof: Proof, breaks: Hook, mends: Hook, on_paused: Hook | None) -> bool:
    """break, check the pause, hold input, mend, check delivery.

    S is mended whatever happens after the break: a dropped link or any other error in a check
    must not leave the secondary broken.
    """
    if not proof.check("break S", await breaks(), "the break command failed"):
        return False
    mended = False
    try:
        if not await proof.paused():
            return False
        held = await proof.outage(on_paused)
        mended = True
        if not proof.check("mend S", await mends(), "the mend command failed") or held is None:
            return False
        return await proof.delivered(held) and await proof.kept()
    finally:
        if not mended:
            await mends()


async def prove(
    open_client: Callable[[], Awaitable[Client]],
    hooks: dict[str, Hook | None],
    model: str | None,
    wait_s: float,
) -> bool:
    """The whole proof on one connection; True when every check passed."""
    client = await open_client()
    proof = Proof(client, model, wait_s)
    try:
        if not await proof.t17():
            return False
        if hooks.get("on_ready") is not None and not await hooks["on_ready"]():
            proof.check("tui: started", False, "the on-ready command failed")
        breaks, mends = hooks.get("break"), hooks.get("mend")
        if breaks is None or mends is None:
            return proof.ok
        return await outage_run(proof, breaks, mends, hooks.get("on_paused")) and proof.ok
    finally:
        client.reader.cancel()
        await client.link.close()


def shell_hook(command: str | None) -> Hook | None:
    """A hook that runs a shell command (its output passes through); True on exit 0."""
    if not command:
        return None

    async def run() -> bool:
        done = await asyncio.to_thread(subprocess.run, command, shell=True, check=False)
        return done.returncode == 0

    return run


def parse(argv: list[str] | None) -> argparse.Namespace:
    """The command line."""
    parser = argparse.ArgumentParser(description="The router's pause proof (client side)")
    parser.add_argument("--address", required=True, help="HOST:PORT of the primary's proof gate")
    parser.add_argument("--server-name", required=True)
    parser.add_argument("--ca", required=True)
    parser.add_argument("--token-env", required=True, help="Variable that holds the bearer")
    parser.add_argument(
        "--model", required=True, help="A model only S serves (places a thread on S)"
    )
    for hook in ("break", "mend", "on-ready", "on-paused"):
        parser.add_argument(f"--{hook}", default=None)
    parser.add_argument("--wait", type=float, default=900.0, help="Outage and turn limit, seconds")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    """Runs the proof; 0 when every check passed."""
    args = parse(argv)
    host, _, port = args.address.rpartition(":")
    token = os.environ.get(args.token_env, "")
    if not token:
        say(f"PROOF FAIL setup: {args.token_env} is empty")
        return 2

    async def open_client() -> Client:
        link, _ = await attach((host, int(port)), args.server_name, args.ca, token)
        return Client(link)

    async def go() -> bool:
        hooks = {
            k: shell_hook(getattr(args, k)) for k in ("break", "mend", "on_ready", "on_paused")
        }
        return await prove(open_client, hooks, args.model, args.wait)

    passed = asyncio.run(go())
    say("PROOF RESULT pass" if passed else "PROOF RESULT fail")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
