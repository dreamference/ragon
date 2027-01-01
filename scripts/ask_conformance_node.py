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

With `--member-admin PATH` (that node's `ragon-admin`) it also makes a second node: its own
throwaway home beside the first (`<home>-member`), paired to the primary by the pairing's own
steps, answering over a loopback sshd that only this account may use (POSIX only). The primary
lists it only on the rows that name it (ask_conformance_stage_a).

`--member-admin auto` is the whole recipe for that second node: the rig writes a self-contained
`ragon-admin` beside the log (absolute interpreter and tree, since sshd gives the command a minimal
environment; it is also the primary's `RAGON_ADMIN_BIN`, so row 62 can hide the source checkout),
makes `/run/sshd` and installs `openssh-server` when it runs as root without them. A path names
a `ragon-admin` of the caller's own instead. `--remote-reach` adds `$remote_url` (this host's
address on a non-loopback interface, same port) for row 89; `--serve` must bind it.
"""

from __future__ import annotations

import argparse
import contextlib
import getpass
import http.client
import io
import json
import os
import random
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tests"), str(ROOT)]

from ask_candidate_browser import start_tick  # noqa: E402

import ask_conformance_evidence as evidence  # noqa: E402 (lives with the tests)
import ask_conformance_seed as seeding  # noqa: E402
import ask_conformance_stage_a as stage_a  # noqa: E402
from ask_conformance_staging import write_member_record  # noqa: E402

from dreamference.link_or_copy import link_or_copy  # noqa: E402
from dreamference.node.node_admin_runtime import NodeAdminRuntime  # noqa: E402
from dreamference.node.node_pairing import INFO_OPERATION, NodePairing  # noqa: E402
from dreamference.node.node_serve import NodeServe  # noqa: E402

READER = "owner"
AUTO = "auto"
PRIMARY = "primary"
WINDOWS = "nt"
LOOPBACK = "127.0.0.1"
MEMBER_NAME = f"{evidence.PREFIX}second"
SSHD = "/usr/sbin/sshd"
# What an authorized_keys option value cannot hold.
UNQUOTABLE = frozenset('"\n')
SIGN_IN_TRIES = 3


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


def end_on_windows(pid: int) -> None:
    """End the server with its children, or raise PermissionError where Windows refuses to.

    A session with a reduced token may not end it, and two servers can share a port there: a new
    one beside it would look like a rebuild.
    """
    began = started(pid)
    asked = ["taskkill", "/T", "/F", "/PID", str(pid)]
    ended = subprocess.run(asked, capture_output=True, text=True, check=False)
    # It also fails when only a child was already gone, so the server itself is looked at.
    if ended.returncode != 0 and began and started(pid) == began:
        raise PermissionError(f"the server (process {pid}) still runs: {ended.stderr.strip()}")


def end(pid: int, seconds: float = 20) -> None:
    """End the server with its children, by force when it has not gone in time."""
    if os.name == WINDOWS:
        end_on_windows(pid)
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


def remove_member(home: Path) -> None:
    """Stop the second node and remove its home, if the run made one there."""
    member = stage_a.member_home(home)
    stop(member)
    if member.exists():
        evidence.guard(member)  # removes only a home the run marked
        shutil.rmtree(member)


def stop(home: Path) -> None:
    """Stop the server this script started here, with its children; no other process."""
    record = pid_file(home)
    if not record.exists():
        return
    pid, began = json.loads(record.read_text(encoding="utf-8"))
    if began and started(pid) == began:
        end(pid)
    record.unlink()


def stop_started(server: subprocess.Popen[bytes], home: Path) -> None:
    """Stop the server this very process started: its handle ends it where Windows refuses its id."""
    try:
        stop(home)
    except PermissionError:
        server.kill()
        server.wait()
        pid_file(home).unlink()


ADMIN_ENTRY = ROOT / "scripts" / "ask_conformance_admin.py"
WRAPPER = "askconf-ragon-admin"


def admin_wrapper(log: Path) -> Path:
    """A `ragon-admin` that needs no environment: this interpreter and tree, written beside the log."""
    path = log.resolve().parent / WRAPPER
    quoted = (shlex.quote(sys.executable), shlex.quote(str(ADMIN_ENTRY)))
    path.write_text(f'#!/bin/sh\nexec {quoted[0]} {quoted[1]} "$@"\n', encoding="utf-8")
    path.chmod(0o700)
    return path


def ensure_sshd(sshd: str) -> None:
    """The second node's sshd: installed, with its privilege-separation directory (root only)."""
    if os.name == WINDOWS or not hasattr(os, "geteuid") or os.geteuid() != 0:
        return
    if not Path(sshd).exists() and shutil.which("apt-get"):
        subprocess.run(["apt-get", "install", "-y", "openssh-server"], check=True)
    Path("/run/sshd").mkdir(mode=0o755, exist_ok=True)


def remote_url(url: str) -> str:
    """The node's own address on a non-loopback interface (its overlay or LAN one), same port."""
    parts = urllib.parse.urlsplit(url)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect(("192.0.2.1", 9))  # no packet is sent: it only picks the outgoing interface
        host = probe.getsockname()[0]
    return urllib.parse.urlunsplit((parts.scheme, f"{host}:{parts.port}", "", "", ""))


def start(home: Path, serve: str, log: Path, admin: Path | None = None) -> subprocess.Popen[bytes]:
    """Start the server apart from this process, writing to the log only."""
    env = dict(os.environ)
    if admin:
        env["RAGON_ADMIN_BIN"] = str(admin)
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


def sign_in(server: subprocess.Popen[bytes], url: str, name: str, password: str) -> str:
    """A session token for a seeded account.

    A loaded host can lose one connection of a server that is up (bug #6541): a login whose
    connection was dropped is asked again, and said so. Any answer, also a refusal, is final.
    """
    body = {"username": name, "password": password}
    for left in reversed(range(SIGN_IN_TRIES)):
        try:
            return ask(url, "/api/auth/login", body=body)["access_token"]
        except OSError as error:
            # urllib wraps what fails while it connects or sends, not what fails on the answer.
            dropped = isinstance(getattr(error, "reason", error), ConnectionError)
            if not dropped or not left:
                raise
            sys.stderr.write(f"the node dropped a login ({error}); asking again\n")
            time.sleep(0.5)
            if server.poll() is not None:
                raise RuntimeError(
                    f"the server exited with {server.returncode}; see the log"
                ) from error
    raise AssertionError("unreachable")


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


def still_primary(home: Path) -> None:
    """Refuse a node that is no longer the authentication primary the seed made it.

    A --serve script that rewrote node-advertise.json without `auth` leaves a lone node whose
    fleet lists no member, so every second-node row would fail on the page, not on the node.
    """
    path = home / ".config" / "dreamference" / "node-advertise.json"
    try:
        settings = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        settings = None
    if not isinstance(settings, dict) or settings.get("auth") != PRIMARY:
        raise RuntimeError(
            "the node is not the authentication primary: node-advertise.json lost the seed's "
            '"auth": "primary" (a --serve script that writes it must keep the seed\'s keys)'
        )


@contextlib.contextmanager
def as_home(home: Path) -> Iterator[None]:
    """Run the node's own code against ``home``: it reads HOME (USERPROFILE) at call time."""
    names = ("HOME", "USERPROFILE") if os.name == WINDOWS else ("HOME",)
    saved = {name: os.environ.get(name) for name in names}
    os.environ.update(dict.fromkeys(names, str(home)))
    try:
        yield
    finally:
        for name, value in saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value


def checked_member_name(name: str) -> str:
    """The second node's name, which like every node of the run must start with the prefix."""
    if not name.startswith(evidence.PREFIX):
        raise ValueError(
            f"not a seeded test node: the second node's name must start {evidence.PREFIX}"
        )
    return name


def member_log(log: Path) -> Path:
    """The second node's sshd log, beside the node's."""
    return log.with_name(f"{log.name}.member")


def free_port() -> int:
    """A free loopback port below the ranges from which systems give a socket one unasked.

    The member sshd binds it only after pairing setup: an ephemeral port could be given to any
    other socket of the machine in between (bug #3832).
    """
    for port in random.sample(range(20000, 30000), 100):
        with socket.socket() as free, contextlib.suppress(OSError):
            free.bind((LOOPBACK, port))
            return port
    raise RuntimeError("no free port between 20000 and 30000")


def sshd_config(member: Path, port: int) -> tuple[Path, str]:
    """The member's own sshd: loopback, this account's key file only; returns it and its host key."""
    folder = member / ".askconf-sshd"
    folder.mkdir(mode=0o700)
    key = folder / "host_ed25519"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)],
        check=True,
        capture_output=True,
    )
    lines = [
        f"Port {port}",
        f"ListenAddress {LOOPBACK}",
        f"HostKey {key}",
        f"PidFile {folder / 'sshd.pid'}",
        f"AuthorizedKeysFile {member / '.ssh' / 'authorized_keys'}",
        f"AllowUsers {getpass.getuser()}",
        # The forced command runs in the member's home, which the key line names.
        "PermitUserEnvironment HOME",
        "StrictModes no",
        "UsePAM no",
        "PasswordAuthentication no",
        "KbdInteractiveAuthentication no",
    ]
    config = folder / "sshd_config"
    config.write_text("\n".join(lines) + "\n", encoding="utf-8")
    public = key.with_name(f"{key.name}.pub").read_text(encoding="utf-8").split()
    return config, " ".join(public[:2])


