"""The no-vendor-contact check of the built client on macOS: the sandbox that stands for strace (#2506).

These need no built client: they check the sandbox command the check wraps the client in, and, on
a Mac, that the sandbox really refuses what is not loopback.
"""

import os
import re
import signal
import subprocess
import sys
import threading
from http.server import ThreadingHTTPServer
from pathlib import Path

import pytest
import test_ragon_no_vendor_contact as check
import yaml
from test_ragon_no_vendor_contact import StandIn, mac_tui_session, on_mac, sandboxed, vendor_home

from dreamference.audit.egress_audit import CHATGPT_BLACKHOLE_PORT, EgressAudit
from dreamference.audit.tui_session import TuiSession


def test_the_mac_run_is_sandboxed_and_the_linux_run_is_traced(tmp_path):
    """Bug #2506: on a Mac the check needed strace and could not run."""
    assert on_mac("darwin") and not on_mac("linux")
    argv = sandboxed(["ragon", "exec"], [8000], tmp_path)
    assert argv[:2] == ["sandbox-exec", "-p"] and argv[-2:] == ["ragon", "exec"]
    assert "(deny network-outbound" in argv[2]


def test_the_mac_sandbox_opens_the_listed_ports_only_and_shuts_the_vendor_sign_in(tmp_path):
    """Bug #2747: every loopback port was open, port 9 included, and the sign-in could be read."""
    codex = vendor_home(tmp_path / "home")
    allowed = EgressAudit.allowed_ports("http://127.0.0.1:8000")
    profile = sandboxed(["ragon"], allowed, codex)[2]
    assert "localhost:*" not in profile
    opened = re.findall(r'\(remote ip "localhost:(\d+)"\)', profile)
    assert sorted(map(int, opened)) == sorted(allowed) and CHATGPT_BLACKHOLE_PORT not in allowed
    vendor = os.path.realpath(codex)
    inside = f'(require-all (subpath "{vendor}") (require-not (literal "{vendor}")))'
    assert f"(deny file-read* {inside} (with send-signal SIGKILL))" in profile


def serve():
    server = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, server.server_address[1]


@pytest.mark.skipif(sys.platform == "win32", reason="runs the /bin/sh that records the exit")
def test_the_mac_terminal_interface_runs_in_the_sandbox_and_its_exit_is_read(monkeypatch, tmp_path):
    """Bug #2506: the check was skipped on a Mac; a kill after the reply must not look like a quit."""
    seen = []

    def run(command, cwd, env, home, prompt, timeout):
        seen.extend(command)
        assert Path(env["HOME"], ".codex", "auth.json").is_file()
        subprocess.run([*command[:4], "/bin/sh", "-c", "kill -9 $$"], check=False)
        return {"replied": True, "stage": "quit", "screen": ""}

    monkeypatch.setattr(TuiSession, "run", run)
    outcome, status = mac_tui_session("http://127.0.0.1:8000", tmp_path, "say hi")
    assert status == "137" and outcome["stage"] == "quit"
    assert seen[4:6] == ["sandbox-exec", "-p"] and "localhost:8000" in seen[6]


def test_the_terminal_interface_check_is_not_skipped_on_a_mac():
    """Bug #2506."""
    marks = getattr(check.test_the_terminal_interface_contacts_no_vendor, "pytestmark", [])
    assert not [mark for mark in marks if mark.name.startswith("skip")]


@pytest.mark.skipif(sys.platform != "darwin", reason="the sandbox is macOS's")
def test_the_sandbox_kills_a_call_outside_the_listed_ports_so_the_check_can_fail(tmp_path):
    """The controls: a vendor host, the blackhole port and an unlisted local server end the program."""
    codex = vendor_home(tmp_path / "home")
    (listed, port), (unlisted, other) = serve(), serve()

    def curl(url):
        command = ["curl", "-s", "-o", "/dev/null", "-m", "10", url]
        return subprocess.run(sandboxed(command, [port], codex), capture_output=True).returncode

    try:
        assert curl(f"http://127.0.0.1:{port}/v1/models") == 0
        assert curl("https://example.com/") == -signal.SIGKILL
        assert curl(f"http://127.0.0.1:{CHATGPT_BLACKHOLE_PORT}/backend-api/") == -signal.SIGKILL
        assert curl(f"http://127.0.0.1:{other}/v1/models") == -signal.SIGKILL
    finally:
        for server in (listed, unlisted):
            server.shutdown()
            server.server_close()


@pytest.mark.skipif(sys.platform != "darwin", reason="the sandbox is macOS's")
def test_the_sandbox_kills_a_read_of_the_vendor_sign_in(tmp_path):
    """The control: nothing in the vendor folder can be read; the folder itself and a file beside it can."""
    codex = vendor_home(tmp_path / "home")
    beside = tmp_path / "home" / "notes.txt"
    beside.write_text("open")
    (codex / "sessions").mkdir()
    (codex / "sessions" / "old.jsonl").write_text("{}")

    def run(*command):
        return subprocess.run(sandboxed([*command], [], codex), capture_output=True)

    def cat(path):
        return run("cat", str(path))

    assert cat(beside).stdout == b"open"
    assert run("test", "-d", str(codex)).returncode == 0
    assert cat(codex / "auth.json").returncode == -signal.SIGKILL
    assert cat(codex / "sessions" / "old.jsonl").returncode == -signal.SIGKILL


