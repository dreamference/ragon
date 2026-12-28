#!/usr/bin/env python3
"""Check that the packaged Windows engine zip serves a completion.

    python windows_engine_zip_check.py ragon-engine-<version>-windows-gfx1151.zip MODEL_DIR

Unpacks the zip into an empty folder, compares its files with its own ENGINE-MANIFEST.txt, starts
`ragon-serve.exe` from there as a node without an SDK would (PATH cut to System32, no HIP_PATH or
ROCM_PATH), asks one question with a known answer and stops the server. A missing DLL, a server that
does not start, a wrong answer or a run over `LIMIT_S` fails the check with one plain line and the end
of the server's log. Standard library only: the release job runs it from a sparse checkout.
"""

from __future__ import annotations

import argparse
import contextlib
import ctypes
import hashlib
import http.client
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
import zipfile
import zlib
from pathlib import Path
from typing import Any, Final

EXE: Final[str] = "ragon-serve.exe"
MANIFEST: Final[str] = "ENGINE-MANIFEST.txt"
WEIGHT_INDEX: Final[str] = "model.safetensors.index.json"
# The whole run, model load included. The engine job's own limit (25 minutes) must stay above it, so
# that this check, not the runner, ends a server that hangs.
LIMIT_S: Final[float] = 480.0
POLL_S: Final[float] = 0.5
LOG_LINES: Final[int] = 60
QUESTION: Final[str] = "What is 17 * 3? Reply with only the number."
# The whole reply, not a part of it: a reply that only mentions 51 can still answer something else. The
# server sends the model's reasoning apart from the reply.
ANSWER: Final[str] = "51"
# Room for the model's reasoning before the answer.
MAX_TOKENS: Final[int] = 1024
SDK_VARIABLES: Final[tuple[str, ...]] = ("HIP_PATH", "HIP_PATH_64", "ROCM_PATH")
# The Windows loader's exit codes (NTSTATUS), as scripts/package_windows_engine.ps1 names them.
LOADER_FAULTS: Final[dict[int, str]] = {
    0xC0000135: "a DLL was not found",
    0xC0000139: "an entry point was not found",
    0xC000007B: "a DLL has the wrong image format",
    0xC0000142: "a DLL failed to initialise",
}


class CheckFailedError(Exception):
    """The zip does not serve; the message is the reason in plain words."""


def unpack(zip_path: Path, folder: Path) -> None:
    """Unpack the zip and compare every file with the zip's own manifest.

    Args:
        zip_path: The release's engine zip.
        folder: An empty folder.

    Raises:
        CheckFailedError: The zip is unreadable, or its files are not the manifest's.
    """
    try:
        with zipfile.ZipFile(zip_path) as archive:
            archive.extractall(folder)
        manifest = (folder / MANIFEST).read_text(encoding="utf-8")
    except (OSError, EOFError, RuntimeError, ValueError, zipfile.BadZipFile, zlib.error) as error:
        raise CheckFailedError(f"the zip cannot be unpacked: {error}") from error
    listed = {name: sha for sha, name in re.findall(r"^([0-9a-f]{64})  (.+)$", manifest, re.M)}
    for name, sha in listed.items():
        if not (folder / name).is_file():
            raise CheckFailedError(f"{name} is missing from the zip")
        try:
            content = (folder / name).read_bytes()
        except OSError as error:
            raise CheckFailedError(f"{name} from the zip cannot be read: {error}") from error
        if hashlib.sha256(content).hexdigest() != sha:
            raise CheckFailedError(f"{name} is not the file the manifest names")
    if EXE not in listed:
        raise CheckFailedError(f"the manifest does not name {EXE}")


def server_environment() -> dict[str, str]:
    """Return this environment without any SDK, so only the zip's own DLLs can be found."""
    env = {k: v for k, v in os.environ.items() if k.upper() not in (*SDK_VARIABLES, "PATH")}
    windows = os.environ.get("SYSTEMROOT", r"C:\Windows")
    env["PATH"] = rf"{windows}\System32;{windows}"
    return env