def authorize(home: Path, member: Path, admin: Path, primary_id: str, member_id: str) -> str:
    """Pair as `ragon-admin node add` does: the member pins the primary and authorises its key.

    Returns the one-time wipe token the member printed, which `node add` keeps in the record:
    without it a confirmed `node.remove` with `wipe` fails on a record that has none.
    """
    with as_home(home):
        public = NodePairing.ensure_key()
        if public is None:
            raise RuntimeError("ssh-keygen could not make the primary's pairing key")
        decorated = NodeAdminRuntime.pairing_key(public, member_id)
    with as_home(member):
        NodeAdminRuntime.choose_primary(primary_id)
        installed = member / ".local" / "bin" / "ragon-admin"
        installed.parent.mkdir(parents=True)
        # Where NodeServe.admin_executable finds a node's install.
        link_or_copy(installed, Path(admin))
        printed = io.StringIO()
        with contextlib.redirect_stdout(printed):
            authorised = NodeServe.authorize(decorated)
        kept: dict[str, Any] = {}
        sys.stderr.write(NodePairing.keep_wipe_token(kept, printed.getvalue()))
        if not authorised:
            raise RuntimeError("the second node did not authorise the primary's key")
        if not (wipe_token := kept.get("wipe_token")):
            raise RuntimeError("the rig pairing did not issue a wipe token")
    # sshd takes HOME from the account, which both nodes share: the key line names the member's.
    keys = member / ".ssh" / "authorized_keys"
    lines = keys.read_text(encoding="utf-8").splitlines()
    keys.write_text("".join(f'environment="HOME={member}",{line}\n' for line in lines))
    return str(wipe_token)


