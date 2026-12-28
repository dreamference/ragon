#!/usr/bin/env python3
"""T15 on two machines with real binaries (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, RS3).

`tests/test_remote_control_t15.py` proves the gate's side on loopback with a scripted host. This
script is the box proof: a primary machine and a host machine, both named only on the command line.

    remote_control_box_proof.py run --primary SSH_NAME --host SSH_NAME [--ragon-bin PATH] [--dry-run]

- On the primary, a stand of the branch's real gate (`ModelGateService` over TLS, a certificate
  for the primary's name) in front of the real accounts service, with four accounts made for this
  run (an admin, two owners, one other). Nothing of the machine's own node is touched: own ports,
  own state, all under one work folder that is removed at the end.
- On the host, leg `codex`: an unmodified Codex runs `codex remote-control` with
  `chatgpt_base_url = "http://127.0.0.1:<port>/backend-api/"`, and `ragon relay-forward --to
  https://<primary>:<port>` carries it to the primary under the pinned CA. Leg `ragon`: Ragon's
  own build runs `ragon remote-control` and reaches the primary directly (patch 0007).
- For each leg a controller on the primary checks protocol facts, not model output (no turn is
  run): the host is listed as connected; its owner attaches and starts a thread; the network goes
  away under the controller (no close frame) and a fresh attach resumes that thread; another
  account is refused a watch (403); an admin watches (101) with `session.watch.start` in the audit
  file, is refused a write (-32600), and leaves `session.watch.end` behind.

Output: one line per check, `T15B <leg> <check> pass|fail|dry <detail>`; exit 0 when no check
failed, 1 otherwise, 2 on usage. `--dry-run` prints every step and runs nothing (no ssh, no copy).
Processes started on a machine are stopped by their pid; the whole run is bounded (`--deadline`).
The subcommands `stand` and `control` are what the run starts on the primary.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import json
import os
import re
import shlex
import signal
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CLIENT_ID = "app_EMoamEEZ73f0CkXaXp7hrann"
PRIMARY_ID = "t15-box-primary"
SOCKETS = "/tmp/codex-rc-*"
LOG_LINES = 8
ACCOUNTS = ("admin", "owner-a", "owner-b", "other")
LEGS = {"codex": "owner-a", "ragon": "owner-b"}
CHECKS = (
    "listed",
    "attach",
    "drive",
    "reconnect",
    "watch-refused",
    "watch",
    "audit-start",
    "read-only",
    "audit-end",
)
NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,252}$")
# The work folder is removed with `rm -rf` on both machines and sits unquoted in their shell lines:
# a plain absolute path below a temp folder or a home folder, never a folder like / or /tmp itself.
PARENT = ".."
WORK = re.compile(
    r"^/(?:tmp|var/tmp|home/[A-Za-z0-9._-]+|Users/[A-Za-z0-9._-]+)/[A-Za-z0-9._-]+"
    r"(?:/[A-Za-z0-9._-]+)*$"
)
SSH = os.environ.get("SSH", "ssh")
RSYNC = os.environ.get("RSYNC", "rsync")
HTTP_OK = 200
NOT_FOUND = 404
STUB_MODEL = "t15-stub"
STUB = "stub"
MODELS_PATH = "/v1/models"
RESPONSES_PATH = "/v1/responses"
SWITCHING = 101
FORBIDDEN = 403
INVALID_REQUEST = -32600
PASS, FAIL, DRY = "pass", "fail", "dry"
WATCH_START, WATCH_END = "session.watch.start", "session.watch.end"
TURN_DONE, COMPLETED = "turn/completed", "completed"
HELLO = {"clientInfo": {"name": "codex_cli_rs", "version": "0"}}


def say(text: str) -> None:
    """One line on stdout, flushed (the run reads the controller's lines as they come)."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


def line(leg: str, check: str, verdict: str, detail: str = "") -> str:
    """Prints a check's line and returns its verdict."""
    say(f"T15B {leg} {check} {verdict} {detail}".rstrip())
    return verdict


# -- the stand on the primary -----------------------------------------------------------------------


def codex_entry(tokens: dict, account_id: str) -> dict:
    """Codex's own auth.json entry, as a sign-in writes it."""
    return {
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": None,
        "tokens": {
            "id_token": tokens["id_token"],
            "access_token": tokens["access_token"],
            "refresh_token": tokens["refresh_token"],
            "account_id": account_id,
        },
        "last_refresh": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }


def primary_record(ca: str) -> dict:
    """The record beside auth.json: which primary the account is of, by the authority it proves.

    A dry run has no `ca`.
    """
    authority = ssl.PEM_cert_to_DER_cert(ca) if ca else b""
    return {
        "primary_id": PRIMARY_ID,
        "primary_name": PRIMARY_ID,
        "kind": "account",
        "authority_sha256": hashlib.sha256(authority).hexdigest(),
    }


def signed_in_home(home: Path, entry: dict, ca: str) -> None:
    """What a sign-in leaves in a Ragon home: the account, its record and the authority of both."""
    record = primary_record(ca)
    for file in (
        home / "nodes" / PRIMARY_ID / "ca.pem",
        home / "authorities" / f"{record['authority_sha256']}.pem",
    ):
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(ca, encoding="utf-8")
    (home / "auth.json").write_text(json.dumps(entry), encoding="utf-8")
    (home / "primary.json").write_text(json.dumps(record), encoding="utf-8")


def stand(args: argparse.Namespace) -> int:
    """The real accounts service and the real gate over TLS; writes `stand.json`, runs until TERM."""
    sys.path.insert(0, str(REPO))
    from dreamference.accounts import AccountsService, AccountsStore
    from dreamference.accounts.accounts_control_watch import AccountsControlWatch
    from dreamference.audit.admin_audit import AdminAudit

    work = Path(args.work)
    store = AccountsStore(work / "accounts.db", primary_name=args.name, audit_sink=lambda _l: None)
    passwords = {who: base64.urlsafe_b64encode(os.urandom(18)).decode() for who in ACCOUNTS}
    ids = {who: store.create_user(f"t15-{who}", passwords[who])["user_id"] for who in ACCOUNTS}
    oauth = AccountsService.build(store, work / "key.pem")
    oauth.signer.node_id = PRIMARY_ID  # a real primary names its own node in what it signs
    audit_file = work / "audit.jsonl"
    oauth.control_watch = AccountsControlWatch(
        oauth, audit=AdminAudit(path=audit_file, journal=lambda _l: None)
    )
    oauth.routes.update(oauth.control_watch.routes())
    entries = {}
    for who in ACCOUNTS:
        form = (
            f"grant_type=password&username=t15-{who}&password={passwords[who]}"
            f"&client_id={CLIENT_ID}"
        )
        status, _, tokens = oauth.handle(
            "POST",
            "/oauth/token",
            {"content-type": "application/x-www-form-urlencoded"},
            form.encode(),
        )
        if status != HTTP_OK:
            raise SystemExit(f"no token for {who}: {status}")
        entries[who] = codex_entry(tokens, ids[who])
    httpd = AccountsService.server(oauth, port=0)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    if args.model_upstream == STUB:
        stub = stub_model_server()
        args.model_upstream = f"127.0.0.1:{stub.server_address[1]}"
    ready = {"ids": ids, "entries": entries, "audit": str(audit_file)}
    asyncio.run(serve_gate(args, work, httpd.server_address[1], ready))
    httpd.shutdown()
    return 0


class StubModel(BaseHTTPRequestHandler):
    """A model server that lists one model and answers every turn with one short message.

    The launcher waits for a listing before it starts. The proof runs one turn so that the thread
    has a rollout: Codex unloads a thread nobody is attached to, and resumes it from its rollout.
    """

    def do_GET(self) -> None:
        """`/v1/models` lists `t15-stub`; anything else is 404."""
        found = self.path.split("?")[0].rstrip("/") == MODELS_PATH
        body = json.dumps(
            {
                "object": "list",
                "data": [
                    {"id": STUB_MODEL, "object": "model", "owned_by": "t15", "max_model_len": 32768}
                ],
            }
            if found
            else {"error": {"message": "not served by the stand"}}
        ).encode()
        self.send_response(HTTP_OK if found else NOT_FOUND)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        """`/v1/responses` streams a created event, one assistant message and the completion."""
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        if self.path.split("?")[0].rstrip("/") != RESPONSES_PATH:
            self.send_response(NOT_FOUND)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        message = {
            "type": "message",
            "role": "assistant",
            "id": "msg-t15",
            "content": [{"type": "output_text", "text": "t15"}],
        }
        usage = {
            "input_tokens": 1,
            "input_tokens_details": None,
            "output_tokens": 1,
            "output_tokens_details": None,
            "total_tokens": 2,
        }
        events = [
            {"type": "response.created", "response": {"id": "resp-t15"}},
            {"type": "response.output_item.done", "output_index": 0, "item": message},
            {"type": "response.completed", "response": {"id": "resp-t15", "usage": usage}},
        ]
        body = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events).encode()
        self.send_response(HTTP_OK)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args) -> None:
        """Quiet."""


