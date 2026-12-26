"""Does SGLang stop generating when the client closes a stream? `check.py <launch_server args>`, run by run.sh.

Starts standin_server.py, closes streams of /v1/responses and /v1/chat/completions (with and without
tools, before the first token, twelve at once, beside one that stays open) and exits 0 when every
closed one left the scheduler within WITHIN_S and the open ones went on to their own end. The cases
run at once; each is known by its own token limit, of which /v1/responses passes two less.
"""

import json
import socket
import subprocess
import sys
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

PORT = 30999
EVENTS = Path("/tmp/events")
LOG = Path("/tmp/server.log")
START_S = 120.0
WITHIN_S = 5.0
RESERVED = 2
FORGOTTEN = "the state was deleted in TokenizerManager"

TEXT = "Count from 1 to 3000."
TOOL = {"name": "shell", "description": "run", "parameters": {"type": "object", "properties": {}}}
RESPONSES: dict[str, Any] = {"model": "m", "input": TEXT, "stream": True}
CHAT: dict[str, Any] = {
    "model": "m",
    "messages": [{"role": "user", "content": TEXT}],
    "stream": True,
}
# Name: path, body, the body's key for the token limit.
ENDPOINTS: dict[str, tuple[str, dict[str, Any], str]] = {
    "responses": ("/v1/responses", RESPONSES, "max_output_tokens"),
    "responses+tools": (
        "/v1/responses",
        {**RESPONSES, "tools": [{"type": "function", **TOOL}]},
        "max_output_tokens",
    ),
    "chat": ("/v1/chat/completions", CHAT, "max_tokens"),
    "chat+tools": (
        "/v1/chat/completions",
        {**CHAT, "tools": [{"type": "function", "function": TOOL}]},
        "max_tokens",
    ),
}


def events(kind: str) -> list[dict[str, Any]]:
    """The scheduler's events of one kind so far."""
    lines = EVENTS.read_text(encoding="utf-8").splitlines()
    return [event for event in map(json.loads, lines) if event["event"] == kind]


def started(limit: int) -> set[str]:
    """The ids of the requests a case sent, as the scheduler got them."""
    return {event["rid"] for event in events("start") if 0 <= limit - event["limit"] <= RESERVED}


def running(limit: int) -> set[str]:
    """Those of them the scheduler still holds."""
    return started(limit) - {event["rid"] for event in events("end")}


def open_stream(endpoint: str, limit: int) -> socket.socket:
    """Sends one streaming request and leaves the answer unread."""
    path, body, key = ENDPOINTS[endpoint]
    data = json.dumps({**body, key: limit}).encode()
    head = f"POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n"
    stream = socket.create_connection(("127.0.0.1", PORT))
    stream.sendall(f"{head}Content-Length: {len(data)}\r\n\r\n".encode() + data)
    return stream


def close_streams(endpoint: str, limit: int, seconds: float, count: int) -> tuple[bool, str]:
    """Closes `count` streams after `seconds` and waits for the scheduler to drop them."""
    streams = [open_stream(endpoint, limit) for _ in range(count)]
    time.sleep(seconds)
    before = running(limit)
    for stream in streams:
        stream.close()
    closed = time.monotonic()
    while running(limit) and time.monotonic() < closed + WITHIN_S:
        time.sleep(0.1)
    left = running(limit)
    aborts = [event for event in events("abort") if event["rid"] in before]
    return (
        len(before) == count and not left,
        f"running before the close {len(before)}, {time.monotonic() - closed:.1f} s after it "
        f"{len(left)}, aborts at the scheduler {len(aborts)}",
    )


def keep_stream(endpoint: str, limit: int) -> tuple[bool, str]:
    """Reads one stream to its end while the others are closed."""
    with open_stream(endpoint, limit) as stream:
        stream.settimeout(30)
        tail = b""
        while b"\r\n0\r\n\r\n" not in tail:
            got = stream.recv(65536)
            if not got:
                break
            tail = (tail + got)[-65536:]
    ends = [event for event in events("end") if event["rid"] in started(limit)]
    whole = [end["reason"] for end in ends] == ["length"]
    return whole, f"ended by {[(end['reason'], end['tokens']) for end in ends]}"


def start_server() -> subprocess.Popen[bytes]:
    """Starts the server and waits until it takes connections."""
    EVENTS.touch()
    command = [sys.executable, str(Path(__file__).with_name("standin_server.py")), str(EVENTS)]
    address = ["--host", "127.0.0.1", "--port", str(PORT)]
    with LOG.open("wb") as log:
        server = subprocess.Popen([*command, *sys.argv[1:], *address], stdout=log, stderr=log)
    stop = time.monotonic() + START_S
    while time.monotonic() < stop and server.poll() is None:
        try:
            with socket.create_connection(("127.0.0.1", PORT), timeout=2):
                return server
        except OSError:
            time.sleep(0.5)
    sys.exit("the server did not start:\n" + LOG.read_text(encoding="utf-8")[-3000:])


def main() -> int:
    """Runs every case at once and prints one line for each."""
    server = start_server()
    cases: dict[str, tuple[Callable[..., tuple[bool, str]], tuple[Any, ...]]] = {
        "responses, left open": (keep_stream, ("responses", 200)),
        "chat, left open": (keep_stream, ("chat", 210)),
    }
    limit = 5000
    for endpoint in ENDPOINTS:
        for name, seconds, count in (
            ("closed after 2 s", 2.0, 1),
            ("closed before the first token", 0.5, 1),
            ("twelve closed at once", 3.0, 12),
        ):
            cases[f"{endpoint}, {name}"] = (close_streams, (endpoint, limit, seconds, count))
            limit += 10
    failed = 0
    with ThreadPoolExecutor(len(cases)) as pool:
        results = {name: pool.submit(run, *args) for name, (run, args) in cases.items()}
        for name, result in results.items():
            passed, text = result.result()
            failed += not passed
            sys.stdout.write(f"{'PASS' if passed else 'FAIL'} {name}: {text}\n")
    forgotten = LOG.read_text(encoding="utf-8").count(FORGOTTEN)
    server.terminate()
    sys.stdout.write(f"failed {failed} of {len(cases)}; '{FORGOTTEN}' {forgotten} times\n")
    return 1 if failed or forgotten else 0


if __name__ == "__main__":
    sys.exit(main())