def test_build_clients_runs_macos_no_vendor_contact_check_before_packaging():
    """Bug #2754: build-clients.yml gates macOS packaging on the built-client no-vendor check."""
    root = Path(__file__).resolve().parent.parent
    workflow = root / ".github" / "workflows" / "build-clients.yml"
    doc = yaml.safe_load(workflow.read_text(encoding="utf-8"))
    assert isinstance(doc, dict)
    triggers = doc.get("on") or doc.get(True)
    assert isinstance(triggers, dict)
    assert "pull_request" not in triggers
    assert "pull_request_target" not in triggers

    steps = doc["jobs"]["build"]["steps"]
    names = [step.get("name") for step in steps]
    step_name = "Check the built ragon contacts no vendor"
    matches = [step for step in steps if step.get("name") == step_name]
    assert len(matches) == 1
    step = matches[0]

    assert names.index("Sign the binaries with the Developer ID") < names.index(step_name)
    assert names.index("Seatbelt takes the network away") < names.index(step_name)
    assert names.index(step_name) < names.index("Notarise the binaries")
    assert names.index(step_name) < names.index("Package")

    assert step.get("if") == "runner.os == 'macOS'"
    assert "continue-on-error" not in step
    run = str(step["run"])
    assert 'test -x "$RAGON_BIN/ragon"' in run
    assert "RAGON_REQUIRE_BUILT=1" in run
    assert 'RAGON_E2E_RAGON="$RAGON_BIN/ragon"' in run
    assert "python -m pytest" in run and "-rs" in run
    assert "tests/test_ragon_no_vendor_contact.py" in run
    assert "tests/test_ragon_no_vendor_contact_mac.py" in run
    assert "|| true" not in run and "--skip" not in run and " -k " not in run

    reqs = (root / ".github" / "ci-requirements" / "build-clients.txt").read_text(encoding="utf-8")
    for package in ("argon2-cffi==", "cryptography==", "pexpect==", "pyte==", "pytest=="):
        assert package in reqs, package


def stand_in_client(tmp_path: Path, script: str) -> str:
    client = tmp_path / "stand-in"
    client.write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
    client.chmod(0o755)
    return str(client)


def run_the_mac_check_on(monkeypatch, client: str) -> None:
    """The check's own Mac branch, on any POSIX system: everything but the sandbox, which is macOS's."""
    monkeypatch.setattr(check, "on_mac", lambda platform=None: True)
    monkeypatch.setattr(check, "sandboxed", lambda command, ports, codex_home: list(command))
    monkeypatch.setattr(check, "require_tools", lambda: None)
    monkeypatch.setattr(check, "BINARY", client)


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in client is a /bin/sh script")
def test_a_child_that_reaches_for_a_vendor_fails_the_mac_check(monkeypatch, tmp_path):
    """Bug #2751: the sandbox ends only the child that tried, so ragon's exit and reply looked fine."""
    # The fifth argument of `exec --skip-git-repo-check -o REPLY PROMPT` is the reply's file.
    reply = 'printf hi > "$4"'
    quiet = stand_in_client(tmp_path, reply)
    run_the_mac_check_on(monkeypatch, quiet)
    check.test_exec_opens_no_vendor_sign_in_and_contacts_no_vendor(
        "http://127.0.0.1:8000", tmp_path / "quiet"
    )
    loud = stand_in_client(tmp_path, f"curl -s -m 5 https://vendor.invalid/; {reply}")
    run_the_mac_check_on(monkeypatch, loud)
    with pytest.raises(AssertionError, match=r"CONNECT vendor\.invalid:443"):
        check.test_exec_opens_no_vendor_sign_in_and_contacts_no_vendor(
            "http://127.0.0.1:8000", tmp_path / "loud"
        )


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in client is a /bin/sh script")
def test_a_child_of_the_terminal_interface_that_reaches_for_a_vendor_fails_the_mac_check(
    monkeypatch, tmp_path
):
    """Bug #2751."""
    run_the_mac_check_on(
        monkeypatch, stand_in_client(tmp_path, "curl -s -m 5 http://vendor.invalid/x; true")
    )

    def run(command, cwd, env, home, prompt, timeout):
        subprocess.run(command, cwd=cwd, env=env, check=False, timeout=timeout)
        return {"replied": True, "stage": "quit", "screen": ""}

    monkeypatch.setattr(TuiSession, "run", run)
    with pytest.raises(AssertionError, match=r"GET http://vendor\.invalid/x"):
        check.test_the_terminal_interface_contacts_no_vendor("http://127.0.0.1:8000", tmp_path)