def stub_model_server() -> ThreadingHTTPServer:
    """The stub model server on a free loopback port, serving on a thread."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), StubModel)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


async def serve_gate(args: argparse.Namespace, work: Path, accounts_port: int, ready: dict) -> None:
    """The gate over TLS with a certificate for the primary's name, until TERM."""
    from dreamference.vllm_server.model_gate_service import ModelGateService
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    folder = ModelGateTls.ensure(work / "tls", [args.name])
    gate_dir = work / "gate"
    gate_dir.mkdir(exist_ok=True)
    if not ModelGateTls.stage(folder, gate_dir):
        raise SystemExit("the gate's certificate was not staged")
    state = work / "state"
    state.mkdir(exist_ok=True)
    # A primary's node file, as setup writes it: `/ragon/v1/info` names the node and its accounts.
    # The launcher pins the CA under that id and names this host to Codex as the pinned primary;
    # without it, Codex accepts a remote-control URL only on loopback.
    node = {
        "node_id": PRIMARY_ID,
        "name": args.name,
        "primary_id": PRIMARY_ID,
        "primary_name": args.name,
        "accounts": True,
    }
    (state / "node.json").write_text(json.dumps(node))
    upstream_host, _, upstream_port = args.model_upstream.rpartition(":")
    gate = ModelGateService(
        (args.bind, args.port),
        (upstream_host, int(upstream_port)),
        str(state),
        accounts=("127.0.0.1", accounts_port),
        tls_dir=str(gate_dir / "tls"),
        app_server_socket=str(work / "app.sock"),
    )
    ready = {**ready, "port": await gate.start(), "ca": (folder / "ca.pem").read_text()}
    out = work / "stand.json"
    out.touch(mode=0o600)
    out.write_text(json.dumps(ready))
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    try:
        loop.add_signal_handler(signal.SIGTERM, stop.set)
    except NotImplementedError:  # Windows loops have no signal handlers: use the plain handler
        signal.signal(signal.SIGTERM, lambda *_: loop.call_soon_threadsafe(stop.set))
    await stop.wait()
    gate.server.close()


