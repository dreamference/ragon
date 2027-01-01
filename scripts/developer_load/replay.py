"""Replay a sealed agent workload through the streaming Responses endpoint."""

from __future__ import annotations

import hashlib
import json
import math
import threading
import time
import urllib.request
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

LEVELS = (1, 2, 4, 6, 8, 10)
ROUNDS = (1, 2)


def request(base, path, body=None, timeout=90):
    data = None if body is None else json.dumps(body).encode()
    return urllib.request.urlopen(
        urllib.request.Request(
            base.rstrip("/") + path, data=data, headers={"Content-Type": "application/json"}
        ),
        timeout=timeout,
    )


def positive_count(value):
    if type(value) is not int or value < 1:
        raise ValueError("missing positive token count")
    return value


def load_corpus(path, digest):
    data = Path(path).read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError("corpus digest differs from run identity")
    corpus = json.loads(data)
    sessions = corpus["sessions"]
    if len(sessions) != 10 or len({s["trace"] for s in sessions}) != 10:
        raise ValueError("ten distinct sessions required")
    for session in sessions:
        if len(session["turns"]) != 6 or not corpus["tools"][session["tools"]]:
            raise ValueError("incomplete session")
        last = 0
        for turn in session["turns"]:
            positive_count(turn["input_tokens"])
            positive_count(turn["output_tokens"])
            if not last < turn["end"] <= len(session["items"]):
                raise ValueError("incomplete history")
            if not math.isfinite(turn["pause_s"]) or turn["pause_s"] < 0:
                raise ValueError("invalid recorded pause")
            last = turn["end"]
    return corpus


class Journal:
    def __init__(self, path):
        self.file = path.open("x", encoding="utf-8", buffering=1)
        self.lock = threading.Lock()

    def put(self, **row):
        with self.lock:
            self.file.write(json.dumps(row, allow_nan=False) + "\n")

    def close(self):
        self.file.close()


def answer(url, model, body):
    """Retain timing evidence, excluding stream events that contain no output."""
    # Power samples use the same clock, including on systems with a coarse monotonic clock.
    start = time.perf_counter()
    utc = time.time()
    first = None
    stamps = []
    terminal = None
    with request(url, "/v1/responses", body) as stream:
        if stream.headers.get_content_type() != "text/event-stream":
            raise ValueError("expected an event stream")
        for line in stream:
            if time.perf_counter() - start > 180:
                raise TimeoutError("turn exceeds deadline")
            if not line.startswith(b"data:"):
                continue
            data = line[5:].strip()
            if data == b"[DONE]":
                break
            event = json.loads(data)
            kind = event["type"]
            now = time.perf_counter()
            if kind in {"error", "response.failed"} or terminal:
                raise ValueError("failed or duplicate stream terminal")
            item = event.get("item", {})
            content = kind in {
                "response.output_text.delta",
                "response.reasoning_text.delta",
                "response.function_call_arguments.delta",
                "response.custom_tool_call_input.delta",
            } and event.get("delta")
            atomic = (
                kind == "response.output_item.added"
                and item.get("type") == "function_call"
                and item.get("arguments")
            )
            if content or atomic:
                first = now if first is None else first
                stamps.append((kind, now - start))
            if kind in {"response.completed", "response.incomplete"}:
                response = event["response"]
                if response["model"] != model or response.get("stop_reason") == "repetition":
                    raise ValueError("different model or repetition stop")
                capped = (
                    response["status"] == "incomplete"
                    and response["incomplete_details"]["reason"] == "max_output_tokens"
                )
                finished = kind == "response.completed" and response["status"] == "completed"
                if not (capped or finished):
                    raise ValueError("unexpected completion status")
                usage = response["usage"]
                terminal = (
                    now,
                    positive_count(usage["input_tokens"]),
                    positive_count(usage["output_tokens"]),
                )
    if not terminal or first is None:
        raise ValueError("missing output, usage or completion")
    end, inputs, outputs = terminal
    return dict(
        start=start,
        utc=utc,
        first=first,
        end=end,
        input_tokens=inputs,
        output_tokens=outputs,
        events=stamps,
    )


class Clients:
    def __init__(self, corpus, url, model, journal):
        self.corpus, self.url, self.model, self.journal = corpus, url, model, journal

    def turn(self, seat, turn, prefix, **labels):
        session = self.corpus["sessions"][seat]
        spec = session["turns"][turn]
        body = dict(
            model=self.model,
            input=session["items"][: spec["end"]],
            instructions=prefix + "\n" + session["instructions"],
            tools=self.corpus["tools"][session["tools"]],
            tool_choice="auto",
            parallel_tool_calls=True,
            stream=True,
            store=False,
            max_output_tokens=spec["output_tokens"],
        )
        row = dict(seat=seat, turn=turn, pause_s=spec["pause_s"], **labels)
        try:
            row.update(answer(self.url, self.model, body))
        except Exception as exc:
            self.journal.put(**row, error=type(exc).__name__)
            raise
        self.journal.put(**row)
        return row

    def group(self, seats, level, round_id, stop=None, ready=None):
        """Keep all seats present through the measured window or the power hour."""
        gate = threading.Barrier(len(seats))
        done = threading.Event()
        counter = []
        lock = threading.Lock()
        labels = dict(level=level, round=round_id)

        def client(seat):
            prefix = uuid.uuid4().hex
            try:
                self.turn(seat, 0, prefix, phase="warm", **labels)
                gate.wait(timeout=200)
                if ready is not None:
                    ready.set()
                lap = 0
                while not done.is_set() and (stop is None or not stop.is_set()):
                    for turn in range(1 if lap == 0 else 0, 6):
                        pause = self.corpus["sessions"][seat]["turns"][turn]["pause_s"]
                        if done.wait(pause) or (stop and stop.is_set()):
                            return
                        if turn == 0:
                            prefix = uuid.uuid4().hex
                        phase = "load" if stop else ("measured" if lap == 0 else "background")
                        self.turn(seat, turn, prefix, phase=phase, **labels)
                    if lap == 0 and stop is None:
                        with lock:
                            counter.append(seat)
                            if len(counter) == len(seats):
                                done.set()
                    lap += 1
            except BaseException:
                done.set()
                gate.abort()
                raise

        with ThreadPoolExecutor(max_workers=len(seats)) as pool:
            list(pool.map(client, seats))


def curve(clients):
    for round_id in ROUNDS:
        levels = LEVELS if round_id == 1 else reversed(LEVELS)
        for level in levels:
            groups = [[n] for n in range(10)] if level == 1 else [list(range(level))]
            for seats in groups:
                clients.group(seats, level, round_id)
