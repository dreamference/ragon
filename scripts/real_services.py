#!/usr/bin/env python3
"""Ask the nightly service questions and atomically publish a redacted receipt."""

import argparse
import fcntl
import hashlib
import http.client
import json
import os
import random
import re
import socket
import sys
import tempfile
import time
from collections.abc import Callable
from email.utils import parsedate_to_datetime
from pathlib import Path
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

RETRY = (5, 15, 45)
RIGHT = "right answer"
WRONG = "wrong answer"
OUTAGE = "outage"
UNKNOWN = "unknown"
GET = "GET"
WAIT_CAP = 60
PAIR_SIZE = 2
DIGEST = "sha256"
HTTP_RANGE = range(100, 600)
LIMITS = {429, 502, 503, 504}
TIMEOUT = 15
MAX_BODY = 2 * 1024 * 1024
KINDS = {"str": str, "int": int, "float": float, "bool": bool, "dict": dict, "list": list}
REFUSALS = re.compile(
    r"access denied|blocked|captcha|forbidden|rate.limit|suspended|throttl|too many requests|\b(?:403|429)\b",
    re.IGNORECASE,
)
IDENTIFIER = re.compile(r"[a-z][a-z0-9_-]{0,63}")
LINE = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._/-]{0,79}")


class NoRedirect(HTTPRedirectHandler):
    """Treat a redirect as a response from the question's configured origin."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        """Keep the original response instead of sending a second request."""


def retry_wait(value: str, now: float, base: int, chance: Callable[[], float]) -> float:
    """Use a nonnegative Retry-After, capped at 60 seconds, or the jittered schedule."""
    value = value.strip()
    if re.fullmatch(r"[0-9]+", value):
        digits = value.lstrip("0") or "0"
        return min(int(digits[: len(str(WAIT_CAP)) + 1]), WAIT_CAP)
    try:
        date = parsedate_to_datetime(value)
        if date.tzinfo is not None and (delay := date.timestamp() - now) >= 0:
            return min(delay, WAIT_CAP)
    except (ValueError, OverflowError, OSError):
        pass
    return base * (1 + chance() / 5)


def exchange(url: str, method: str = "GET", data: object = None) -> tuple[int, str, bytes]:
    """Make one bounded HTTP request, without following a redirect."""
    content = None if data is None else json.dumps(data).encode()
    headers = {} if content is None else {"Content-Type": "application/json"}
    request = Request(url, method=method, data=content, headers=headers)
    try:
        response = build_opener(NoRedirect()).open(request, timeout=TIMEOUT)
    except HTTPError as error:
        response = error
    with response:
        status = response.code
        wait = response.headers.get("Retry-After", "")
        body = b"" if status in LIMITS else response.read(MAX_BODY + 1)
        declared = response.headers.get("Content-Length")
        if len(body) > MAX_BODY or (declared and declared != str(len(body))):
            body = b""
        return status, wait, body


def engine_refusal(body: dict[str, Any]) -> bool:
    """Recognize a named engine's refusal in the service's structured response."""
    failures = body.get("unresponsive_engines")
    return isinstance(failures, list) and any(
        isinstance(pair, list)
        and len(pair) == PAIR_SIZE
        and isinstance(pair[0], str)
        and bool(pair[0].strip())
        and isinstance(pair[1], str)
        and REFUSALS.search(pair[1])
        for pair in failures
    )


def classify(status: int, raw: bytes, question: dict[str, Any]) -> str:
    """Evaluate status and required JSON fields before accepting an answer."""
    if digest := question.get(DIGEST):
        answer_matches = (
            status == question.get("status", 200) and hashlib.sha256(raw).hexdigest() == digest
        )
        return UNKNOWN if not raw or status in {401, 403} else RIGHT if answer_matches else WRONG
    try:
        body = json.loads(raw)
    except (ValueError, RecursionError):
        return UNKNOWN
    if isinstance(body, dict) and engine_refusal(body) and not body.get("results"):
        return OUTAGE
    if status in {401, 403}:
        return UNKNOWN
    if status != question.get("status", 200) or not isinstance(body, dict):
        return WRONG
    matches_shape = all(
        type(body.get(key)) is KINDS[kind] for key, kind in question["fields"].items()
    )
    matches_values = all(
        key in body and body[key] == value for key, value in question.get("equals", {}).items()
    )
    return RIGHT if matches_shape and matches_values else WRONG


def connection_failure(
    error: Exception, question: dict[str, Any], send: Callable[..., tuple[int, str, bytes]]
) -> str:
    """Call no name, a refusal or no answer in time an outage only if a plain request fails too."""
    cause = error.reason if isinstance(error, URLError) else error
    absent = isinstance(cause, (TimeoutError, socket.gaierror, ConnectionRefusedError))
    if absent and (plain := question.get("plain_url")):
        try:
            status, _, _ = send(plain)
        except (OSError, http.client.HTTPException):
            return OUTAGE
        if status in LIMITS:
            return OUTAGE
    return UNKNOWN


def read_plan(source: Path) -> dict[str, Any]:
    """Validate identities and fields before any question is sent."""

    def unique(pairs):
        values = dict(pairs)
        if len(values) != len(pairs):
            raise ValueError("duplicate key")
        return values

    plan = json.loads(source.read_text(), object_pairs_hook=unique)
    if not LINE.fullmatch(plan["line"]) or not re.fullmatch(r"[a-f0-9]{40}", plan["commit"]):
        raise ValueError("invalid line or commit")
    sums = plan["sums"]
    if not sums or any(
        not IDENTIFIER.fullmatch(name) or not re.fullmatch(r"[a-f0-9]{64}", digest)
        for name, digest in sums.items()
    ):
        raise ValueError("invalid program sums")
    seen = set()
    for question in plan["questions"]:
        key = (question["service"], question["question"])
        if key in seen or not all(IDENTIFIER.fullmatch(name) for name in key):
            raise ValueError("invalid or duplicate question")
        seen.add(key)
        validate_question(question)
    if not seen:
        raise ValueError("no questions")
    return plan


def validate_question(question: dict[str, Any]) -> None:
    """Refuse a malformed request or expectation."""
    for url in (question["url"], question.get("plain_url", question["url"])):
        parsed = urlsplit(url)
        if (
            parsed.scheme not in {"http", "https"}
            or not parsed.hostname
            or parsed.username is not None
        ):
            raise ValueError("invalid request URL")
    if question.get("method", GET) not in {GET, "POST"}:
        raise ValueError("unsupported method")
    if not isinstance(question["fields"], dict) or any(
        kind not in KINDS for kind in question["fields"].values()
    ):
        raise ValueError("invalid field types")
    if not isinstance(question.get("equals", {}), dict):
        raise ValueError("invalid expected values")
    status = question.get("status", 200)
    if type(status) is not int or status not in HTTP_RANGE:
        raise ValueError("invalid expected status")
    if type(question.get("repeat", False)) is not bool:
        raise ValueError("invalid repeat setting")
    if DIGEST in question and not re.fullmatch(r"[a-f0-9]{64}", question[DIGEST]):
        raise ValueError("invalid expected sum")


def publish(output: Path, receipt: dict[str, Any]) -> None:
    """Replace the receipt atomically with a flushed, complete JSON document."""
    with tempfile.NamedTemporaryFile(mode="w", dir=output.parent, delete=False) as handle:
        pending = Path(handle.name)
        try:
            json.dump(receipt, handle, allow_nan=False)
            handle.write("\n")
            handle.flush()
            os.fsync(handle.fileno())
            pending.replace(output)
        finally:
            pending.unlink(missing_ok=True)


def ask(question, clock, sleep, chance, send, record) -> str:
    """Record every attempt before waiting, and retry only a harmless limited request."""
    method = question.get("method", GET)
    tries = len(RETRY) + 1 if question.get("repeat", method == GET) else 1
    for attempt in range(1, tries + 1):
        start = clock()
        wait = 0.0
        retry = False
        try:
            status, delay, body = send(question["url"], method, question.get("body"))
        except (OSError, http.client.HTTPException, ValueError) as error:
            kind = connection_failure(error, question, send)
        else:
            kind = OUTAGE if status in LIMITS else classify(status, body, question)
            retry = status in LIMITS and attempt < tries
            wait = retry_wait(delay, clock(), RETRY[attempt - 1], chance) if retry else 0
        record(
            {
                "service": question["service"],
                "question": question["question"],
                "kind": kind,
                "attempt": attempt,
                "start": start,
                "end": clock(),
                "wait": wait,
            }
        )
        if not retry:
            return kind
        sleep(wait)
    raise AssertionError("question has no attempts")


def run(
    source: Path,
    output: Path,
    *,
    clock: Callable[[], float] = time.time,
    sleep: Callable[[float], None] = time.sleep,
    chance: Callable[[], float] = random.random,
    send: Callable[..., tuple[int, str, bytes]] = exchange,
) -> str:
    """Run one plan with an exclusive writer and a fail-closed in-progress receipt."""
    output = output.resolve()
    with output.with_name(output.name + ".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        rows: list[dict[str, Any]] = []
        receipt = {"start": clock(), "end": None, "result": UNKNOWN, "requests": rows}
        publish(output, receipt)
        plan = read_plan(source)
        receipt.update({key: plan[key] for key in ("line", "commit", "sums")})
        publish(output, receipt)

        def record(row):
            rows.append(row)
            publish(output, receipt)

        kinds = {
            ask(question, clock, sleep, chance, send, record) for question in plan["questions"]
        }
        end = clock()
        if end < receipt["start"]:
            kinds.add(UNKNOWN)
        result = WRONG if kinds & {UNKNOWN, WRONG} else OUTAGE if OUTAGE in kinds else RIGHT
        receipt.update(end=end, result=result)
        publish(output, receipt)
        return result


def main() -> int:
    """Run the nightly plan without displaying request or response data."""
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--output", type=Path, default=Path("real-services.json"))
    args = parser.parse_args()
    try:
        return 0 if run(args.plan, args.output) == RIGHT else 1
    except BlockingIOError:
        sys.stderr.write("real-services: a writer is already running\n")
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        sys.stderr.write("real-services: cannot read the plan or write the receipt\n")
    return 2


if __name__ == "__main__":
    sys.exit(main())