# -- the controller on the primary ------------------------------------------------------------------


class Controller:
    """A front-door client: requests by id, everything else kept in arrival order."""

    def __init__(self, link, writer):
        """Wraps an upgraded link and its writer."""
        self.link = link
        self.writer = writer
        self.inbox: list[dict] = []
        self.next_id = 0

    async def until(self, wanted, wait=20):
        """The first message, kept or new, that `wanted` takes."""
        for index, message in enumerate(self.inbox):
            if wanted(message):
                return self.inbox.pop(index)
        while True:
            message = await asyncio.wait_for(self.link.recv(), wait)
            if message is None:
                raise ConnectionError("the gate closed the controller's socket")
            if wanted(message):
                return message
            self.inbox.append(message)

    async def call(self, method, params=None):
        """A request and its answer."""
        self.next_id += 1
        ident = self.next_id
        await self.link.send({"id": ident, "method": method, "params": params or {}})
        return await self.until(lambda m: m.get("id") == ident and m.get("method") is None)


class Front:
    """The primary's gate as a controller reaches it, under the run's CA."""

    def __init__(self, name: str, port: int, ca_file: str, entries: dict):
        """The gate at `name`:`port` (dialled on loopback), with each account's bearer."""
        self.name, self.port, self.ca_file = name, port, ca_file
        self.bearer = {who: entry["tokens"]["access_token"] for who, entry in entries.items()}

    async def tls(self):
        """A TLS connection that checks the gate's certificate for the primary's name."""
        context = ssl.create_default_context(cafile=self.ca_file)
        return await asyncio.open_connection(
            "127.0.0.1", self.port, ssl=context, server_hostname=self.name
        )

    async def get(self, path: str, who: str):
        """The status and JSON body of a GET as `who`."""
        reader, writer = await self.tls()
        writer.write(
            (
                f"GET {path} HTTP/1.1\r\nHost: {self.name}:{self.port}\r\n"
                f"Authorization: Bearer {self.bearer[who]}\r\nConnection: close\r\n\r\n"
            ).encode()
        )
        raw = await asyncio.wait_for(reader.read(), 10)
        writer.close()
        return int(raw.split(b" ")[1]), json.loads(raw.partition(b"\r\n\r\n")[2] or b"null")

    async def attach(self, who: str, watch: str | None = None):
        """The upgrade's status, and a controller when it was 101."""
        from dreamference.vllm_server import model_gate_router as router

        reader, writer = await self.tls()
        extra = f"Ragon-Watch: {watch}\r\n" if watch else ""
        writer.write(
            (
                f"GET / HTTP/1.1\r\nHost: {self.name}:{self.port}\r\nUpgrade: websocket\r\n"
                "Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
                f"Authorization: Bearer {self.bearer[who]}\r\n{extra}\r\n"
            ).encode()
        )
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 10)
        status = int(head.split(b" ")[1])
        if status != SWITCHING:
            writer.close()
            return status, None
        return status, Controller(router.WsLink(reader, writer, server_side=False), writer)


