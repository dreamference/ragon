"""Harness for the remote-sessions conformance tests T1-T12 (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §10.1).

Two binaries decide whether a conformance test runs: `RAGON_CONFORM_CODEX` names an unmodified
`codex` built from the pinned tag, `RAGON_CONFORM_RAGON` names the `ragon` built from main. A test
that needs one calls `binary(name)` and is skipped when the variable is unset, so Linux CI without
the cached build stays green and the box run sets both. Every process runs in a temporary
`CODEX_HOME` and a temporary home, on loopback, and never touches the node's model server.
"""

import asyncio
import contextlib
import os
import re
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

NOISE = re.compile(r"^(WARNING: proceeding|Using Ragon node|Note: node )")


def binary(name: str) -> str:
    """The binary for `codex` or `ragon`, or a skip when its variable is unset or not a file."""
    path = os.environ.get(f"RAGON_CONFORM_{name.upper()}", "")
    if not path or not Path(path).is_file():
        pytest.skip(f"RAGON_CONFORM_{name.upper()} names no binary")
    return path


def environment(home: Path) -> dict:
    """A process environment that sees only `home`."""
    keep = {k: v for k, v in os.environ.items() if k in ("PATH", "LANG", "TZ")}
    (home / "codex").mkdir(parents=True, exist_ok=True)
    return {**keep, "HOME": str(home), "CODEX_HOME": str(home / "codex"), "RUST_LOG": "off"}


def run(path: str, args: list[str], home: Path, timeout: int = 20) -> tuple[int, str]:
    """Runs `path args` and returns (exit code, normalized stderr+stdout).

    The launcher's node notices are dropped: they name this machine and are not part of the answer.
    """
    done = subprocess.run(
        [path, *args],
        env=environment(home),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=timeout,
        text=True,
        check=False,
    )
    lines = [line for line in done.stdout.splitlines() if not NOISE.match(line)]
    # Ragon prints its own notices first (trust hint, memories line); a refusal starts at "error".
    for index, line in enumerate(lines):
        if re.match(r"^error\b", line, re.I):
            lines = lines[index:]
            break
    return done.returncode, "\n".join(lines).strip()


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


@contextlib.contextmanager
def app_server(path: str, home: Path, *args: str, wait_for=None, timeout: float = 15):
    """A running `app-server` with `args`; `wait_for()` returns true once it listens."""
    proc = subprocess.Popen(
        [path, "app-server", *args],
        env=environment(home),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + timeout
        while not wait_for():
            if proc.poll() is not None or time.monotonic() > deadline:
                raise AssertionError(f"app-server did not come up (exit {proc.poll()})")
            time.sleep(0.05)
        yield proc
    finally:
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


async def http(port: int, request: bytes) -> bytes:
    """Sends one request to loopback and reads the answer head (a listener may keep the line open)."""
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(request)
    await writer.drain()
    try:
        return await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 3)
    except (TimeoutError, asyncio.IncompleteReadError):
        return b""
    finally:
        writer.close()


def status_line(answer: bytes) -> str:
    return answer.split(b"\r\n", 1)[0].decode("latin-1") if answer else "(no answer)"


def python() -> str:
    return sys.executable