def exit_reason(code: int) -> str:
    """Say why the server ended, naming the Windows loader's faults."""
    status = code & 0xFFFFFFFF
    if status in LOADER_FAULTS:
        return f"{EXE} did not load: {LOADER_FAULTS[status]}"
    return f"{EXE} ended with exit code {code}"


def fetch(url: str, body: dict[str, Any] | None = None) -> bytes:
    """Return the answer to one request to the server, never through a proxy."""
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, data, {"Content-Type": "application/json"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=LIMIT_S) as response:
        content: bytes = response.read()
    return content


def wait_until_healthy(process: subprocess.Popen[bytes], url: str) -> None:
    """Wait for `/health`; the run's timer ends the wait by ending the server."""
    while process.poll() is None:
        with contextlib.suppress(OSError, http.client.HTTPException):
            fetch(f"{url}/health")
            return
        time.sleep(POLL_S)
    raise CheckFailedError(f"{exit_reason(process.poll() or 0)} before it was ready")


def ask(process: subprocess.Popen[bytes], url: str) -> str:
    """Ask the question and return the server's text when it is right.

    Raises:
        CheckFailedError: The request failed, or the answer is wrong.
    """
    body = {
        "model": "engine-check",
        "messages": [{"role": "user", "content": QUESTION}],
        "temperature": 0,
        "max_tokens": MAX_TOKENS,
    }
    try:
        reply = json.loads(fetch(f"{url}/v1/chat/completions", body))
        content = reply["choices"][0]["message"]["content"]
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")[:500]
        raise CheckFailedError(f"the completion failed: HTTP {error.code} {detail}") from error
    except (OSError, http.client.HTTPException, ValueError, LookupError, TypeError) as error:
        raise CheckFailedError(f"the completion failed: {error!r}") from error
    # Ragon's own client takes only a string: the number 51 is an answer no user would see.
    if not isinstance(content, str):
        raise CheckFailedError(f"the completion has no text: its content is {content!r}")
    text = content.strip()
    if text != ANSWER:
        raise CheckFailedError(f"wrong answer to {QUESTION!r}: {text!r}")
    if process.poll() is not None:
        raise CheckFailedError(f"{exit_reason(process.poll() or 0)} while it answered")
    return text


def serve_and_ask(folder: Path, model: Path, log: Path) -> str:
    """Start the unpacked server, ask it, and stop it whatever happened after its launch.

    Args:
        folder: The unpacked zip.
        model: The checkpoint folder.
        log: Where the server's output goes.

    Returns:
        The server's answer.

    Raises:
        CheckFailedError: The server did not start, did not answer rightly, or ran out of time.
    """
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    # One session and a short context: the check needs one answer, not the node's memory plan.
    command = [str(folder / EXE), "--model", str(model), "--served-model-name", "engine-check"]
    command += ["--host", "127.0.0.1", "--port", str(port)]
    command += ["--sessions", "1", "--max-context", "16384"]
    with log.open("wb") as output:
        try:
            process = subprocess.Popen(
                command,
                cwd=folder,
                env=server_environment(),
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.STDOUT,
            )
        except OSError as error:
            raise CheckFailedError(f"{EXE} did not start: {error}") from error
        # Nothing may stand between the launch and this `try`: its `finally` is what stops the server.
        try:
            return ask_within_limit(process, f"http://127.0.0.1:{port}")
        finally:
            process.kill()
            process.wait()