def audit_actions(path: str) -> list[dict]:
    """The audit file's lines."""
    file = Path(path)
    if not file.exists():
        return []
    return [json.loads(text) for text in file.read_text().splitlines() if text.strip()]


def thread_id_of(answer: dict) -> str | None:
    """The thread id of a `thread/start` or `thread/resume` answer."""
    return ((answer.get("result") or {}).get("thread") or {}).get("id")


async def connected_host(front: Front, owner: str, wait: float) -> str | None:
    """The server id of a connected host of `owner`, waiting up to `wait` seconds for one."""
    deadline = time.monotonic() + wait
    while time.monotonic() < deadline:
        status, listing = await front.get("/ragon/v1/control/hosts", owner)
        hosts = [h for h in (listing or {}).get("hosts", []) if h.get("connected")]
        if status == HTTP_OK and hosts:
            return hosts[0]["server_id"]
        await asyncio.sleep(2)
    return None


def is_server_request(message: dict) -> bool:
    """A request from the host to its controller (it has both an id and a method)."""
    return message.get("id") is not None and message.get("method") is not None


async def one_turn(controller: Controller, thread_id: str) -> str:
    """turn/start with one line of text; the turn's final status (a server request is declined)."""
    accepted = await controller.call(
        "turn/start", {"threadId": thread_id, "input": [{"type": "text", "text": "t15"}]}
    )
    if accepted.get("result") is None:
        return json.dumps(accepted.get("error"))[:120]
    while True:
        message = await controller.until(
            lambda m: m.get("method") == TURN_DONE or is_server_request(m), 60
        )
        if message.get("method") == TURN_DONE:
            return ((message.get("params") or {}).get("turn") or {}).get("status") or "?"
        await controller.link.send({"id": message["id"], "result": {"decision": "decline"}})


async def drive_and_reconnect(front: Front, leg: str, owner: str, verdicts: list) -> str | None:
    """attach, initialize, thread/start, one turn; the network goes away; a fresh attach resumes."""
    status, first = await front.attach(owner)
    verdicts.append(line(leg, "attach", PASS if status == SWITCHING else FAIL, f"status {status}"))
    if first is None:
        return None
    started = await first.call("initialize", HELLO)
    thread_id = thread_id_of(await first.call("thread/start"))
    turn = await one_turn(first, thread_id) if thread_id else "no thread"
    ok = started.get("result") is not None and bool(thread_id) and turn == COMPLETED
    detail = f"initialize, thread/start, turn/start: {turn}"
    verdicts.append(line(leg, "drive", PASS if ok else FAIL, detail))
    if not ok:
        return None
    first.writer.transport.abort()  # no close frame
    await asyncio.sleep(1)
    status, second = await front.attach(owner)
    resumed: dict = {}
    if second is not None:
        await second.call("initialize", HELLO)
        resumed = await second.call("thread/resume", {"threadId": thread_id})
        await second.link.close()
    ok = thread_id_of(resumed) == thread_id
    why = "thread/resume, same thread" if ok else json.dumps(resumed.get("error"))[:200]
    verdicts.append(line(leg, "reconnect", PASS if ok else FAIL, why))
    return thread_id


