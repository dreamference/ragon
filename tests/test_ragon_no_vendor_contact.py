"""The built `ragon`, traced, contacts no vendor and never opens the vendor's sign-in.

`ragon exec` and the terminal interface run under `strace` against a loopback stand-in model
server, with a fake ChatGPT sign-in planted in `~/.codex`. The trace goes through the same
judgement as `ragon-admin audit egress`: every connection on this machine and on the allowlist,
no DNS query, no git command that reaches a network, and nothing sent to the address the launcher
redirects the upstream backend to. tests/test_ragon_privacy.py checks the patched source; this
checks what the built program does.

The binary is `RAGON_E2E_RAGON`. Without it the tests skip, unless `RAGON_REQUIRE_BUILT=1`, which
the release job sets.
"""

import json
import os
import shutil
import subprocess
import sys
import threading
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference.audit.egress_audit import PASS, TRACED_SYSCALLS, TUI, EgressAudit
from dreamference.audit.strace_parser import StraceParser
from dreamference.audit.tui_session import TuiSession

BINARY = os.environ.get("RAGON_E2E_RAGON", "")
REQUIRED = os.environ.get("RAGON_REQUIRE_BUILT") == "1"
MODEL = "stand-in/privacy-model"
MARKER = "FAKE-UPSTREAM-CODEX-SIGNIN-7730"

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(not BINARY and not REQUIRED, reason="set RAGON_E2E_RAGON to a built ragon"),
]