def ask_within_limit(process: subprocess.Popen[bytes], url: str) -> str:
    """Wait for the server and ask it, ending it when `LIMIT_S` is over.

    Raises:
        CheckFailedError: The time limit could not be set, or the server did not answer rightly in time.
    """
    timed_out = threading.Event()

    def end_at_limit() -> None:
        timed_out.set()
        process.kill()

    timer = threading.Timer(LIMIT_S, end_at_limit)
    try:
        timer.start()
    except RuntimeError as error:
        raise CheckFailedError(f"the time limit could not be set: {error}") from error
    stage = "starting"
    try:
        wait_until_healthy(process, url)
        stage = "answering"
        return ask(process, url)
    except CheckFailedError as error:
        if timed_out.is_set():
            raise CheckFailedError(f"no answer within {LIMIT_S:g} s: still {stage}") from error
        raise
    finally:
        timer.cancel()


def weight_files(model: Path) -> set[str]:
    """Return the weight files the server opens: those the index names, or the single file without one.

    Raises:
        OSError: The index is there and cannot be read.
        ValueError: The index is not one.
    """
    try:
        index = json.loads((model / WEIGHT_INDEX).read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {"model.safetensors"}
    except ValueError as error:
        raise ValueError(f"{WEIGHT_INDEX} is not JSON: {error}") from error
    shards = index.get("weight_map") if isinstance(index, dict) else None
    if not isinstance(shards, dict) or not shards:
        raise ValueError(f"{WEIGHT_INDEX} has no weight_map")
    if not all(isinstance(name, str) for name in shards.values()):
        raise ValueError(f"{WEIGHT_INDEX} names a weight file that is not a string")
    return set(shards.values())


def require_model(model: Path) -> None:
    """Refuse to run without the checkpoint; a check that skipped would let any zip ship.

    Every file the server needs is opened, not only looked up: a file can be listed and still be
    closed to this account, and the server would then fail without saying what to stage.

    Raises:
        CheckFailedError: A file the server needs is missing, or this account cannot read it.
    """
    try:
        names = {"config.json", "tokenizer.json", *weight_files(model)}
        names.update(path.name for path in model.glob("*.safetensors"))
        for name in sorted(names):
            with (model / name).open("rb"):
                pass
    except (OSError, ValueError) as error:
        raise CheckFailedError(
            f"the check's model is not staged: copy the {model.name} checkpoint (config.json, tokenizer "
            f"and *.safetensors) to {model} on this machine, readable by the runner's account ({error})"
        ) from error


def check(zip_path: Path, model: Path) -> str:
    """Run the whole check and return the server's answer.

    Raises:
        CheckFailedError: The zip does not serve, or the model is not staged on this machine.
    """
    require_model(model)
    with tempfile.TemporaryDirectory(prefix="engine-zip-", ignore_cleanup_errors=True) as scratch:
        folder, log = Path(scratch) / "engine", Path(scratch) / "server.log"
        folder.mkdir()
        unpack(zip_path, folder)
        try:
            return serve_and_ask(folder, model.resolve(), log)
        except CheckFailedError:
            if log.exists():
                lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
                print("\n".join(["--- the server's log ends:", *lines[-LOG_LINES:]]))  # noqa: T201 - CLI output
            raise


def main(argv: list[str] | None = None) -> int:
    """Check the zip named on the command line; 0 when it serves, 1 when it does not."""
    parser = argparse.ArgumentParser(description="Check that the Windows engine zip serves.")
    parser.add_argument("zip", type=Path, help="the engine zip that ships")
    parser.add_argument("model", type=Path, help="the checkpoint folder to serve")
    args = parser.parse_args(argv)
    if hasattr(ctypes, "windll"):
        # A missing DLL ends the process instead of opening a dialog nobody can close.
        ctypes.windll.kernel32.SetErrorMode(0x0001 | 0x0002)
    try:
        answer = check(args.zip, args.model)
    except CheckFailedError as error:
        print(f"::error::{args.zip.name}: {error}")  # noqa: T201 - CLI output
        return 1
    print(f"{args.zip.name} serves: {QUESTION!r} answered {answer!r}")  # noqa: T201 - CLI output
    return 0


if __name__ == "__main__":
    sys.exit(main())