async def watch_end_to_end(front: Front, leg: str, ids: tuple, audit: str, verdicts: list) -> None:
    """403 for another account; an admin's read-only watch with both audit lines."""
    server_id, owner_id, thread_id = ids
    status, _ = await front.attach("other", watch=server_id)
    verdicts.append(line(leg, "watch-refused", PASS if status == FORBIDDEN else FAIL, str(status)))
    before = len(audit_actions(audit))
    status, watcher = await front.attach("admin", watch=server_id)
    verdicts.append(line(leg, "watch", PASS if watcher else FAIL, f"admin: {status}"))
    if watcher is None:
        return
    started = [a for a in audit_actions(audit)[before:] if a.get("action") == WATCH_START]
    named = any((a.get("inputs") or {}).get("owner") == owner_id for a in started)
    verdicts.append(line(leg, "audit-start", PASS if named else FAIL, WATCH_START))
    await watcher.call("initialize", {"clientInfo": {"name": "ragon", "version": "0"}})
    refused = await watcher.call("turn/start", {"threadId": thread_id, "input": []})
    code = (refused.get("error") or {}).get("code")
    verdicts.append(line(leg, "read-only", PASS if code == INVALID_REQUEST else FAIL, str(code)))
    await watcher.link.close()
    ended = False
    for _ in range(50):
        ended = any(a.get("action") == WATCH_END for a in audit_actions(audit)[before:])
        if ended:
            break
        await asyncio.sleep(0.2)
    verdicts.append(line(leg, "audit-end", PASS if ended else FAIL, WATCH_END))


async def control_leg(front: Front, leg: str, owner: str, owner_id: str, audit: str, wait: float):
    """The leg's checks in order; a check that the next ones need ends the leg when it fails."""
    verdicts: list[str] = []
    server_id = await connected_host(front, owner, wait)
    verdicts.append(line(leg, "listed", PASS if server_id else FAIL, "a connected host"))
    if server_id is None:
        return verdicts
    thread_id = await drive_and_reconnect(front, leg, owner, verdicts)
    if thread_id is None:
        return verdicts
    await watch_end_to_end(front, leg, (server_id, owner_id, thread_id), audit, verdicts)
    return verdicts


def control(args: argparse.Namespace) -> int:
    """Runs one leg's checks against the stand on this machine."""
    sys.path.insert(0, str(REPO))
    ready = json.loads(Path(args.stand).read_text())
    ca_file = Path(args.stand).with_name("ca.pem")
    ca_file.write_text(ready["ca"])
    front = Front(args.name, ready["port"], str(ca_file), ready["entries"])
    owner = LEGS[args.leg]
    leg = control_leg(front, args.leg, owner, ready["ids"][owner], ready["audit"], args.wait)
    try:
        verdicts = asyncio.run(asyncio.wait_for(leg, args.wait + 120))
    except (TimeoutError, OSError, ConnectionError, ValueError) as error:
        line(args.leg, "control", FAIL, type(error).__name__)
        return 1
    return 0 if verdicts and FAIL not in verdicts else 1


# -- the run --------------------------------------------------------------------------------------