def told_id(stdout: str) -> str | None:
    """The node id in a `serve-job info` answer (one JSON line), or None."""
    with contextlib.suppress(ValueError, IndexError, AttributeError):
        return str(json.loads(stdout.strip().splitlines()[-1]).get("node"))
    return None


def answers(home: Path, record: dict[str, Any], member_id: str, seconds: float) -> None:
    """Until the member tells its id through the new key, as `node add` checks it."""
    end = time.monotonic() + seconds
    while True:
        with as_home(home):
            answer = NodePairing.run(record, INFO_OPERATION)
        if answer.returncode == 0 and told_id(answer.stdout) == member_id:
            return
        if time.monotonic() > end:
            raise RuntimeError(f"the second node does not answer: {answer.stderr.strip()[-200:]}")
        time.sleep(0.5)


def second_node(options: argparse.Namespace, values: dict[str, str]) -> dict[str, str]:
    """Make, pair and start the second node; its record waits outside the primary's fleet."""
    home, member = options.home, stage_a.member_home(options.home)
    name = checked_member_name(options.member_name)
    if os.name == WINDOWS:
        raise RuntimeError("the second node needs a POSIX sshd; leave out --member-admin here")
    if UNQUOTABLE & set(str(member)):
        raise ValueError("the second node's home cannot be named in an authorized_keys line")
    evidence.guard(member)
    member_id = str(uuid.uuid4())
    config = member / ".config" / "dreamference"
    config.mkdir(parents=True)
    (config / "node-id").write_text(f"{member_id}\n", encoding="utf-8")
    (config / "node-advertise.json").write_text(json.dumps({"name": name}), encoding="utf-8")
    primary_id = (home / ".config" / "dreamference" / "node-id").read_text(encoding="utf-8").strip()
    # The pairing's own steps print what they do; this script's output is the values only.
    with contextlib.redirect_stdout(sys.stderr):
        wipe_token = authorize(home, member, options.member_admin.resolve(), primary_id, member_id)
    port = free_port()
    sshd, host_key = sshd_config(member, port)
    with as_home(home):
        known = NodePairing.known_hosts()
        alias = NodePairing.host_alias(member_id)
    known.parent.mkdir(parents=True, exist_ok=True)
    with known.open("a", encoding="utf-8") as out:
        out.write(f"{alias} {host_key}\n")
    record = {
        "node": member_id,
        "name": name,
        "user": getpass.getuser(),
        "address": LOOPBACK,
        "address_fixed": True,
        "ssh_port": port,
        "wipe_token": wipe_token,
    }
    write_member_record(stage_a.member_record(home), record)
    # Its own log: sshd's lines (this account's name, key fingerprints) stay out of the node's.
    start(member, f"{options.sshd} -D -e -f {shlex.quote(str(sshd))}", member_log(options.log))
    answers(home, record, member_id, options.wait)
    return values | {"$node_member": member_id, "$name_member": name}