class StandIn(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = json.dumps(
            {
                "object": "list",
                "data": [
                    {"id": MODEL, "object": "model", "owned_by": "ragon", "max_model_len": 65536}
                ],
            }
        ).encode()
        self.send_response(200 if self.path.startswith("/v1/models") else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        item = {
            "type": "message",
            "role": "assistant",
            "id": "msg_1",
            "content": [{"type": "output_text", "text": "hi"}],
        }
        for kind, fields in (
            ("response.created", {"response": {"id": "resp_1"}}),
            ("response.output_item.done", {"item": item}),
            ("response.completed", {"response": {"id": "resp_1", "output": []}}),
        ):
            self.wfile.write(f"data: {json.dumps({'type': kind, **fields})}\n\n".encode())


@pytest.fixture
def node():
    server = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


# macOS has no strace. There the program runs inside the system sandbox: a connection to anything but
# the listed loopback ports, or a read of anything in the planted vendor folder, is refused and ends the
# program at once (#2506, #2747). Port 9, where the launcher sends the upstream backend's URL, is never
# listed. The folder itself may be looked at: the built client does, and opens nothing in it. The
# sandbox compares real paths, and macOS's temporary folder is behind a link.
def sandboxed(command: list[str], ports, codex_home: Path) -> list[str]:
    """`command` under the macOS sandbox that opens `ports` on loopback and shuts what is in `codex_home`."""
    opened = "".join(
        f'(allow network-outbound (remote ip "localhost:{port}"))' for port in sorted(ports)
    )
    vendor = os.path.realpath(codex_home)
    profile = (
        "(version 1)(allow default)"
        "(deny network-outbound (with send-signal SIGKILL))"
        f"{opened}"
        f'(deny file-read* (require-all (subpath "{vendor}") (require-not (literal "{vendor}"))) '
        "(with send-signal SIGKILL))"
    )
    return ["sandbox-exec", "-p", profile, *command]


# The refusal ends only the process that tried, so a child of ragon killed for reaching a vendor leaves
# ragon's own exit and reply as they were, and macOS logs nothing about it (#2751). Every HTTP client
# in the run is therefore told to use a proxy on loopback, which the sandbox lets it reach, which sends
# nothing on, and which remembers what it was asked for. A child that opens a socket of its own instead
# of asking a proxy is still only killed.
@contextmanager
def catching_proxy(env: dict[str, str]):
    """Point `env` at a proxy that refuses all; yield its port and the request lines it was sent."""
    asked: list[str] = []

    class Catcher(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def refuse(self):
            asked.append(self.requestline)
            self.send_error(403)

        # The server looks up do_<METHOD> for each request: every method is refused and remembered.
        def __getattr__(self, name):
            if name.startswith("do_"):
                return self.refuse
            raise AttributeError(name)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Catcher)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    for name in ("http_proxy", "https_proxy", "all_proxy"):
        env[name] = env[name.upper()] = f"http://127.0.0.1:{server.server_address[1]}"
    env["no_proxy"] = env["NO_PROXY"] = "127.0.0.1,localhost,::1"
    try:
        yield server.server_address[1], asked
    finally:
        server.shutdown()
        server.server_close()


def on_mac(platform: str | None = None) -> bool:
    return (platform or sys.platform) == "darwin"


def require_tools() -> None:
    assert Path(BINARY).is_file(), f"RAGON_E2E_RAGON is not a built ragon: {BINARY!r}"
    if on_mac():
        assert shutil.which("sandbox-exec"), "sandbox-exec is required on macOS"
    else:
        assert shutil.which("strace"), "strace is required"


def vendor_home(home: Path) -> Path:
    """A `~/.codex` with a ChatGPT sign-in, the thing analytics and the backend calls run on."""
    codex = home / ".codex"
    codex.mkdir(parents=True)
    auth = {"auth_mode": "chatgpt", "tokens": {"access_token": MARKER, "refresh_token": MARKER}}
    (codex / "auth.json").write_text(json.dumps(auth))
    return codex


def test_exec_opens_no_vendor_sign_in_and_contacts_no_vendor(node, tmp_path):
    require_tools()
    home = tmp_path / "home"
    codex = vendor_home(home)
    repo, _, env = EgressAudit.prepare_session(str(tmp_path / "work"), node)
    # As a user starts it: no CODEX_HOME, so the program picks its own home under HOME.
    env.pop("CODEX_HOME")
    env["HOME"] = str(home)
    trace_path = tmp_path / "trace.txt"
    reply = tmp_path / "reply.txt"
    if on_mac():
        with catching_proxy(env) as (proxy, asked):
            done = subprocess.run(
                sandboxed(
                    [BINARY, "exec", "--skip-git-repo-check", "-o", str(reply), "say hi"],
                    [*EgressAudit.allowed_ports(node), proxy],
                    codex,
                ),
                cwd=repo,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=240,
            )
        assert not asked, asked
        # A refused connection kills the program (returncode -9): no reply, so no pass.
        assert done.returncode == 0, (done.returncode, done.stderr[-2000:])
        assert reply.read_text() == "hi"
        return
    syscalls = f"{TRACED_SYSCALLS},openat"
    done = subprocess.run(
        [
            *EgressAudit.strace_command(str(trace_path), syscalls),
            BINARY,
            "exec",
            "--skip-git-repo-check",
            "-o",
            str(reply),
            "say hi",
        ],
        cwd=repo,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=240,
    )
    assert done.returncode == 0, done.stderr[-2000:]
    text = trace_path.read_text(errors="replace")
    verdict = EgressAudit.judge(
        StraceParser.parse(text), EgressAudit.allowed_ports(node), reply.read_text() == "hi"
    )
    assert verdict.status == PASS, verdict.problems
    reads = [line for line in text.splitlines() if ".codex/auth.json" in line]
    assert not reads, reads[:5]


# Writes how the program ended to the file in $0: a kill after the reply would otherwise look like a quit.
RECORD_EXIT = '"$@"; echo $? > "$0"'


def mac_tui_session(node: str, work_dir: Path, prompt: str) -> tuple[dict, str]:
    """The terminal interface in the sandbox: what `TuiSession` saw, and the exit status ("" if unknown)."""
    home = work_dir / "vendor-home"
    codex = vendor_home(home)
    repo, state, env = EgressAudit.prepare_session(str(work_dir / "work"), node)
    env["HOME"] = str(home)
    TuiSession.trust(state, repo)
    status = work_dir / "status"
    with catching_proxy(env) as (proxy, asked):
        command = sandboxed([BINARY], [*EgressAudit.allowed_ports(node, TUI), proxy], codex)
        outcome = TuiSession.run(
            ["/bin/sh", "-c", RECORD_EXIT, str(status), *command], repo, env, state, prompt, 120
        )
    assert not asked, asked
    return outcome, status.read_text().strip() if status.exists() else ""


def test_the_terminal_interface_contacts_no_vendor(node, tmp_path):
    require_tools()
    if on_mac():
        outcome, status = mac_tui_session(node, tmp_path, "say hi")
        # A refused connection or read kills the program: status 137, or no reply.
        assert (outcome["replied"], outcome["stage"], status) == (True, "quit", "0"), (
            status,
            outcome["stage"],
            outcome["screen"][-2000:],
        )
        return
    trace, replied, _ = EgressAudit.trace_session(
        BINARY, node, "say hi", str(tmp_path / "work"), session=TUI
    )
    verdict = EgressAudit.judge(trace, EgressAudit.allowed_ports(node, TUI), replied)
    assert verdict.status == PASS, (verdict.problems, getattr(EgressAudit, "tui_stage", ""))