class Box:
    """Steps on the two machines; with `dry`, each step is printed and nothing runs."""

    def __init__(self, dry: bool, deadline: float):
        """`deadline` seconds for the whole run."""
        self.dry = dry
        self.end = time.monotonic() + deadline

    def left(self) -> float:
        """Seconds left for the next step."""
        return max(5.0, self.end - time.monotonic())

    def ssh(self, machine: str, command: str, check: bool = True) -> str:
        """`command` on `machine`; its stdout."""
        if self.dry:
            say(f"DRY {machine}: {command}")
            return ""
        try:
            done = subprocess.run(
                [SSH, "-o", "BatchMode=yes", machine, command],
                capture_output=True,
                text=True,
                timeout=self.left(),
                check=False,
            )
        except subprocess.TimeoutExpired:
            if check:
                raise
            # A best-effort step (the cleanup's) that times out must not stop the steps after it.
            return ""
        if check and done.returncode != 0:
            raise RuntimeError(f"{machine}: exit {done.returncode}: {done.stderr.strip()[-300:]}")
        return done.stdout

    def copy(self, source: str, machine: str, target: str) -> None:
        """`source` to `machine`:`target` (no .git, no build output)."""
        if self.dry:
            say(f"DRY copy {source} -> {machine}:{target}")
            return
        excluded = ["--exclude", ".git", "--exclude", "target", "--exclude", "node_modules"]
        subprocess.run(
            [RSYNC, "-a", "--delete", *excluded, source, f"{machine}:{target}"],
            check=True,
            timeout=self.left(),
            capture_output=True,
        )

    def start(self, machine: str, command: str, log: str) -> str:
        """Starts `command` detached on `machine`; its pid."""
        wrapped = f"setsid nohup sh -c {shlex.quote(command)} > {log} 2>&1 < /dev/null & echo $!"
        return self.ssh(machine, wrapped).strip() or "PID"

    def stop(self, machine: str, pid: str) -> None:
        """Stops a process this run started: its process group, which `setsid` made `pid`."""
        if pid.isdigit() or self.dry:
            self.ssh(machine, f"kill -- -{pid} 2>/dev/null; true", check=False)


