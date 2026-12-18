#!/usr/bin/env python3
r"""Rebuild the conformance run's node: fresh seeded home, web server, both sessions, its values.

    python scripts/ask_conformance_node.py --home HOME --url http://127.0.0.1:PORT \
        --log NODE.log --serve "ragon web serve --port PORT"

Prints the values `ask_conformance_run.py` reads, so it serves as its `--reset` command: a
server it started before is stopped, the throwaway home is removed and seeded again, and the
server starts with `HOME` there and its model at `RAGON_ASK_MODEL_URL`. The server must run
under a host name starting `askconf-`, so put that wrapper in `--serve`; the serve command also
starts the accounts service the sign-in asks (`python -m dreamference.accounts.accounts_service`)
and waits for it, and names the tree's `ragon-admin` in `RAGON_ADMIN_BIN` (the node reads its state
through it). `--stop` only stops it.
The pid file and the log stay outside the home, which is removed.
"""

from __future__ import annotations

import argparse
import contextlib
import http.client
import json
import os
import shlex
import shutil
import signal
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tests"), str(ROOT)]

import ask_conformance_evidence as evidence  # noqa: E402 (lives with the tests)
import ask_conformance_seed as seeding  # noqa: E402

READER = "owner"
PRIMARY = "primary"
WINDOWS = "nt"


def pid_file(home: Path) -> Path:
    """Beside the home, so that removing the home keeps it."""
    return home.with_name(f"{home.name}.pid")


def started(pid: int) -> str:
    """When the process with this id began, or "" when there is none.

    An id is used again once its process has gone; the start time tells the two apart.
    """
    if os.name == WINDOWS:
        asked = ["powershell", "-NoProfile", "-Command", f"(Get-Process -Id {pid}).StartTime.Ticks"]
    else:
        asked = ["ps", "-o", "lstart=", "-p", str(pid)]
    return subprocess.run(asked, capture_output=True, text=True, check=False).stdout.strip()


def group_gone(pid: int) -> bool:
    """Whether the server's process group is empty; our own dead child is collected first."""
    with contextlib.suppress(ChildProcessError):
        os.waitpid(pid, os.WNOHANG)
    try:
        os.killpg(pid, 0)
    except ProcessLookupError:
        return True
    except PermissionError:
        # XNU answers EPERM, not ESRCH, for the group of a leader that has exited and is only a zombie.
        return _only_zombies(pid)
    return False


def _only_zombies(pgid: int) -> bool:
    """Whether every process left in the group is a zombie (state Z), which is as good as gone."""
    states = subprocess.run(
        ["ps", "-A", "-o", "pgid=,stat="], capture_output=True, text=True, check=False
    ).stdout.split("\n")
    for line in states:
        fields = line.split()
        if len(fields) == 2 and fields[0] == str(pgid) and not fields[1].startswith("Z"):
            return False
    return True


def end(pid: int, seconds: float = 20) -> None:
    """End the server with its children, by force when it has not gone in time."""
    if os.name == WINDOWS:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], capture_output=True, check=False)
        return
    with contextlib.suppress(ProcessLookupError, PermissionError):
        os.killpg(pid, signal.SIGTERM)
        limit = time.monotonic() + seconds
        while not group_gone(pid):
            if time.monotonic() > limit:
                with contextlib.suppress(ProcessLookupError, PermissionError):
                    os.killpg(pid, signal.SIGKILL)
                break
            time.sleep(0.1)
        group_gone(pid)


def stop(home: Path) -> None:
    """Stop the server this script started here, with its children; no other process."""
    record = pid_file(home)
    if not record.exists():
        return
    pid, began = json.loads(record.read_text(encoding="utf-8"))
    if began and started(pid) == began:
        end(pid)
    record.unlink()