def rebuild(options: argparse.Namespace) -> dict[str, str]:
    """A fresh node, and the values its rows are filled with."""
    home = options.home
    evidence.guard(home)  # refuses the account's own home before anything is removed
    stop(home)
    shutil.rmtree(home)
    home.mkdir()
    remove_member(home)
    values = seeding.seed(seeding.use_home(home))
    admin = None
    if options.member_admin == Path(AUTO):
        admin = options.member_admin = admin_wrapper(options.log)
        ensure_sshd(options.sshd)
    if options.member_admin:
        # Before the server: the member pins the signing key the primary makes here, which the
        # server then signs with (two makers racing would leave the member a key no one uses).
        try:
            values = second_node(options, values)
        except BaseException:
            stop(stage_a.member_home(home))
            raise
    server = start(home, options.serve, options.log, admin)
    try:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            values["browser_server"] = f"{server.pid}:{start_tick(Path('/proc') / str(server.pid))}"
        wait_until_up(server, options.url, options.wait)
        password, admin = values["$step_up_password"], values["$admin_user"]
        token = sign_in(server, options.url, f"{evidence.PREFIX}{READER}", password)
        page_token = sign_in(server, options.url, admin, password)
        values |= {"token": token, "page_token": page_token}
        node = primary(options.url, token)
        still_primary(home)
    except BaseException:
        stop_started(server, home)
        stop(stage_a.member_home(home))
        raise
    values |= {"$node_primary": node["id"], "$name_primary": node["name"]}
    if options.remote_reach:
        values["$remote_url"] = remote_url(options.url)
    return values


def main(argv: list[str] | None = None) -> int:
    """Rebuild the node and print its values, or stop it."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--home", type=Path, required=True)
    parser.add_argument("--stop", action="store_true")
    parser.add_argument("--url")
    parser.add_argument("--log", type=Path)
    parser.add_argument("--serve")
    parser.add_argument("--wait", type=float, default=120)
    parser.add_argument(
        "--member-admin",
        type=Path,
        help=f"the second node's ragon-admin, or {AUTO} for the rig's own",
    )
    parser.add_argument(
        "--teardown", action="store_true", help="with --stop: also remove the second node's home"
    )
    parser.add_argument("--remote-reach", action="store_true", help="also print $remote_url")
    parser.add_argument("--member-name", default=MEMBER_NAME)
    parser.add_argument("--sshd", default=SSHD)
    options = parser.parse_args(argv)
    options.home = options.home.resolve()
    if options.stop:
        stop(options.home)
        if options.teardown:
            # The run's end: the second node is a throwaway, so its home goes (a marked one only).
            remove_member(options.home)
        return 0
    if not (options.url and options.log and options.serve):
        parser.error("--url, --log and --serve are needed to rebuild")
    if options.log.resolve().is_relative_to(options.home):
        parser.error("--log must be outside --home, which is removed")
    sys.stdout.write(json.dumps(rebuild(options)) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
