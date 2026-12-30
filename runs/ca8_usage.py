"""Generate live CA8 traffic and compare its observed worker and ledger deltas."""

import concurrent.futures
import json
import os
import ssl
import stat
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

from native_candidate import need


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """Keep disposable credentials on the nominated node origin."""

    def redirect_request(self, *args, **kwargs):
        return None


def key_file(name):
    """Read an owner-only file containing one disposable key."""
    file = Path(need(name))
    info = file.stat()
    if (
        not stat.S_ISREG(info.st_mode)
        or info.st_uid != os.getuid()
        or stat.S_IMODE(info.st_mode) != 0o600
    ):
        raise ValueError("use a private fixture credential file")
    return file.read_text(encoding="utf-8").strip()


def control(*args):
    """Read a normalized live observation or apply a fixture-only transition."""
    result = subprocess.run(
        [need("CA8_FIXTURE_CONTROL"), *args],
        capture_output=True,
        timeout=300,
        check=True,
    )
    return json.loads(result.stdout) if result.stdout.strip() else None


def connect(key, session, stream):
    """Use the actual Messages endpoint with a stable Claude Code session."""
    context = ssl.create_default_context(cafile=need("NODE_CA"))
    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({}),
        NoRedirect(),
        urllib.request.HTTPSHandler(context=context),
    )
    endpoint = need("LAN_HTTPS").rstrip("/")
    if not endpoint.startswith("https://"):
        raise ValueError("the fixture must use TLS")
    payload = {
        "model": need("CA8_MODEL"),
        "stream": stream,
        "max_tokens": 1024 if stream else 48,
        "messages": [
            {
                "role": "user",
                "content": (
                    "List the numbers from one to one thousand on separate lines."
                    if stream
                    else f"Write two short sentences about rain. Reference {session[:8]}."
                ),
            }
        ],
    }
    request = urllib.request.Request(
        endpoint + "/v1/messages",
        data=json.dumps(payload).encode(),
        headers={
            "Content-Type": "application/json",
            "anthropic-version": "2023-06-01",
            "x-api-key": key,
            "x-claude-code-session-id": session,
        },
    )
    return opener.open(request, timeout=120)


def turn(key, role, session):
    """Measure one completed turn and resolve its actual worker route."""
    start = time.monotonic()
    with connect(key, session, False) as response:
        answer = json.load(response)
        reference = response.headers.get("request-id")
    end = time.monotonic()
    if not reference or answer["type"] != "message":
        raise ValueError("the real Messages reply has no route correlation ID")
    route = control("route", reference)
    usage = answer["usage"]
    return {
        "input": sum(
            usage.get(name, 0)
            for name in (
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            )
        ),
        "output": usage["output_tokens"],
        "worker": route["worker"],
        "key": role,
        "session": session,
        "start": start,
        "end": end,
    }


def conversation(key, role):
    """Carry out three serial turns of one conversation."""
    session = str(uuid.uuid4())
    return [turn(key, role, session) for _ in range(3)]


def delta(before, after):
    """Subtract equally shaped persisted counters."""
    if len(before) != 3 or len(after) != 3:
        raise ValueError("expected request, input and output counters")
    return [new - old for old, new in zip(before, after, strict=True)]


def status(key):
    """Read the real authentication decision after a revocation."""
    try:
        with connect(key, str(uuid.uuid4()), False) as response:
            return response.status
    except urllib.error.HTTPError as error:
        with error:
            body = json.load(error)
            if error.code == 401 and body.get("error", {}).get("type") == "authentication_error":
                return 401
            return 0


def disconnect(key):
    """Close the real stream after text, before the final usage frame."""
    with connect(key, str(uuid.uuid4()), True) as response:
        for line in response:
            if not line.startswith(b"data: {"):
                continue
            event = json.loads(line[6:])
            if event["type"] == "message_delta" and "usage" in event:
                raise ValueError("the response ended before the disconnect")
            if event["type"] == "content_block_delta" and event.get("delta", {}).get("text"):
                return
    raise ValueError("the disconnected response never emitted text")


def exercise(head, pin):
    """Produce sanitized comparisons using real requests and fixture observations."""
    keys = {role: key_file(f"CA8_USAGE_{role.upper()}") for role in ("left", "right", "disconnect")}
    if len(set(keys.values())) != 3:
        raise ValueError("use three distinct disposable keys")
    before = control("snapshot")
    turns = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        for _ in range(5):
            pair = [pool.submit(conversation, keys[role], role) for role in ("left", "right")]
            turns.extend(turn for job in pair for turn in job.result())
            if {row["worker"] for row in turns} == {"primary", "secondary"}:
                break
    after = control("snapshot")
    stop_tokens = control("stop-tokens")
    key_counts = {
        role: delta(before["keys"][role], after["keys"][role]) for role in ("left", "right")
    }
    engines = {
        role: {
            "counts": delta(before["engines"][role], after["engines"][role]),
            "stop_tokens": stop_tokens[role],
        }
        for role in ("primary", "secondary")
    }
    disconnect(keys["disconnect"])
    disconnected = control("snapshot")
    disconnected_counts = delta(after["keys"]["disconnect"], disconnected["keys"]["disconnect"])
    control("restart")
    restarted = control("snapshot")
    auth_before = status(keys["left"])
    revocation = control("revoke", "left")
    ttl = revocation["cache_ttl"]
    if not isinstance(ttl, int) or not 1 <= ttl <= 300:
        raise ValueError("invalid fixture revocation cache interval")
    began = time.monotonic()
    time.sleep(ttl + 1)
    auth_after = status(keys["left"])
    auth_control = status(keys["right"])
    return {
        "head": head,
        "engine": pin,
        "turns": turns,
        "keys": key_counts,
        "engines": engines,
        "disconnect": {"visible_delta": True, "final_usage": False, "counts": disconnected_counts},
        "restart": {
            "before": {
                role: delta(before["keys"][role], disconnected["keys"][role])
                for role in ("left", "right", "disconnect")
            },
            "after": {
                role: delta(before["keys"][role], restarted["keys"][role])
                for role in ("left", "right", "disconnect")
            },
        },
        "revocation": {
            "before": auth_before,
            "after": auth_after,
            "control": auth_control,
            "elapsed": time.monotonic() - began,
            "cache_ttl": ttl,
        },
    }


if __name__ == "__main__":
    print(json.dumps(exercise(*sys.argv[1:])))