class Run:
    """One box proof: the stand on the primary, two legs on the host, everything removed after."""

    def __init__(self, args: argparse.Namespace, box: Box, local: Path):
        """The run's arguments, its machines and a private local folder for the homes."""
        self.args, self.box, self.local = args, box, local
        self.work = args.work
        self.pids: list[tuple[str, str]] = []
        self.name = args.primary_name or (
            "<primary>.local" if box.dry else box.ssh(args.primary, "hostname").strip() + ".local"
        )
        self.gate = f"https://{self.name}:{args.port}"
        self.ragon = f"{self.work}/ragon" if args.ragon_bin else "ragon"

    def start(self, machine: str, command: str, log: str) -> None:
        """Starts a process and keeps its pid for the end."""
        self.pids.append((machine, self.box.start(machine, command, f"{self.work}/{log}")))

    def stop_last(self, count: int) -> None:
        """Stops the last `count` processes started."""
        for _ in range(count):
            self.box.stop(*self.pids.pop())

    def primary(self) -> dict:
        """The branch's code and the stand on the primary; the stand's answer."""
        args, box, work = self.args, self.box, self.work
        box.ssh(args.primary, f"mkdir -p {work} && chmod 700 {work}")
        box.copy(f"{REPO}/", args.primary, f"{work}/repo/")
        self.start(
            args.primary,
            f"cd {work}/repo && PYTHONPATH={work}/repo {args.python} "
            f"scripts/remote_control_box_proof.py stand --name {self.name} --port {args.port} "
            f"--work {work} --model-upstream {args.model_upstream}",
            "stand.log",
        )
        box.ssh(
            args.primary,
            f"for i in $(seq 1 60); do test -s {work}/stand.json && exit 0; sleep 1; done; exit 1",
        )
        if box.dry:
            return {"ca": "", "entries": {who: {"tokens": {}} for who in ACCOUNTS}}
        return json.loads(box.ssh(args.primary, f"cat {work}/stand.json"))

    def host(self, ready: dict) -> None:
        """The pinned CA, a Ragon home per leg, a Codex home, the binaries."""
        args, box, work, local = self.args, self.box, self.work, self.local
        # Codex's foreground remote-control makes /tmp/codex-rc-* and leaves it when it is
        # stopped by a signal; the folders already there are noted so the end removes only new ones.
        box.ssh(
            args.host,
            f"mkdir -p {work} && chmod 700 {work} && "
            f"(ls -d {SOCKETS} 2>/dev/null; true) > {work}/sockets-before",
        )
        if args.ragon_bin:
            box.copy(args.ragon_bin, args.host, f"{work}/ragon")
        box.ssh(args.host, f"{args.codex_bin} --version && {self.ragon} relay-forward --help")
        for leg, owner in LEGS.items():
            signed_in_home(local / f"ragon-home-{leg}", ready["entries"][owner], ready["ca"])
        codex_home = local / "codex-home"
        codex_home.mkdir(exist_ok=True)
        (codex_home / "auth.json").write_text(json.dumps(ready["entries"][LEGS["codex"]]))
        # The model provider is the primary too, through the same forwarder: the unmodified Codex
        # is given nothing that names the vendor's hosts.
        forward = f"http://127.0.0.1:{args.forward_port}"
        (codex_home / "config.toml").write_text(
            f'chatgpt_base_url = "{forward}/backend-api/"\n'
            f'model = "{STUB_MODEL}"\nmodel_provider = "primary"\n'
            "check_for_update_on_startup = false\n\n[model_providers.primary]\n"
            f'name = "primary"\nbase_url = "{forward}/v1"\nwire_api = "responses"\n'
            "requires_openai_auth = true\n"
        )
        for path in local.rglob("*"):
            path.chmod(0o700 if path.is_dir() else 0o600)
        box.copy(f"{local}/", args.host, f"{work}/homes/")
        # The installer puts the primary's CA in the system store (A11); the proof does not touch
        # the system store and gives Ragon's leg the system roots plus the CA instead.
        box.ssh(
            args.host,
            f"cat /etc/ssl/certs/ca-certificates.crt {work}/homes/ragon-home-ragon/nodes/"
            f"{PRIMARY_ID}/ca.pem > {work}/homes/trust.pem && chmod 600 {work}/homes/trust.pem",
        )

    def legs(self) -> bool:
        """Leg `codex` (an unmodified Codex through relay-forward), then leg `ragon` (direct)."""
        args, work = self.args, self.work
        port = args.forward_port
        self.start(
            args.host,
            f"cd {work} && CODEX_HOME={work}/homes/ragon-home-codex {self.ragon} relay-forward "
            f"--port {port} --to {self.gate}",
            "relay-forward.log",
        )
        self.start(
            args.host,
            f"cd {work} && CODEX_HOME={work}/homes/codex-home "
            f"CODEX_REFRESH_TOKEN_URL_OVERRIDE=http://127.0.0.1:{port}/oauth/token "
            f"{args.codex_bin} remote-control",
            "codex-host.log",
        )
        passed = self.controller("codex") or self.tail("codex-host.log", "relay-forward.log")
        self.stop_last(2)
        self.start(
            args.host,
            f"cd {work} && CODEX_HOME={work}/homes/ragon-home-ragon "
            f"DREAMFERENCE_VLLM_HOST={self.gate} "
            f"SSL_CERT_FILE={work}/homes/trust.pem {self.ragon} remote-control",
            "ragon-host.log",
        )
        passed &= self.controller("ragon") or self.tail("ragon-host.log")
        self.stop_last(1)
        return passed

    def tail(self, *logs: str) -> bool:
        """The last lines of a failed leg's host logs, so a run without --keep still says why."""
        for log in logs:
            text = self.box.ssh(self.args.host, f"tail -n {LOG_LINES} {self.work}/{log}", False)
            for row in text.splitlines():
                say(f"T15B-LOG {log}: {row[:200]}")
        return False

    def controller(self, leg: str) -> bool:
        """One leg's checks, run on the primary; their lines are passed on."""
        args = self.args
        command = (
            f"cd {self.work}/repo && PYTHONPATH={self.work}/repo {args.python} "
            f"scripts/remote_control_box_proof.py control --name {self.name} --leg {leg} "
            f"--stand {self.work}/stand.json --wait {args.wait}"
        )
        if self.box.dry:
            self.box.ssh(args.primary, command)
            return True
        done = subprocess.run(
            [SSH, "-o", "BatchMode=yes", args.primary, command],
            capture_output=True,
            text=True,
            timeout=self.box.left(),
            check=False,
        )
        for text in done.stdout.splitlines():
            if text.startswith("T15B "):
                say(text)
        return done.returncode == 0

    def clean(self) -> None:
        """Stops what is left by pid and removes the work folders (unless --keep)."""
        self.stop_last(len(self.pids))
        # A folder that is new since the run began and that nothing listens in is this run's.
        self.box.ssh(
            self.args.host,
            f'test -f {self.work}/sockets-before && for d in {SOCKETS}; do test -d "$d" '
            f'&& ! grep -qxF "$d" {self.work}/sockets-before '
            f'&& ! ss -xl | grep -qF "$d/" && rm -rf "$d"; done; true',
            check=False,
        )
        if not self.args.keep:
            for machine in (self.args.host, self.args.primary):
                self.box.ssh(machine, f"rm -rf {self.work}", check=False)