def start(home: Path, serve: str, log: Path) -> subprocess.Popen[bytes]:
    """Start the server apart from this process, writing to the log only."""
    env = dict(os.environ)
    if model := env.get("RAGON_ASK_MODEL_URL"):
        env["DREAMFERENCE_VLLM_HOST"] = model
    command = serve if os.name == WINDOWS else shlex.split(serve)
    with log.open("ab") as out:
        server = subprocess.Popen(
            command,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=out,
            stderr=out,
            start_new_session=True,
        )
    pid_file(home).write_text(json.dumps([server.pid, started(server.pid)]), encoding="utf-8")
    return server


def ask(url: str, path: str, token: str = "", body: dict[str, str] | None = None) -> Any:  # noqa: ANN401 (any JSON)
    """One JSON request to the node."""
    if not url.startswith(("http://", "https://")):
        raise ValueError(f"not a node address: {url}")
    # The node refuses a change that does not name its own page as the origin, as a browser does.
    headers = {"content-type": "application/json", "origin": url.rstrip("/")}
    if token:
        headers["authorization"] = f"Bearer {token}"
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(f"{url.rstrip('/')}{path}", data=data, headers=headers)
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def sign_in(url: str, name: str, password: str) -> str:
    """A session token for a seeded account."""
    body = {"username": name, "password": password}
    return ask(url, "/api/auth/login", body=body)["access_token"]


def wait_until_up(server: subprocess.Popen[bytes], url: str, seconds: float) -> None:
    """Until the server answers at all; one that exited is reported at once."""
    end = time.monotonic() + seconds
    while True:
        if server.poll() is not None:
            raise RuntimeError(f"the server exited with {server.returncode}; see the log")
        try:
            ask(url, "/api/admin/v1/nodes")
            return
        except urllib.error.HTTPError:  # a refusal is an answer
            return
        except (OSError, ValueError, http.client.HTTPException):
            if time.monotonic() > end:
                raise
            time.sleep(0.5)


def primary(url: str, token: str) -> dict[str, Any]:
    """The node the run works on, which must be a seeded one by its name."""
    body = ask(url, "/api/admin/v1/nodes", token)
    nodes = body if isinstance(body, list) else body.get("items", body.get("nodes", []))
    if not nodes or not all(str(node["name"]).startswith(evidence.PREFIX) for node in nodes):
        raise RuntimeError(f"not a seeded test node: every name must start {evidence.PREFIX}")
    return next((node for node in nodes if node.get("role") == PRIMARY), nodes[0])


def rebuild(options: argparse.Namespace) -> dict[str, str]:
    """A fresh node, and the values its rows are filled with."""
    home = options.home
    evidence.guard(home)  # refuses the account's own home before anything is removed
    stop(home)
    shutil.rmtree(home)
    home.mkdir()
    values = seeding.seed(seeding.use_home(home))
    server = start(home, options.serve, options.log)
    try:
        wait_until_up(server, options.url, options.wait)
        password, admin = values["$step_up_password"], values["$admin_user"]
        token = sign_in(options.url, f"{evidence.PREFIX}{READER}", password)
        values |= {"token": token, "page_token": sign_in(options.url, admin, password)}
        node = primary(options.url, token)
    except BaseException:
        stop(home)
        raise
    return values | {"$node_primary": node["id"], "$name_primary": node["name"]}


def main(argv: list[str] | None = None) -> int:
    """Rebuild the node and print its values, or stop it."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--home", type=Path, required=True)
    parser.add_argument("--stop", action="store_true")
    parser.add_argument("--url")
    parser.add_argument("--log", type=Path)
    parser.add_argument("--serve")
    parser.add_argument("--wait", type=float, default=120)
    options = parser.parse_args(argv)
    options.home = options.home.resolve()
    if options.stop:
        stop(options.home)
        return 0
    if not (options.url and options.log and options.serve):
        parser.error("--url, --log and --serve are needed to rebuild")
    if options.log.resolve().is_relative_to(options.home):
        parser.error("--log must be outside --home, which is removed")
    sys.stdout.write(json.dumps(rebuild(options)) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