def run(args: argparse.Namespace) -> int:
    """The box proof; see the module's text."""
    for value in (args.primary, args.host, args.primary_name or "x"):
        if not NAME.match(value):
            sys.stderr.write(f"not a machine name: {value!r}\n")
            return 2
    if not WORK.match(args.work) or PARENT in args.work.split("/"):
        sys.stderr.write(f"not a safe work folder: {args.work!r}\n")
        return 2
    box = Box(args.dry_run, args.deadline)
    with tempfile.TemporaryDirectory(prefix="t15b-") as folder:
        local = Path(folder)
        local.chmod(0o700)
        proof = Run(args, box, local)
        try:
            proof.host(proof.primary())
            passed = proof.legs()
        except (RuntimeError, subprocess.SubprocessError, OSError, ValueError, KeyError) as error:
            line("run", "steps", FAIL, str(error)[:300])
            passed = False
        finally:
            proof.clean()
    if args.dry_run:
        for leg in LEGS:
            for check in CHECKS:
                line(leg, check, DRY)
        return 0
    line("run", "result", PASS if passed else FAIL)
    return 0 if passed else 1


def parser() -> argparse.ArgumentParser:
    """The command line."""
    top = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    sub = top.add_subparsers(dest="command", required=True)
    one = sub.add_parser("run", help="the box proof on two machines")
    one.add_argument("--primary", required=True, help="ssh name of the primary machine")
    one.add_argument("--host", required=True, help="ssh name of the host machine")
    one.add_argument(
        "--primary-name",
        help="the name the host reaches the primary by (default: its hostname with .local)",
    )
    one.add_argument("--ragon-bin", help="a local ragon binary of the branch, copied to the host")
    one.add_argument("--codex-bin", default="codex", help="the unmodified codex on the host")
    one.add_argument(
        "--python",
        default="~/.local/share/dreamference/venv/bin/python",
        help="python on the primary (the node's own, only run; the branch comes first on its path)",
    )
    one.add_argument("--port", type=int, default=18443, help="the stand's gate port")
    one.add_argument("--forward-port", type=int, default=18321)
    one.add_argument(
        "--model-upstream",
        default="stub",
        help="the stand's model server, HOST:PORT, or `stub` (lists one model, serves no turn)",
    )
    one.add_argument("--work", default="/tmp/t15-box-proof", help="work folder on both machines")
    one.add_argument("--wait", type=int, default=90, help="seconds for a host to link")
    one.add_argument("--deadline", type=int, default=1800, help="seconds for the whole run")
    one.add_argument("--keep", action="store_true", help="keep the work folders (logs)")
    one.add_argument("--dry-run", action="store_true")
    one.set_defaults(func=run)
    st = sub.add_parser("stand", help="(on the primary) the gate and the accounts service")
    st.add_argument("--name", required=True)
    st.add_argument("--port", type=int, required=True)
    st.add_argument("--work", required=True)
    st.add_argument("--model-upstream", default="stub")
    st.add_argument("--bind", default="0.0.0.0")
    st.set_defaults(func=stand)
    co = sub.add_parser("control", help="(on the primary) one leg's controller checks")
    co.add_argument("--name", required=True)
    co.add_argument("--leg", choices=sorted(LEGS), required=True)
    co.add_argument("--stand", required=True)
    co.add_argument("--wait", type=int, default=90)
    co.set_defaults(func=control)
    return top


def main(argv: list[str] | None = None) -> int:
    """Runs the subcommand."""
    args = parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
