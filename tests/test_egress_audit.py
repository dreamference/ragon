"""`ragon-admin audit egress` (specs/DREAMFERENCE_RAGON_EGRESS.md §3, §7).

The parser and the verdict are tested on a recorded trace of a real session and on the same trace
with the channels patches 0013 and 0015 closed written back in. No test here runs strace, ragon
or the model server: the full-screen session is played by a stand-in on a real pseudo-terminal.
"""

import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

import pytest

from dreamference.audit import (
    CompatPrintSession,
    EgressAudit,
    EgressTrace,
    StraceParser,
    TuiSession,
)
from dreamference.audit.egress_audit import ADMIN_BIN_NAME, IMAGE_PROMPT
from dreamference.audit.egress_verdict import FAIL, PASS, TRACE_FAILED
from dreamference.config.ports import WATCHDOG_STATUS_PORT

FIXTURES = os.fspath(Path(__file__).resolve().parent / "fixtures" / "egress")
ALLOWED = EgressAudit.allowed_ports("http://localhost:8000")


def test_json_help_lists_every_supported_session_suffix(capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    parser = DreamferenceCLIController.build_parser()
    with pytest.raises(SystemExit) as exit_info:
        parser.parse_args(["audit", "egress", "--help"])
    assert exit_info.value.code == 0
    help_text = " ".join(capsys.readouterr().out.split())
    suffixes = help_text.split("<timestamp>-<session>.json (the session is ", 1)[1]
    suffixes = suffixes.split(")", 1)[0].replace(",", "").split()
    assert set(suffixes) - {"or"} == {"exec", "tui", "app", "web", "docs", "sync", "claude", "ide"}


@pytest.mark.parametrize("source", ["docstring", "spec"])
def test_json_suffixes_are_documented(source):
    if source == "docstring":
        text = EgressAudit.run.__doc__
    else:
        text = (Path(__file__).resolve().parents[1] / "specs/DREAMFERENCE_CLI.md").read_text(
            encoding="utf-8"
        )
    suffixes = text.split("<timestamp>-<session>.json", 1)[1].split(".", 1)[0]
    for suffix in ("exec", "tui", "app", "web", "docs", "sync", "claude", "ide"):
        assert f"`{suffix}`" in suffixes


@pytest.fixture(autouse=True)
def _no_node_of_this_machine(monkeypatch, tmp_path):
    """A node installed here is not the test's: Windows looks for one in `%ProgramData%` (#3479)."""
    monkeypatch.setenv("PROGRAMDATA", str(tmp_path / "ProgramData"))


def _write_python_standin(directory: Path, name: str, body: str) -> Path:
    """Writes a runnable cross-platform Python executable stand-in in `directory`."""
    lines = body.splitlines(keepends=True)
    if lines and lines[0].startswith("#!"):
        body = "".join(lines[1:])
    directory.mkdir(parents=True, exist_ok=True)
    if os.name == "nt":
        from pip._vendor.distlib.scripts import ScriptMaker

        with tempfile.TemporaryDirectory() as src_dir:
            Path(src_dir, name).write_text(f"#!python\n{body}", encoding="utf-8", newline="\n")
            maker = ScriptMaker(src_dir, str(directory))
            maker.clobber = True
            maker.executable = sys.executable
            return Path(maker.make(name)[0])
    path = directory / name
    path.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8", newline="\n")
    path.chmod(0o755)
    return path


def fixture(name: str) -> EgressTrace:
    with Path(FIXTURES, name).open(encoding="utf-8") as handle:
        return StraceParser.parse(handle.read())


def test_the_recorded_session_reaches_only_the_model_server_and_gmail():
    trace = fixture("exec_pass.strace")
    assert trace.destinations == {"127.0.0.1:8000": 2, "127.0.0.1:8767": 1}
    assert trace.dns_names == {} and trace.dns_servers == {}
    assert trace.networked_git == []
    # nscd's socket is glibc asking for a name-service cache that is not there.
    assert "/var/run/nscd/socket" in trace.unix_sockets
    # The launcher's own helpers and Codex's git probes, each counted once per successful exec.
    assert trace.processes["ragon"] == 1
    assert trace.processes["ragon-code"] == 2
    assert trace.processes["git"] >= 5
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert (verdict.status, verdict.problems, verdict.exit_code) == (PASS, [], 0)


def test_the_channels_the_patches_closed_fail_the_verdict_by_name():
    trace = fixture("exec_leaks.strace")
    assert trace.dns_names == {
        "ab.chatgpt.com": 2,
        "chatgpt.com": 1,
        "raw.githubusercontent.com": 1,
    }
    assert trace.dns_servers == {"127.0.0.53:53": 3}
    for target in (
        "104.18.32.47:443",
        "[2606:4700:4400::6812:202f]:443",
        "140.82.121.3:443",
        "185.199.108.133:443",
    ):
        assert trace.destinations[target] == 1, target
    assert trace.networked_git == [
        "git -c core.hooksPath=/dev/null ls-remote https://github.com/openai/plugins.git",
        "git-remote-https https://github.com/openai/plugins.git https://github.com/openai/plugins.git",
    ]
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert verdict.status == FAIL and verdict.exit_code == 1
    report = "\n".join(verdict.problems)
    for needle in (
        "ab.chatgpt.com",
        "chatgpt.com (1x)",
        "raw.githubusercontent.com",
        "ls-remote https://github.com/openai/plugins.git",
        "104.18.32.47:443 (1x): not on this machine",
        "[2606:4700:4400::6812:202f]:443",
    ):
        assert needle in report, needle
    # The launcher's redirect of the ChatGPT backend is loopback, and still a finding.
    assert (
        "127.0.0.1:9 (1x): a call to the upstream vendor's backend that no patch closes" in report
    )
    # A leak is a failure whether or not the session answered.
    assert EgressAudit.judge(trace, ALLOWED, replied=False).status == FAIL


def test_the_watchdog_page_has_one_port_that_no_session_may_reach():
    page = (Path(__file__).resolve().parents[1] / "ragon-rs/watchdog/src/status.rs").read_text(
        encoding="utf-8"
    )
    assert f"pub const PORT: u16 = {WATCHDOG_STATUS_PORT};" in page
    for session in ("exec", "app", "web"):
        assert WATCHDOG_STATUS_PORT not in EgressAudit.allowed_ports(
            "http://localhost:8000", session
        )


def test_a_real_lookup_and_connect_are_read_from_a_recording():
    # Recorded, not written by hand: this is what glibc and the kernel actually print.
    trace = fixture("curl_example.strace")
    assert trace.dns_names == {"example.com": 2}  # the A and the AAAA query
    assert trace.dns_servers == {"127.0.0.53:53": 1}
    assert set(trace.destinations) == {
        "104.20.23.154:443",
        "172.66.147.243:443",
        "[2606:4700:10::6814:179a]:443",
        "[2606:4700:10::ac42:93f3]:443",
    }
    # The netlink request getaddrinfo sends is not a destination, and nscd's socket is not one either.
    assert trace.processes == {"curl": 1} and list(trace.unix_sockets) == ["/var/run/nscd/socket"]
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert verdict.status == FAIL and "asked a resolver for example.com (2x)" in verdict.problems


def test_a_session_that_showed_nothing_is_not_a_pass():
    trace = fixture("exec_pass.strace")
    verdict = EgressAudit.judge(trace, ALLOWED, replied=False)
    assert (verdict.status, verdict.exit_code) == (TRACE_FAILED, 2)
    # strace could not attach: no line, no process.
    assert EgressAudit.judge(EgressTrace(), ALLOWED, replied=True).status == TRACE_FAILED


def test_a_local_port_off_the_allowlist_fails():
    trace = StraceParser.parse(
        '7 connect(3, {sa_family=AF_INET, sin_port=htons(8001), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n'
        '7 connect(4, {sa_family=AF_INET6, sin6_port=htons(8000), sin6_flowinfo=htonl(0), inet_pton(AF_INET6, "::1", &sin6_addr), sin6_scope_id=0}, 28) = 0\n'  # noqa: E501
        '7 execve("/bin/true", ["true"], 0x0 /* 1 var */) = 0\n'
    )
    assert trace.destinations == {"127.0.0.1:8001": 1, "[::1]:8000": 1}
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert verdict.problems == [
        "connected to 127.0.0.1:8001 (1x): a local port that is not on the allowlist"
    ]
    # The model server's port comes from its URL.
    assert 9000 in EgressAudit.allowed_ports(
        "http://localhost:9000"
    ) and 8000 not in EgressAudit.allowed_ports("http://localhost:9000")
    assert 443 in EgressAudit.allowed_ports("https://models.internal")


def test_strace_strings_and_dns_payloads():
    assert (
        StraceParser.unescape(r"\236\21\1 \0\1ab\x41\n\"q\\") == b'\x9e\x11\x01 \x00\x01abA\n"q\\'
    )
    assert StraceParser.strings_in(r'execve("/usr/bin/git", ["git", "a \"b\" c"], 0x1)') == [
        b"/usr/bin/git",
        b"git",
        b'a "b" c',
    ]
    query = b"\x9e\x11\x01\x20\x00\x01\x00\x00\x00\x00\x00\x01\x0baudit-probe\x07example\x03com\x00\x00\x01\x00\x01"
    assert StraceParser.dns_query_name(query) == "audit-probe.example.com"
    # A response (QR set), a short payload and a name cut off by strace's limit are not names.
    assert StraceParser.dns_query_name(query[:2] + b"\x81" + query[3:]) is None
    assert StraceParser.dns_query_name(b"GET / HTTP/1.1\r\n") is None
    assert StraceParser.dns_query_name(query[:20]) is None


def test_a_query_whose_name_cannot_be_read_still_fails():
    # glibc connects the socket first; a payload strace cut before the name ended leaves no name.
    trace = StraceParser.parse(
        '9 connect(3, {sa_family=AF_INET, sin_port=htons(53), sin_addr=inet_addr("192.168.50.1")}, 16) = 0\n'
        '9 sendto(3, "\\1\\2\\1\\0\\0\\1\\0\\0\\0\\0\\0\\0\\77aaaa"..., 300, MSG_NOSIGNAL, NULL, 0) = 300\n'
        '9 execve("/bin/true", ["true"], 0x0 /* 1 var */) = 0\n'
    )
    assert trace.dns_names == {} and trace.dns_servers == {"192.168.50.1:53": 1}
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert verdict.status == FAIL and "192.168.50.1:53" in verdict.problems[0]


def test_git_commands_that_reach_nothing_are_not_flagged():
    lines = "\n".join(
        f'1 execve("/usr/bin/git", {json.dumps(argv)}, 0x0 /* 1 var */) = 0'
        for argv in (
            ["git", "--no-optional-locks", "rev-parse", "HEAD"],
            ["git", "ls-remote", "--get-url", "origin"],  # prints a URL; contacts nothing
            ["git", "-C", "fetch", "status"],  # a directory named `fetch`
            ["git", "-c", "alias.x=fetch", "log", "--grep", "pull"],
            ["git", "add", "clone"],
        )
    )
    assert StraceParser.parse(lines).networked_git == []
    networked = StraceParser.parse(
        '1 execve("/usr/bin/git", ["git", "-C", "/repo", "fetch", "origin"], 0x0 /* 1 var */) = 0\n'
        '1 execve("/usr/bin/git", ["git", "pull"], 0x0 /* 1 var */) = -1 ENOENT (No such file or directory)\n'
    )
    assert networked.networked_git == ["git -C /repo fetch origin"], "a failed execve ran nothing"


def test_the_report_lists_everything_seen():
    trace = fixture("exec_leaks.strace")
    lines = EgressAudit.render(trace, EgressAudit.judge(trace, ALLOWED, True), ALLOWED)
    text = "\n".join(lines)
    assert lines[0] == "❌ Egress audit: fail"
    assert "127.0.0.1:8000" in text and "model server" in text and "Gmail search service" in text
    assert "104.18.32.47:443" in text and "not on this machine" in text
    assert "DNS queries: ab.chatgpt.com (2x)" in text
    ok = fixture("exec_pass.strace")
    lines = EgressAudit.render(ok, EgressAudit.judge(ok, ALLOWED, True), ALLOWED)
    assert (
        lines[0] == "✅ Egress audit: pass"
        and "DNS queries: none" in lines
        and "Networked git commands: none" in lines
    )


def test_the_audit_runs_the_session_in_a_throwaway_repository_and_home(
    tmp_path, monkeypatch, capsys
):
    # A stand-in for strace: it records how it was called and plays back the recorded trace.
    calls = tmp_path / "calls.json"
    strace = _write_python_standin(
        tmp_path / "bin",
        "strace",
        f"""import json, os, shutil, sys
args = sys.argv[1:]
json.dump({{"args": args, "cwd": os.getcwd(), "CODEX_HOME": os.environ.get("CODEX_HOME"),
           "config": open(os.environ["DREAMFERENCE_CONFIG_PATH"]).read(),
           "host": os.environ.get("DREAMFERENCE_VLLM_HOST"),
           "adapter": os.environ.get("DREAMFERENCE_RAGON_ADAPTER"),
           "docs": os.environ.get("DREAMFERENCE_RAGON_DOCS"),
           "worktree": os.environ.get("DREAMFERENCE_RAGON_WORKTREE")}}, open({str(calls)!r}, "w"))
shutil.copy({os.fspath(Path(FIXTURES, "exec_pass.strace"))!r}, args[args.index("-o") + 1])
open(args[len(args) - 2], "w").write("pong")
""",
    )
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    home = tmp_path / "codex-home"
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setenv("DREAMFERENCE_RAGON_ADAPTER", "rust")
    # Even a caller that switched the file index on: the throwaway home never starts it.
    monkeypatch.setenv("DREAMFERENCE_RAGON_DOCS", "1")
    # And a caller in worktree mode: the audited session still works in the throwaway repository.
    monkeypatch.setenv("DREAMFERENCE_RAGON_WORKTREE", "on")
    code = EgressAudit.run(
        write_json=True, ragon_bin="/opt/ragon", vllm_host="http://localhost:8000"
    )
    out = capsys.readouterr().out
    assert code == 0 and "✅ Egress audit: pass" in out
    call = json.loads(calls.read_text(encoding="utf-8"))
    assert call["args"][:8] == [
        "-f",
        "-qq",
        "-yy",
        "-e",
        "trace=connect,sendto,sendmsg,sendmmsg,execve,write,writev",
        "-s",
        "256",
        "-o",
    ]
    assert call["args"][9:12] == ["/opt/ragon", "exec", "--skip-git-repo-check"]
    assert call["args"][-1] == "Reply with exactly: pong"
    # Neither the user's home nor the user's repository: both are scratch, and gone afterwards.
    assert call["CODEX_HOME"] != str(home) and not Path(call["CODEX_HOME"]).exists()
    assert Path(call["cwd"]).name == "repo" and not Path(call["cwd"]).exists()
    assert (
        'vllm_host = "http://localhost:8000"' in call["config"]
        and "code_index_enabled = false" in call["config"]
    )
    assert call["docs"] == "0"
    # The audited session is on the base, whatever adapter the user starts sessions with (adapters §10.4).
    assert call["adapter"] == ""
    # In place, never moved into a worktree (WORKTREE §3.1).
    assert call["worktree"] == "off"
    # The JSON result is written to the real CODEX_HOME, and says which build it was.
    (result_file,) = list((home / "audit").glob("*.json"))
    result = json.loads(result_file.read_text(encoding="utf-8"))
    assert result["verdict"] == "pass" and result["destinations"] == {
        "127.0.0.1:8000": 2,
        "127.0.0.1:8767": 1,
    }
    assert result["codex_tag"].startswith("rust-v")
    # /opt/ragon is not the installed build: no build key and no patch list are credited to it.
    assert result["ragon_bin"] == os.path.realpath("/opt/ragon") and result["build_key"] == ""
    assert result["build_matches_checkout"] is False and result["patches"] is None


def test_the_identity_names_the_traced_binary_and_credits_patches_only_to_a_matching_install(
    tmp_path, monkeypatch
):
    from dreamference.runner import codex_branded_builder as builder

    install = tmp_path / "install"
    (install / "bin").mkdir(parents=True)
    installed = install / "bin" / (builder.BRANDED_EXECUTABLE_NAME + builder.EXE_SUFFIX)
    installed.write_bytes(b"installed")
    scratch = tmp_path / "scratch-ragon"
    scratch.write_bytes(b"without 0015")
    monkeypatch.setattr(builder, "INSTALL_DIR", str(install))
    monkeypatch.setattr(builder.CodexBrandedBuilder, "build_key", classmethod(lambda cls: "key-1"))
    (install / builder.BUILD_STAMP_NAME).write_text("key-1\n", encoding="utf-8")
    monkeypatch.setattr(
        subprocess, "run", lambda *a, **k: subprocess.CompletedProcess(a, 0, "ragon 0.158.0", "")
    )

    ours = EgressAudit.build_identity(str(installed))
    assert ours["build_key"] == "key-1" and ours["build_matches_checkout"] is True
    assert "0001-brand-ragon-name.patch" in ours["patches"]
    assert ours["ragon_sha256"] == hashlib.sha256(b"installed").hexdigest()

    # A scratch build beside it is told apart by its hash, and is credited with nothing.
    theirs = EgressAudit.build_identity(str(scratch))
    assert theirs["build_key"] == "" and theirs["patches"] is None
    assert theirs["ragon_sha256"] == hashlib.sha256(b"without 0015").hexdigest()

    # The installed binary built from another checkout: its key is kept, the patch list is not.
    (install / builder.BUILD_STAMP_NAME).write_text("key-0\n", encoding="utf-8")
    stale = EgressAudit.build_identity(str(installed))
    assert (
        stale["build_key"] == "key-0"
        and stale["build_matches_checkout"] is False
        and stale["patches"] is None
    )


@pytest.mark.skipif(
    sys.platform == "win32", reason="strace-based egress audit is Linux-only by design"
)
def test_without_a_reply_the_audit_says_the_trace_failed(tmp_path, monkeypatch, capsys):
    strace = tmp_path / "bin" / "strace"
    strace.parent.mkdir()
    strace.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    strace.chmod(0o755)
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    assert EgressAudit.run(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2
    out = capsys.readouterr().out
    assert "Egress audit: trace failed" in out and "ragon-admin server start" in out


def test_the_web_audit_traces_the_server_while_an_untraced_client_asks_it(
    tmp_path, monkeypatch, capsys
):
    # A stand-in for strace that plays `ragon web serve`: it records how it was called, writes the
    # server file the audit waits for, plays back the recorded trace, and serves until stopped.
    calls = tmp_path / "calls.json"
    strace = _write_python_standin(
        tmp_path / "bin",
        "strace",
        f"""import json, os, shutil, signal, sys, time
args = sys.argv[1:]
json.dump({{"args": args, "HOME": os.environ["HOME"], "XDG_RUNTIME_DIR": os.environ["XDG_RUNTIME_DIR"],
           "CODEX_HOME": os.environ["CODEX_HOME"], "host": os.environ.get("DREAMFERENCE_VLLM_HOST")}},
          open({str(calls)!r}, "w"))
shutil.copy({os.fspath(Path(FIXTURES, "exec_pass.strace"))!r}, args[args.index("-o") + 1])
web = os.path.join(os.environ["CODEX_HOME"], "web")
os.makedirs(web, exist_ok=True)
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
open(os.path.join(web, "server.json"), "w").write("{{}}")
time.sleep(60)
""",
    )
    # The client, `ragon web ask`, is the stand-in `ragon` itself.
    asked = tmp_path / "asked.json"
    ragon = _write_python_standin(
        tmp_path,
        "ragon",
        f"""import json, sys
json.dump(sys.argv[1:], open({str(asked)!r}, "w"))
print("pong")
""",
    )
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    code = EgressAudit.run(ragon_bin=str(ragon), vllm_host="http://localhost:8000", web=True)
    out = capsys.readouterr().out
    assert code == 0 and "✅ Egress audit: pass" in out and "`ragon web` server" in out
    call = json.loads(calls.read_text(encoding="utf-8"))
    port = call["args"][-1]
    assert call["args"][9:] == [str(ragon), "web", "serve", "--port", port]
    assert json.loads(asked.read_text(encoding="utf-8")) == [
        "web",
        "ask",
        "--port",
        port,
        "Reply with exactly: pong",
    ]
    # The server's HOME and runtime folder are scratch: no advertised node, no user's app-server.
    for key in ("HOME", "XDG_RUNTIME_DIR", "CODEX_HOME"):
        assert (
            Path(Path(call[key]).parent).name.startswith("ragon-audit-")
            and not Path(call[key]).exists()
        )
    assert call["host"] == "http://localhost:8000"


def test_a_web_server_that_never_listens_is_not_a_pass(tmp_path, monkeypatch, capsys):
    strace = tmp_path / "bin" / "strace"
    strace.parent.mkdir()
    strace.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    strace.chmod(0o755)
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    assert EgressAudit.run(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000", web=True) == 2
    assert "trace failed" in capsys.readouterr().out


@pytest.mark.parametrize("missing", ["strace", "ragon"])
def test_missing_tools_are_named(missing, tmp_path, monkeypatch, capsys):
    if missing == "strace":
        monkeypatch.setenv("PATH", str(tmp_path))
        assert EgressAudit.run(ragon_bin="/opt/ragon", vllm_host="http://x") == 2
        assert "strace is not installed" in capsys.readouterr().out
    else:
        monkeypatch.setattr(
            "dreamference.runner.codex_installer.CodexInstaller.get_codex_executable",
            classmethod(lambda cls: None),
        )
        if __import__("shutil").which("strace") is None:
            pytest.skip("strace is not installed here")
        assert EgressAudit.run(vllm_host="http://x") == 2
        assert "ragon is not built" in capsys.readouterr().out


# -- the full-screen session (--tui) ---------------------------------------------------------------


def test_the_recorded_interface_session_reaches_only_the_model_server_and_gmail():
    trace = fixture("tui_pass.strace")
    assert trace.destinations == {"127.0.0.1:8000": 3, "127.0.0.1:8767": 1}
    assert trace.dns_names == {} and trace.dns_servers == {} and trace.networked_git == []
    # What `exec` never opens: the session bus (the interface asks the desktop's accessibility
    # service). A unix socket is listed, and is not a destination.
    assert "/run/user/1000/bus" in trace.unix_sockets
    assert trace.processes["ragon"] == 1
    assert EgressAudit.judge(trace, ALLOWED, True).status == PASS


def test_the_reply_is_read_from_the_session_file(tmp_path):
    assert TuiSession.reply_in(str(tmp_path)) is None
    rollout = tmp_path / "sessions" / "2015" / "10" / "02" / "rollout-x.jsonl"
    rollout.parent.mkdir(parents=True)
    rollout.write_text(
        json.dumps({"type": "response_item", "payload": {"type": "message", "role": "user"}})
        + "\n"
        + "not json\n",
        encoding="utf-8",
    )
    assert TuiSession.reply_in(str(tmp_path)) is None  # the prompt alone is not a reply
    with Path(rollout).open("a", encoding="utf-8") as handle:
        handle.write(
            json.dumps(
                {
                    "type": "event_msg",
                    "payload": {"type": "task_complete", "last_agent_message": "pong"},
                }
            )
            + "\n"
        )
    assert TuiSession.reply_in(str(tmp_path)) == "pong"


def interface_stand_in(tmp_path, monkeypatch, answers: bool):
    """A stand-in for strace that plays the interface on the pseudo-terminal it is given."""
    pytest.importorskip("pexpect")
    pytest.importorskip("pyte")
    calls = tmp_path / "calls.json"
    strace = tmp_path / "bin" / "strace"
    strace.parent.mkdir()
    strace.write_text(
        f"""#!{os.sys.executable}
import json, os, shutil, sys, time
args = sys.argv[1:]
home = os.environ["CODEX_HOME"]
record = {{"args": args, "cwd": os.getcwd(), "CODEX_HOME": home, "pid": os.getpid(), "tty": sys.stdin.isatty(),
          "term": os.environ.get("TERM"), "config": open(os.path.join(home, "config.toml")).read(), "typed": []}}
def save():
    # The audit can kill this stand-in at any point after the prompt appears.
    pending = {str(calls.with_suffix(".tmp"))!r}
    with open(pending, "w") as handle:
        json.dump(record, handle)
    os.replace(pending, {str(calls)!r})
save()
print(">_ Ragon (v0.0.0)", flush=True)
print("› ", end="", flush=True)
record["typed"].append(sys.stdin.readline().strip()); save()
if not {answers!r}:
    time.sleep(600)
sessions = os.path.join(home, "sessions", "2015", "10", "02")
os.makedirs(sessions)
with open(os.path.join(sessions, "rollout-test.jsonl"), "w") as handle:
    handle.write(json.dumps({{"type": "event_msg", "payload": {{"type": "task_complete", "last_agent_message": "pong"}}}}) + "\\n")
shutil.copy({os.fspath(Path(FIXTURES, "tui_pass.strace"))!r}, args[args.index("-o") + 1])
record["typed"].append(sys.stdin.readline().strip()); save()
""",  # noqa: RUF001, E501
        encoding="utf-8",
    )
    strace.chmod(strace.stat().st_mode | stat.S_IEXEC)
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    for name in ("SETTLE_AFTER_READY_S", "SETTLE_AFTER_REPLY_S", "TYPE_PAUSE_S"):
        monkeypatch.setattr(f"dreamference.audit.tui_session.{name}", 0.2)
    return calls


def test_the_interface_is_opened_prompted_and_quit_on_a_pseudo_terminal(
    tmp_path, monkeypatch, capsys
):
    calls = interface_stand_in(tmp_path, monkeypatch, answers=True)
    home = tmp_path / "codex-home"
    monkeypatch.setenv("CODEX_HOME", str(home))
    code = EgressAudit.run(
        write_json=True, ragon_bin="/opt/ragon", vllm_host="http://localhost:8000", tui=True
    )
    out = capsys.readouterr().out
    assert code == 0 and "✅ Egress audit: pass" in out and "full-screen `ragon` session" in out
    call = json.loads(calls.read_text(encoding="utf-8"))
    # The interface itself: `ragon` with no subcommand, on a terminal.
    assert call["args"][:8] == [
        "-f",
        "-qq",
        "-yy",
        "-e",
        "trace=connect,sendto,sendmsg,sendmmsg,execve,write,writev",
        "-s",
        "256",
        "-o",
    ]
    assert call["args"][9:] == ["/opt/ragon"]
    assert call["tty"] is True and call["term"] == "xterm-256color"
    # It typed the prompt, and after the reply it quit.
    assert call["typed"] == ["Reply with exactly: pong", "/quit"]
    assert EgressAudit.tui_stage == "quit"
    # The throwaway home trusts the throwaway repository, so the session opens on the composer.
    assert (
        f'[projects."{os.path.realpath(call["cwd"])}"]' in call["config"]
        and 'trust_level = "trusted"' in call["config"]
    )
    assert (
        call["CODEX_HOME"] != str(home)
        and not Path(call["CODEX_HOME"]).exists()
        and not Path(call["cwd"]).exists()
    )
    (result_file,) = list((home / "audit").glob("*-tui.json"))
    result = json.loads(result_file.read_text(encoding="utf-8"))
    assert result["session"] == "tui" and result["verdict"] == "pass"
    assert result["destinations"] == {"127.0.0.1:8000": 3, "127.0.0.1:8767": 1}


def test_an_interface_that_never_answers_is_stopped_and_is_not_a_pass(
    tmp_path, monkeypatch, capsys
):
    calls = interface_stand_in(tmp_path, monkeypatch, answers=False)
    monkeypatch.setattr("dreamference.audit.egress_audit.SESSION_TIMEOUT_S", 1)
    assert EgressAudit.run(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000", tui=True) == 2
    out = capsys.readouterr().out
    assert "Egress audit: trace failed" in out and "The interface opened and took the prompt" in out
    assert EgressAudit.tui_stage == "composer"
    # Nothing is left running.
    pid = json.loads(calls.read_text(encoding="utf-8"))["pid"]
    with pytest.raises(ProcessLookupError):
        os.kill(pid, 0)


def test_tui_without_its_terminal_modules_says_how_to_add_them(monkeypatch, capsys):
    if __import__("shutil").which("strace") is None:
        pytest.skip("strace is not installed here")
    monkeypatch.setattr(TuiSession, "missing_modules", classmethod(lambda cls: ["pexpect", "pyte"]))
    assert EgressAudit.run(ragon_bin="/opt/ragon", vllm_host="http://x", tui=True) == 2
    out = capsys.readouterr().out
    assert "trace failed" in out and "pip install pexpect pyte" in out


# -- after `ragon-admin codex build` ---------------------------------------------------------------


@pytest.fixture
def after_build(monkeypatch):
    """`EgressAudit.after_build` with the model server and the sessions replaced."""
    runs = []
    state = {"served": ("model", 4096), "codes": {False: 0, True: 0}}
    monkeypatch.setattr(
        "dreamference.night_shift.NightShiftHost.served_model",
        classmethod(lambda cls, host, timeout=3.0: state["served"]),
    )
    monkeypatch.setattr("shutil.which", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(TuiSession, "missing_modules", classmethod(lambda cls: []))

    def run(cls, write_json=False, vllm_host=None, tui=False, **options):
        compat = {"compat": True} if options.get("compat") else {}
        runs.append({"tui": tui, "write_json": write_json, "vllm_host": vllm_host, **compat})
        return state["codes"][tui]

    monkeypatch.setattr(EgressAudit, "run", classmethod(run))
    return state, runs


def test_after_a_build_both_kinds_of_session_are_traced_and_recorded(after_build, capsys):
    _, runs = after_build
    assert EgressAudit.after_build(vllm_host="http://localhost:8000") == 0
    assert runs == [
        {"tui": False, "write_json": True, "vllm_host": "http://localhost:8000"},
        {"tui": True, "write_json": True, "vllm_host": "http://localhost:8000"},
    ]


def test_after_a_build_without_a_model_server_the_audit_does_not_wait(after_build, capsys):
    state, runs = after_build
    state["served"] = None
    assert EgressAudit.after_build(vllm_host="http://localhost:8000") is None
    out = capsys.readouterr().out
    assert runs == [] and "Egress audit skipped" in out and "ragon-admin audit egress --tui" in out


def test_after_a_build_an_unexpected_destination_is_said_plainly(after_build, capsys):
    state, _runs = after_build
    state["codes"] = {False: 2, True: 1}  # a failed trace must not hide a failing verdict
    assert EgressAudit.after_build(vllm_host="http://localhost:8000") == 1
    assert "❌ This build reaches something it should not" in capsys.readouterr().out
    state["codes"] = {False: 0, True: 2}
    assert EgressAudit.after_build(vllm_host="http://localhost:8000") == 2
    assert "could not show what this build does" in capsys.readouterr().out


def test_after_a_build_a_broken_audit_is_reported_not_raised(after_build, monkeypatch, capsys):
    def broken(cls, **kwargs):
        raise RuntimeError("boom")

    monkeypatch.setattr(EgressAudit, "run", classmethod(broken))
    assert EgressAudit.after_build(vllm_host="http://localhost:8000") is None
    assert "Egress audit did not run (boom)" in capsys.readouterr().out


@pytest.mark.parametrize(
    "argv, was_current, built, audited",
    [
        (["codex", "build"], False, True, True),  # a new binary: audit it
        (["codex", "build"], True, True, False),  # nothing was built
        (["codex", "build", "--force"], True, True, True),  # rebuilt on request
        (["codex", "build", "--no-audit"], False, True, False),
        (["codex", "build"], False, False, False),  # the build failed: nothing to audit
    ],
)
def test_codex_build_audits_a_new_binary_and_keeps_its_own_exit_code(
    argv, was_current, built, audited, monkeypatch
):
    from dreamference.cli import dreamference_cli_controller as controller
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    calls = []
    monkeypatch.setattr(
        controller.DreamferenceCLIController,
        "_refuse_during_night_run",
        classmethod(lambda cls, what: None),
    )
    monkeypatch.setattr("dreamference.node.NodeIdentity.ensure", classmethod(lambda cls: None))
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: was_current))
    monkeypatch.setattr(CodexBrandedBuilder, "build", classmethod(lambda cls, force=False: built))
    # A failing verdict: the build's exit code must not change with it.
    monkeypatch.setattr(
        EgressAudit, "after_build", classmethod(lambda cls: calls.append("audit") or 1)
    )
    monkeypatch.setattr("sys.argv", ["ragon-admin", *argv])
    with pytest.raises(SystemExit) as exit_info:
        controller.main()
    assert exit_info.value.code == (0 if built else 1)
    assert calls == (["audit"] if audited else [])


# -- the desktop app's session --------------------------------------------------------------------


def test_the_desktop_app_is_traced_hidden_as_ragon_app_opens_it(tmp_path, monkeypatch, capsys):
    from dreamference.audit.preview_page import FRAMES

    # A stand-in for strace: records how it was called, plays back the recorded trace, exits 0 as
    # an app that ran its audit session to the end does.
    calls = tmp_path / "calls.json"
    strace = _write_python_standin(
        tmp_path / "bin",
        "strace",
        f"""import json, os, shutil, sys
args = sys.argv[1:]
json.dump({{"args": args, "HOME": os.environ.get("HOME"), "audit": os.environ.get("RAGON_APP_AUDIT"),
           "bin": os.environ.get("RAGON_BIN"), "CODEX_HOME": os.environ.get("CODEX_HOME"),
           "preview": os.environ.get("RAGON_APP_AUDIT_PREVIEW")}}, open({str(calls)!r}, "w"))
shutil.copy({os.fspath(Path(FIXTURES, "exec_pass.strace"))!r}, args[args.index("-o") + 1])
# The app's preview tab loads the audit's page and runs its script and its frames' (unless told not to).
if not os.environ.get("NO_PREVIEW"):
    import urllib.request
    for path in {("seen", *(f"seen-{name}" for name in FRAMES))!r}:
        urllib.request.urlopen(os.environ["RAGON_APP_AUDIT_PREVIEW"] + path, timeout=5).read()
""",
    )
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("DISPLAY", ":99")
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    code = EgressAudit.run(
        ragon_bin="/opt/ragon",
        vllm_host="http://localhost:8000",
        app=True,
        app_bin="/opt/Ragon",
    )
    out = capsys.readouterr().out
    assert code == 0 and "✅ Egress audit: pass" in out and "desktop app session" in out
    call = json.loads(calls.read_text(encoding="utf-8"))
    # No argument, as `ragon app` starts it: the one window, on Ask.
    assert call["args"][-1] == "/opt/Ragon"
    assert call["audit"] == "40" and call["bin"] == "/opt/ragon"
    # Chromium's profile and the app's data folder land in the scratch home, never the user's.
    assert call["HOME"] != str(Path("~").expanduser()) and call["HOME"].endswith("home-dir")
    assert call["CODEX_HOME"] != str(tmp_path / "codex-home")
    assert EgressAudit.allowed_ports("http://localhost:8000", "app") == EgressAudit.allowed_ports(
        "http://localhost:8000"
    ) | {3100: "local node monitor"}
    # The preview tab under audit (DESKTOP_PARITY §5): the audit's own loopback page, reported.
    assert call["preview"].startswith("http://127.0.0.1:")
    assert "Preview tab: the audit's page loaded and ran" in out
    # A preview that never loaded the page proves nothing: the trace failed.
    monkeypatch.setenv("NO_PREVIEW", "1")
    assert (
        EgressAudit.run(
            ragon_bin="/opt/ragon",
            vllm_host="http://localhost:8000",
            app=True,
            app_bin="/opt/Ragon",
        )
        == 2
    )
    assert "the preview tab never loaded the audit's page" in capsys.readouterr().out


def test_the_desktop_app_needs_a_display_and_a_build(monkeypatch, capsys):
    if __import__("shutil").which("strace") is None:
        pytest.skip("strace is not installed here")
    monkeypatch.delenv("DISPLAY", raising=False)
    monkeypatch.delenv("WAYLAND_DISPLAY", raising=False)
    assert (
        EgressAudit.run(
            ragon_bin="/opt/ragon", vllm_host="http://x", app=True, app_bin="/opt/Ragon"
        )
        == 2
    )
    assert "needs a display" in capsys.readouterr().out
    monkeypatch.setattr(EgressAudit, "app_executable", classmethod(lambda cls: None))
    assert EgressAudit.run(ragon_bin="/opt/ragon", vllm_host="http://x", app=True) == 2
    assert "ragon-admin desktop build" in capsys.readouterr().out


# -- route lookups ---------------------------------------------------------------------------------
# Recorded from the desktop app: Chromium's IPv6 reachability check, a UDP connect
# to Google's resolver address that fails here (no IPv6 route) and is never followed by a payload.
# The loopback connect is one to the model server on 8000.
CHROMIUM_PROBE = (
    "2628928 connect(23<UDPv6:[10868489]>, {sa_family=AF_INET6, sin6_port=htons(443), sin6_flowinfo=htonl(0), "
    'inet_pton(AF_INET6, "2001:4860:4860::8888", &sin6_addr), sin6_scope_id=0}, 28) = -1 ENETUNREACH (Network is unreachable)\n'  # noqa: E501
    '2628930 connect(24<TCP:[10873001]>, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = -1 EINPROGRESS (Operation now in progress)\n'  # noqa: E501
    '2628931 execve("/opt/Ragon", ["/opt/Ragon", "--type=utility"], 0xffff /* 40 vars */) = 0\n'
)


def test_a_udp_connect_with_nothing_sent_is_a_route_lookup_not_a_destination():
    trace = StraceParser.parse(CHROMIUM_PROBE)
    assert trace.route_lookups == {"[2001:4860:4860::8888]:443": 1}
    assert trace.destinations == {"127.0.0.1:8000": 1}
    allowed = EgressAudit.allowed_ports("http://localhost:8000", "app")
    verdict = EgressAudit.judge(trace, allowed, replied=True)
    assert verdict.status == PASS, verdict.problems
    lines = EgressAudit.render(trace, verdict, allowed)
    assert "Route lookups (UDP connect, nothing sent): [2001:4860:4860::8888]:443 (1x)" in lines


@pytest.mark.parametrize(
    ("address", "port"),
    [("127.0.0.1", 3000), ("192.0.2.1", 3100)],
)
def test_the_app_rejects_an_unrelated_local_port_or_off_machine_monitor(address, port):
    trace = StraceParser.parse(
        CHROMIUM_PROBE.replace("127.0.0.1", address).replace("htons(8000)", f"htons({port})")
    )
    verdict = EgressAudit.judge(
        trace, EgressAudit.allowed_ports("http://localhost:8000", "app"), replied=True
    )
    assert verdict.status == FAIL
    assert f"connected to {address}:{port}" in verdict.problems[0]


@pytest.mark.parametrize(
    "payload",
    [
        # write() on the connected socket, still labelled by inode...
        '2628928 write(23<UDPv6:[10868489]>, "x", 1) = 1',
        # ...or labelled with its peer once strace can read it, via send().
        '2628929 sendto(23<UDPv6:[[2a00::5]:40000->[2001:4860:4860::8888]:443]>, "x", 1, 0, NULL, 0) = 1',
    ],
)
def test_a_payload_on_that_socket_makes_it_a_destination_again(payload):
    text = (
        CHROMIUM_PROBE.replace("= -1 ENETUNREACH (Network is unreachable)", "= 0") + payload + "\n"
    )
    trace = StraceParser.parse(text)
    assert trace.destinations.get("[2001:4860:4860::8888]:443") == 1
    verdict = EgressAudit.judge(
        trace, EgressAudit.allowed_ports("http://localhost:8000", "app"), replied=True
    )
    assert verdict.status == FAIL and "not on this machine" in verdict.problems[0]


def test_without_socket_labels_every_connect_is_still_a_destination():
    unlabelled = CHROMIUM_PROBE.replace("23<UDPv6:[10868489]>", "23").replace(
        "24<TCP:[10873001]>", "24"
    )
    trace = StraceParser.parse(unlabelled)
    assert trace.route_lookups == {} and "[2001:4860:4860::8888]:443" in trace.destinations


def test_a_tcp_connect_is_never_a_route_lookup():
    tcp = CHROMIUM_PROBE.replace("UDPv6", "TCPv6")
    trace = StraceParser.parse(tcp)
    assert trace.route_lookups == {} and "[2001:4860:4860::8888]:443" in trace.destinations


def test_a_labelled_resolver_socket_still_yields_its_query_names():
    # With -yy the descriptor's label changes between connect and send (inode, then the peer);
    # the resolver socket is still the same descriptor.
    query = "\\x12\\x34\\x01\\x00\\x00\\x01\\x00\\x00\\x00\\x00\\x00\\x00\\x07example\\x03com\\x00\\x00\\x01\\x00\\x01"
    text = (
        '5 connect(7<UDP:[555]>, {sa_family=AF_INET, sin_port=htons(53), sin_addr=inet_addr("127.0.0.53")}, 16) = 0\n'
        f'5 sendmmsg(7<UDP:[127.0.0.1:40000->127.0.0.53:53]>, [{{msg_hdr={{msg_name=NULL, msg_namelen=0, msg_iov=[{{iov_base="{query}", iov_len=29}}], msg_iovlen=1, msg_controllen=0, msg_flags=0}}, msg_len=29}}], 1, MSG_NOSIGNAL) = 1\n'  # noqa: E501
    )
    trace = StraceParser.parse(text)
    assert trace.dns_names == {"example.com": 1} and trace.destinations == {}


# -- declared exceptions ---------------------------------------------------------------------------


def _fake_units(monkeypatch, enabled_units):
    """Systemctl answers is-enabled for the given units only; every call is recorded."""
    calls = []

    def fake_run(command, **kwargs):
        calls.append(command)
        return subprocess.CompletedProcess(command, 0 if command[-1] in enabled_units else 1)

    monkeypatch.setattr(
        "dreamference.audit.egress_audit.shutil.which", lambda name: "/usr/bin/" + name
    )
    monkeypatch.setattr("dreamference.audit.egress_audit.subprocess.run", fake_run)
    # No further Signal bridge unless a test makes one (the real /etc and /run dirs are never read).
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", "/nonexistent/systemd/system")
    monkeypatch.setattr(EgressAudit, "SYSTEMD_RUNTIME_DIR", "/nonexistent/run/systemd/system")
    return calls


def _chat_files(monkeypatch, tmp_path, files):
    home = tmp_path / "ragon"
    (home / "chat").mkdir(parents=True)
    for name, value in files.items():
        (home / "chat" / name).write_text(json.dumps(value), encoding="utf-8")
    monkeypatch.setenv("CODEX_HOME", str(home))


def test_with_every_bridge_off_nothing_is_declared_and_only_reads_are_made(monkeypatch, tmp_path):
    # The default: no messenger is set up, so the report names nothing.
    _chat_files(monkeypatch, tmp_path, {})
    calls = _fake_units(monkeypatch, set())
    assert EgressAudit.declared_exceptions() == []
    assert calls and all(command[0] == "systemctl" and "is-enabled" in command for command in calls)


@pytest.mark.parametrize("systemd", [True, False])
@pytest.mark.parametrize("role", ["primary", "secondary"])
def test_the_nodes_a_placing_gate_dials_are_declared(monkeypatch, tmp_path, role, systemd):
    from dreamference.vllm_server import model_gate

    _chat_files(monkeypatch, tmp_path, {})
    _fake_units(monkeypatch, set())
    if not systemd:
        monkeypatch.setattr("dreamference.audit.egress_audit.shutil.which", lambda name: None)
        monkeypatch.setattr(
            EgressAudit, "supervised_telegram_running", classmethod(lambda cls: False)
        )
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path)
    assert EgressAudit.declared_exceptions() == [], "no placement.json: the gate dials nobody"
    other = {"node_id": "node-b", "host": "192.168.1.20", "port": 8000, "ca_file": "ca.pem"}
    pair = {"key": "ab" * 32}
    document = {"node_id": "node-a", "role": role}
    if role == "primary":
        document["peers"] = [{**other, **pair}]
    else:
        document |= {"primary": other, **pair}
    (tmp_path / "placement.json").write_text(json.dumps(document), encoding="utf-8")
    [line] = EgressAudit.declared_exceptions()
    assert "node node-b at 192.168.1.20:8000" in line and pair["key"] not in line
    assert "NOT on the local network" not in line and "a local network or overlay address" in line
    away = json.dumps(document).replace("192.168.1.20", "8.8.8.8")
    (tmp_path / "placement.json").write_text(away, encoding="utf-8")
    [line] = EgressAudit.declared_exceptions()
    assert "node node-b at 8.8.8.8:8000" in line and "not an allowed exception" in line
    assert "the gate dials" not in line
    named = json.dumps(document).replace("192.168.1.20", "primary.example.com")
    (tmp_path / "placement.json").write_text(named, encoding="utf-8")
    [line] = EgressAudit.declared_exceptions()
    assert "node node-b at primary.example.com:8000" in line
    assert "did not look it up" in line and "allowed exception only while it resolves" in line
    (tmp_path / "placement.json").write_text("{", encoding="utf-8")
    assert EgressAudit.declared_exceptions() == [], "an unusable file places nothing"


def test_an_enabled_signal_bridge_is_named_not_passed_over(monkeypatch, tmp_path):
    _chat_files(monkeypatch, tmp_path, {})
    calls = _fake_units(monkeypatch, {"ragon-signal.service"})
    lines = EgressAudit.declared_exceptions()
    assert (
        len(lines) == 1
        and "Signal bridge enabled" in lines[0]
        and "`ragon signal remove`" in lines[0]
    )
    assert ["systemctl", "is-enabled", "--quiet", "ragon-signal.service"] in calls


def test_the_chat_bridge_is_named_only_with_telegram_set_up(monkeypatch, tmp_path):
    # The unit alone, with Matrix only, talks to loopback: not an exception by itself.
    _chat_files(monkeypatch, tmp_path, {"matrix.json": {"user_id": "@ragon:x"}})
    calls = _fake_units(monkeypatch, {"ragon-chat.service"})
    assert EgressAudit.declared_exceptions() == []
    assert ["systemctl", "--user", "is-enabled", "--quiet", "ragon-chat.service"] in calls
    _chat_files(
        monkeypatch, tmp_path / "t", {"telegram.json": {"token": "123:secret", "users": []}}
    )
    lines = EgressAudit.declared_exceptions()
    assert len(lines) == 1 and "Telegram bridge enabled" in lines[0]
    assert "123:secret" not in lines[0], "the token is never printed"


def test_the_chat_bridge_is_named_with_discord_set_up(monkeypatch, tmp_path):
    discord = {"token": "MTIz.discord-secret", "application_id": "123", "users": {}}
    _chat_files(monkeypatch, tmp_path, {"discord.json": discord})
    _fake_units(monkeypatch, set())
    assert EgressAudit.declared_exceptions() == [], "set up but not started: no bridge runs"
    _fake_units(monkeypatch, {"ragon-chat.service"})
    lines = EgressAudit.declared_exceptions()
    assert len(lines) == 1 and "Discord bridge enabled" in lines[0]
    assert "`ragon chat discord off`" in lines[0]
    assert "discord-secret" not in lines[0], "the token is never printed"
    both = {"telegram.json": {"token": "t"}, "discord.json": {"token": "d"}}
    _chat_files(monkeypatch, tmp_path / "both", both)
    names = [line.split(" bridge enabled")[0] for line in EgressAudit.declared_exceptions()]
    assert names == ["Telegram", "Discord"]


def test_kakao_wechat_wecom_are_declared_only_when_on(monkeypatch, tmp_path):
    _fake_units(monkeypatch, {"ragon-chat.service"})
    _chat_files(
        monkeypatch, tmp_path / "off", {"telegram.json": {}, "wechat.json": {"enabled": False}}
    )
    assert EgressAudit.declared_exceptions() == [], "none by default"
    _chat_files(
        monkeypatch, tmp_path / "wechat", {"wechat.json": {"enabled": True, "token": "s3cret"}}
    )
    lines = EgressAudit.declared_exceptions()
    assert len(lines) == 1 and lines[0].startswith("WeChat (Tencent iLink reads the messages)")
    assert "s3cret" not in lines[0]
    every = {n: {"enabled": True} for n in ("kakao.json", "wechat.json", "wecom.json")}
    _chat_files(monkeypatch, tmp_path / "all", every)
    got = [line.split(" enabled (")[0] for line in EgressAudit.declared_exceptions()]
    assert got == [
        "KakaoTalk (Kakao reads the messages; inbound via hooks.<domain>)",
        "WeChat (Tencent iLink reads the messages)",
        "WeCom (Tencent reads the messages)",
    ]
    _fake_units(monkeypatch, set())
    assert EgressAudit.declared_exceptions() == [], "set up but the chat unit is off"


def _dns_trace(*names):
    trace = EgressTrace()
    trace.dns_servers = {"10.0.0.1:53": 1}
    trace.dns_names = dict.fromkeys(names, 1)
    trace.processes = {"ragon": 1}
    return trace


def test_with_discord_on_exactly_its_hosts_pass_the_audit(monkeypatch, tmp_path):
    from dreamference.audit.egress_audit import DISCORD_HOSTS

    _chat_files(monkeypatch, tmp_path, {"discord.json": {"token": "d"}})
    _fake_units(monkeypatch, {"ragon-chat.service"})
    hosts = EgressAudit.discord_hosts()
    assert hosts == DISCORD_HOSTS
    assert EgressAudit.judge(_dns_trace(*hosts), {}, True, hosts).status == PASS
    other = EgressAudit.judge(_dns_trace("discord.com", "example.org"), {}, True, hosts)
    assert other.status == FAIL and "example.org" in other.problems[0]
    line = EgressAudit.declared_exceptions()[0]
    assert "Discord bridge enabled" in line and "gateway.discord.gg" in line


def test_with_discord_off_a_connection_to_its_hosts_fails_the_audit(monkeypatch, tmp_path):
    _chat_files(monkeypatch, tmp_path, {"discord.json": {"token": "d"}})
    _fake_units(monkeypatch, set())
    assert EgressAudit.discord_hosts() == ()
    verdict = EgressAudit.judge(_dns_trace("discord.com"), {}, True, EgressAudit.discord_hosts())
    assert verdict.status == FAIL and "discord.com" in verdict.problems[0]


def test_the_matrix_homeserver_is_named_with_its_push_setting(monkeypatch, tmp_path):
    _chat_files(
        monkeypatch, tmp_path, {"matrix-admin.json": {"server_name": "n.ts.net", "push": False}}
    )
    _fake_units(monkeypatch, {"ragon-matrix-proxy.socket"})
    lines = EgressAudit.declared_exceptions()
    assert (
        len(lines) == 1
        and "Matrix homeserver enabled" in lines[0]
        and "tailscale serve" in lines[0]
    )
    assert "no route out" in lines[0]
    _chat_files(
        monkeypatch,
        tmp_path / "p",
        {"matrix-admin.json": {"server_name": "n.ts.net", "push": True}},
    )
    assert "push notifications" in EgressAudit.declared_exceptions()[0]


def test_every_bridge_on_is_three_lines(monkeypatch, tmp_path):
    _chat_files(
        monkeypatch,
        tmp_path,
        {"telegram.json": {"token": "t"}, "matrix-admin.json": {"push": False}},
    )
    _fake_units(
        monkeypatch,
        {"ragon-signal.service", "ragon-chat.service", "ragon-matrix-proxy.socket"},
    )
    assert [line.split(" ")[0] for line in EgressAudit.declared_exceptions()] == [
        "Signal",
        "Telegram",
        "Matrix",
    ]


def test_each_further_signal_bridge_that_is_enabled_is_named(monkeypatch, tmp_path):
    # SIGNAL §18: one line per enabled instance, found by its enablement link; a disabled one
    # (a link left behind, `is-enabled` false) gives none.
    _chat_files(monkeypatch, tmp_path, {})
    calls = _fake_units(
        monkeypatch,
        {
            "ragon-signal.service",
            "ragon-signal@work.service",
            "ragon-signal@home.service",
        },
    )
    wants = tmp_path / "systemd" / "multi-user.target.wants"
    wants.mkdir(parents=True)
    for name in ("work", "home", "old"):
        (wants / f"ragon-signal@{name}.service").write_text("", encoding="utf-8")
    (wants / "ragon-chat.service").write_text("", encoding="utf-8")
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", str(tmp_path / "systemd"))
    lines = EgressAudit.declared_exceptions()
    signal_lines = [line for line in lines if line.startswith("Signal")]
    assert len(signal_lines) == 3, lines
    assert "Signal bridge `home` enabled (ragon-signal@home.service)" in signal_lines[1]
    assert "`ragon signal remove --name work`" in signal_lines[2]
    assert not any("old" in line for line in lines)
    assert ["systemctl", "is-enabled", "--quiet", "ragon-signal@old.service"] in calls


def test_egress_audit_signal_instances_skips_a_wants_dir_it_cannot_read(monkeypatch, tmp_path):
    # A `.wants` entry whose own listing fails (OSError) is skipped, not fatal: the readable
    # target's bridges are still found.
    systemd = tmp_path / "systemd"
    readable = systemd / "user.target.wants"
    readable.mkdir(parents=True)
    (readable / "ragon-signal@work.service").write_text("", encoding="utf-8")
    unreadable = systemd / "multi-user.target.wants"
    unreadable.mkdir()

    real_iterdir = Path.iterdir

    def flaky_iterdir(self):
        if self == unreadable:
            raise OSError("vanished")
        return real_iterdir(self)

    monkeypatch.setattr(Path, "iterdir", flaky_iterdir)
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", str(systemd))
    assert EgressAudit._signal_instances() == ["work"]


# -- image search in the --web session (ASK §9, §19.6) ---------------------------------------------


def test_the_image_search_service_is_on_the_allowlist_of_every_session():
    for session in ("exec", "tui", "app", "web"):
        assert (
            EgressAudit.allowed_ports("http://localhost:8000", session)[8768]
            == "image search service"
        )
    trace = StraceParser.parse(CHROMIUM_PROBE.replace("htons(8000)", "htons(8768)"))
    assert (
        EgressAudit.judge(
            trace, EgressAudit.allowed_ports("http://localhost:8000", "web"), replied=True
        ).status
        == PASS
    )


# A `ragon-admin` from an installation without `images mcp`: what `~/.local/bin/ragon-admin` was on
# Main's environment, while the audit ran Phase C's code.
STALE_ADMIN = """#!/bin/sh
echo "ragon-admin: error: argument command: invalid choice: 'images' (choose from 'init', 'run')" >&2
exit 2
"""


def _image_search_set_up(tmp_path, monkeypatch):
    from dreamference.chat import image_search_sidecar

    secret = tmp_path / "image-search" / "secret"
    secret.parent.mkdir()
    secret.write_text("s3cret", encoding="utf-8")
    monkeypatch.setattr(image_search_sidecar, "IMAGE_SEARCH_SECRET_FILE", str(secret))
    store = tmp_path / "store"
    store.mkdir()
    monkeypatch.setattr(image_search_sidecar, "IMAGE_STORE_DIR", str(store))
    # The link `codex build` made, to an installation that cannot serve the tool: never used.
    link = tmp_path / "installed" / "ragon-admin"
    link.parent.mkdir()
    link.write_text(STALE_ADMIN, encoding="utf-8")
    link.chmod(0o755)
    real_link = os.fspath(Path("~/.local/bin/ragon-admin").expanduser())
    Path(Path(real_link).parent).mkdir(exist_ok=True, parents=True)
    Path(real_link).symlink_to(link)
    return store


def _web_stand_ins(tmp_path, monkeypatch, answer: str):
    """A traced `ragon web serve` and a stand-in `ragon web ask`.

    The serve only says it listens; the ask records each
    question and what the scratch home held, and answers `answer` to the image question.
    """
    strace = _write_python_standin(
        tmp_path / "bin",
        "strace",
        f"""import os, shutil, signal, sys, time
args = sys.argv[1:]
shutil.copy({os.fspath(Path(FIXTURES, "exec_pass.strace"))!r}, args[args.index("-o") + 1])
web = os.path.join(os.environ["CODEX_HOME"], "web")
os.makedirs(web, exist_ok=True)
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
open(os.path.join(web, "server.json"), "w").write("{{}}")
time.sleep(60)
""",
    )
    asked = tmp_path / "asked.jsonl"
    ragon = _write_python_standin(
        tmp_path,
        "ragon",
        f"""import json, os, sys
home = os.environ["HOME"]
config = os.path.join(home, ".config", "dreamference")
admin = os.path.join(home, ".local", "bin", {ADMIN_BIN_NAME!r})
with open({str(asked)!r}, "a") as out:
    out.write(json.dumps({{"prompt": sys.argv[-1], "node": os.path.isfile(os.path.join(config, "node-id")),
                          "secret": open(os.path.join(config, "image-search", "secret")).read(),
                          "admin_is_link": os.path.islink(admin)}}) + "\\n")
print({answer!r} if "image_search" in sys.argv[-1] else "pong")
""",
    )
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    return ragon, asked


def test_the_web_audit_asks_an_image_search_question_where_image_search_is_set_up(
    tmp_path, monkeypatch, capsys
):
    store = _image_search_set_up(tmp_path, monkeypatch)
    (store / "0123456789abcdef.jpg").write_bytes(b"\xff\xd8\xff")
    ragon, asked = _web_stand_ins(
        tmp_path, monkeypatch, "![A petrel](/images/0123456789abcdef.jpg)"
    )
    code = EgressAudit.run(ragon_bin=str(ragon), vllm_host="http://localhost:8000", web=True)
    out = capsys.readouterr().out
    assert (
        code == 0
        and "Image search turn: answered with an image from the image search service (0123456789abcdef.jpg)"
        in out
    )
    rows = [json.loads(line) for line in asked.read_text(encoding="utf-8").splitlines()]
    assert [row["prompt"] for row in rows] == ["Reply with exactly: pong", IMAGE_PROMPT]
    assert all(
        row["node"] and row["secret"] == "s3cret" and not row["admin_is_link"] for row in rows
    )


def test_the_session_gets_the_tool_server_of_the_code_under_audit_not_the_installed_link(
    tmp_path, monkeypatch
):
    # The earlier finding: the scratch home's `ragon-admin` was a link to `~/.local/bin/ragon-admin`,
    # main's environment, which has no `images mcp`; Codex could not start the server, the model
    # answered without an image and the sidecar was never asked. Started as Codex starts it, the
    # laid-out one must list the tool (no connection is made for `tools/list`).
    _image_search_set_up(tmp_path, monkeypatch)
    user_home = tmp_path / "user"
    assert EgressAudit.prepare_image_search(str(user_home)) is True
    admin = user_home / ".local" / "bin" / ADMIN_BIN_NAME
    env = dict(os.environ, HOME=str(user_home), PYTHONPATH="/nonexistent")
    done = subprocess.run(
        [str(admin), "images", "mcp"],
        input='{"jsonrpc":"2.0","id":1,"method":"tools/list"}\n',
        capture_output=True,
        text=True,
        env=env,
        timeout=60,
        check=False,
    )
    assert done.returncode == 0, done.stderr
    assert [tool["name"] for tool in json.loads(done.stdout)["result"]["tools"]] == ["image_search"]
    assert not admin.is_symlink()
    assert EgressAudit.image_tool_problem(str(user_home), env) == ""


def test_a_tool_server_that_cannot_start_is_named_and_the_question_not_asked(
    tmp_path, monkeypatch, capsys
):
    _image_search_set_up(tmp_path, monkeypatch)

    def stale(cls, path):
        if os.name == "nt":
            target = Path(path)
            made = _write_python_standin(
                target.parent,
                target.stem,
                "import sys\n"
                'sys.stderr.write("ragon-admin: error: argument command: invalid choice: '
                "'images' (choose from 'init', 'run')\\n\")\n"
                "sys.exit(2)\n",
            )
            if made != target:
                made.replace(target)
            return
        with Path(path).open("w") as handle:
            handle.write(STALE_ADMIN)
        Path(path).chmod(0o755)

    monkeypatch.setattr(EgressAudit, "write_admin", classmethod(stale))
    ragon, asked = _web_stand_ins(tmp_path, monkeypatch, "A petrel is a seabird.")
    code = EgressAudit.run(ragon_bin=str(ragon), vllm_host="http://localhost:8000", web=True)
    out = capsys.readouterr().out
    assert code == 0, "the egress verdict does not depend on the image turn"
    assert "Image search turn: not asked: the image_search tool's server would not start" in out
    assert "invalid choice: 'images'" in out and "exit 2" in out
    assert [
        json.loads(line)["prompt"] for line in asked.read_text(encoding="utf-8").splitlines()
    ] == ["Reply with exactly: pong"]


@pytest.mark.parametrize(
    "answer, stored, expected",
    [
        ("A petrel is a seabird.", False, "answered, without an image"),
        (
            "![A petrel](/images/0123456789abcdef.jpg)",
            False,
            "answered with an image line, but 0123456789abcdef.jpg is not in the image search store: the service did not answer it",  # noqa: E501
        ),
        (
            "![A petrel](/images/0123456789abcdef.jpg)",
            True,
            "answered with an image from the image search service (0123456789abcdef.jpg); the image search service stored 1 new image",  # noqa: E501
        ),
    ],
)
def test_the_image_turn_is_judged_by_the_store_not_by_the_answer_alone(
    tmp_path, monkeypatch, answer, stored, expected
):
    store = _image_search_set_up(tmp_path, monkeypatch)

    def ask(argv, **kwargs):
        if stored:
            (store / "0123456789abcdef.jpg").write_bytes(b"\xff\xd8\xff")
        return subprocess.CompletedProcess(argv, 0, stdout=answer + "\n", stderr="")

    monkeypatch.setattr(subprocess, "run", ask)
    assert EgressAudit._image_turn("/x/ragon", 1, str(tmp_path), {}) == expected


def test_egress_audit_image_turn_an_ask_that_dies_without_a_word_says_no_answer(
    tmp_path, monkeypatch
):
    _image_search_set_up(tmp_path, monkeypatch)

    def ask(argv, **kwargs):
        if argv[1] == "web" and argv[2] == "ask":
            return subprocess.CompletedProcess(argv, 3, stdout="  \n", stderr="boom")
        raise AssertionError(f"an unexpected ask: {argv}")

    monkeypatch.setattr(subprocess, "run", ask)
    assert EgressAudit._image_turn("/x/ragon", 1, str(tmp_path), {}) == "no answer"


def test_egress_audit_image_turn_an_ask_that_cannot_start_says_no_answer(tmp_path, monkeypatch):
    _image_search_set_up(tmp_path, monkeypatch)

    def ask(argv, **kwargs):
        raise OSError("the client could not start")

    monkeypatch.setattr(subprocess, "run", ask)
    assert EgressAudit._image_turn("/x/ragon", 1, str(tmp_path), {}) == "no answer"


def test_without_image_search_the_turn_is_skipped_and_says_so(tmp_path, monkeypatch, capsys):
    from dreamference.chat import image_search_sidecar

    monkeypatch.setattr(image_search_sidecar, "IMAGE_SEARCH_SECRET_FILE", str(tmp_path / "absent"))
    assert EgressAudit.prepare_image_search(str(tmp_path / "home")) is False
    assert not (tmp_path / "home").exists()


def test_egress_audit_prepare_image_search_says_no_when_the_home_cannot_be_laid_out(
    tmp_path, monkeypatch
):
    # The scratch home cannot be laid out (an unreadable, or otherwise failing, home is the same
    # `OSError`): the turn is skipped instead of breaking the session.
    from dreamference.chat import image_search_sidecar

    secret = tmp_path / "image-search" / "secret"
    secret.parent.mkdir()
    secret.write_text("s3cret", encoding="utf-8")
    monkeypatch.setattr(image_search_sidecar, "IMAGE_SEARCH_SECRET_FILE", str(secret))
    monkeypatch.setattr(EgressAudit, "write_admin", classmethod(lambda cls, path: None))
    assert EgressAudit.prepare_image_search(str(tmp_path / "home")) is True
    assert (tmp_path / "home" / ".local" / "bin").is_dir()
    assert (tmp_path / "home" / ".config" / "dreamference" / "node-id").read_text(
        encoding="utf-8"
    ).strip() != ""
    assert (tmp_path / "home" / ".config" / "dreamference" / "image-search" / "secret").read_text(
        encoding="utf-8"
    ) == "s3cret"

    def failing(*_args, **_kwargs):
        raise OSError("no write access")

    monkeypatch.setattr(Path, "mkdir", failing)
    assert EgressAudit.prepare_image_search(str(tmp_path / "other")) is False


@pytest.mark.skipif(
    sys.platform == "win32", reason="strace-based egress audit is Linux-only by design"
)
def test_egress_audit_web_session_a_ask_that_never_completes_is_not_a_reply(
    tmp_path, monkeypatch, capsys
):
    # `subprocess.run` raising `TimeoutExpired` around the untraced `web ask` is the web
    # session's no-reply path: the session reports no answer, and the verdict says so.
    _image_search_set_up(tmp_path, monkeypatch)
    ragon = _web_stand_ins(tmp_path, monkeypatch, "pong")[0]
    real_run = subprocess.run

    def ask_times_out(argv, **kwargs):
        # Only the untraced client's asks time out: the one the web session asks and the one the
        # image turn asks; everything else (git, the tool probe) runs as it really would.
        if len(argv) > 2 and argv[1] == "web" and argv[2] == "ask":
            raise subprocess.TimeoutExpired(list(argv), 300)
        return real_run(argv, **kwargs)

    monkeypatch.setattr(subprocess, "run", ask_times_out)
    code = EgressAudit.run(ragon_bin=str(ragon), vllm_host="http://localhost:8000", web=True)
    out = capsys.readouterr().out
    # The question timed out, so the session answered nothing: the verdict is trace failed
    # for exactly that reason, and the image turn got no answer either.
    assert code == 2 and "Egress audit: trace failed" in out
    assert "the session produced no reply, so the trace shows nothing" in out
    assert "Image search turn: no answer" in out


def test_the_preview_page_reaches_for_the_internet_every_way_and_records_its_own_load():
    # DESKTOP_PARITY §5, Phase 3 item 4: the page `--app` opens in a preview tab must try each way
    # a page reaches out, so a pass means the preview's rules turned each away; it is on loopback
    # and says when its script ran.
    import urllib.request

    from dreamference.audit import PreviewPage
    from dreamference.audit.preview_page import FRAMES, PAGE

    for way in (
        'rel="dns-prefetch"',
        'rel="preconnect"',
        'rel="stylesheet" href="https://',
        '<script src="https://',
        '<img src="https://',
        'fetch("https://',
        ".click()",
    ):
        assert way in PAGE, way
    with PreviewPage() as page:
        assert page.url.startswith("http://127.0.0.1:")
        assert not page.loaded()
        with urllib.request.urlopen(page.url, timeout=5) as answer:
            assert b"egress audit's preview page" in answer.read()
        for path in ("seen", *(f"seen-{name}" for name in FRAMES)):
            urllib.request.urlopen(page.url + path, timeout=5).read()
        assert page.loaded()


def test_remote_access_is_named_with_its_box(monkeypatch, tmp_path):
    from dreamference.remote import RemoteSettings

    _chat_files(monkeypatch, tmp_path, {})
    calls = _fake_units(monkeypatch, {"ragon-remote-tunnel.service"})
    RemoteSettings.write(
        {"dns_name": "relay.example.org", "overlay_name": "ragon-x.netbird.selfhosted"}
    )
    lines = EgressAudit.declared_exceptions()
    assert (
        len(lines) == 1
        and lines[0].startswith("Remote access enabled")
        and "relay.example.org" in lines[0]
    )
    assert "`ragon-admin remote remove`" in lines[0]
    assert [
        "systemctl",
        "--user",
        "is-enabled",
        "--quiet",
        "ragon-remote-tunnel.service",
    ] in calls


def test_after_a_build_the_compatibility_mode_is_traced_when_new_sessions_start_in_it(
    after_build, monkeypatch
):
    _, runs = after_build
    monkeypatch.setenv("DREAMFERENCE_RAGON_COMPAT", "claude")
    assert EgressAudit.after_build(vllm_host="http://localhost:8000") == 0
    assert runs[-1] == {
        "tui": False,
        "write_json": True,
        "vllm_host": "http://localhost:8000",
        "compat": True,
    }
    assert len(runs) == 3


def test_the_mode_counts_as_on_from_the_variable_or_the_users_own_file_only(tmp_path):
    on = {"DREAMFERENCE_RAGON_COMPAT": "claude"}
    off = {"DREAMFERENCE_RAGON_COMPAT": "off"}
    assert CompatPrintSession.on_by_config(on, tmp_path)
    assert not CompatPrintSession.on_by_config(off, tmp_path)
    assert not CompatPrintSession.on_by_config({}, tmp_path)
    config = tmp_path / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text('ragon_compat = "claude"\n', encoding="utf-8")
    assert CompatPrintSession.on_by_config({}, tmp_path)
    assert not CompatPrintSession.on_by_config(off, tmp_path)
    config.write_text("ragon_compat = [\n", encoding="utf-8")
    assert not CompatPrintSession.on_by_config({}, tmp_path)


def test_the_compatibility_audit_runs_print_mode_in_a_repository_with_claude_codes_files(
    tmp_path, monkeypatch, capsys
):
    # A stand-in for strace playing `ragon --compat claude -p`: it records the command line and the
    # repository's files, plays back the recorded trace and prints a result message.
    calls = tmp_path / "calls.json"
    recorded = Path(FIXTURES) / "exec_pass.strace"
    strace = _write_python_standin(
        tmp_path / "bin",
        "strace",
        f"""import json, os, pathlib, shutil, sys
args = sys.argv[1:]
files = sorted(p.as_posix() for p in pathlib.Path(".").rglob("*") if p.is_file() and ".git" not in p.parts)
json.dump({{"args": args, "files": files}}, open({str(calls)!r}, "w"))
shutil.copy({str(recorded)!r}, args[args.index("-o") + 1])
print(json.dumps({{"type": "result", "subtype": "success", "is_error": False, "result": "pong"}}))
""",
    )
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    code = EgressAudit.run(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000", compat=True)
    out = capsys.readouterr().out
    assert (
        code == 0 and "✅ Egress audit: pass" in out and "compatibility-mode print session" in out
    )
    call = json.loads(calls.read_text(encoding="utf-8"))
    prompt = "Reply with exactly: pong"
    assert call["args"][9:] == [
        "/opt/ragon",
        "--compat",
        "claude",
        "-p",
        prompt,
        "--output-format",
        "json",
    ]
    fixture = (
        "CLAUDE.md",
        ".claude/settings.json",
        ".claude/commands/hello.md",
        ".claude/agents/reviewer.md",
        ".mcp.json",
    )
    for name in fixture:
        assert name in call["files"], call["files"]


def test_a_print_session_replied_only_with_a_successful_result(tmp_path):
    path = tmp_path / "out.json"
    init = '{"type":"system","subtype":"init"}'
    path.write_text(
        f'{init}\n{{"type":"result","is_error":false,"result":"pong"}}\n', encoding="utf-8"
    )
    assert CompatPrintSession.replied(path)
    path.write_text('{"type":"result","is_error":true,"errors":["no server"]}\n', encoding="utf-8")
    assert not CompatPrintSession.replied(path)
    path.write_text("not json\n", encoding="utf-8")
    assert not CompatPrintSession.replied(path)
    assert not CompatPrintSession.replied(tmp_path / "missing")


def test_the_compatibility_audit_trusts_its_repository_and_approves_only_the_stdio_server(
    tmp_path, monkeypatch
):
    """The fixture's stdio server is approved as a user would approve it, the remote one never."""
    calls = []

    def fake_run(command, **kwargs):
        calls.append((command, kwargs.get("cwd"), kwargs.get("env", {}).get("CODEX_HOME")))
        return subprocess.CompletedProcess(command, 0, b"", b"")

    monkeypatch.setattr("subprocess.run", fake_run)
    home = tmp_path / "home"
    home.mkdir()
    repo = tmp_path / "repo"
    repo.mkdir()
    command = ["strace", "-o", "t", "/opt/ragon", "--compat", "claude", "-p", "x"]
    CompatPrintSession.approve_fixture_server(command, repo, {"CODEX_HOME": str(home)})
    assert calls == [(["/opt/ragon", "compat", "mcp", "approve", "fixture"], repo, str(home))]
    assert 'trust_level = "trusted"' in (home / "config.toml").read_text(encoding="utf-8")
    CompatPrintSession.approve_fixture_server(
        ["/opt/ragon", "exec", "x"], repo, {"CODEX_HOME": str(home)}
    )
    assert len(calls) == 1, "only the compatibility session approves anything"


def test_every_address_a_sendmmsg_names_is_counted():
    # Only the first message's address was read: a batch that sent its second datagram elsewhere
    # left that destination out of the trace.
    def message(address, port):
        return (
            f"{{msg_hdr={{msg_name={{sa_family=AF_INET, sin_port=htons({port}), "
            f'sin_addr=inet_addr("{address}")}}, msg_namelen=16, msg_iov=[{{iov_base="x", iov_len=1}}], '
            f"msg_iovlen=1, msg_controllen=0, msg_flags=0}}, msg_len=1}}"
        )

    line = (
        f"5 sendmmsg(7<UDP:[1234]>, [{message('127.0.0.1', 9000)}, "
        f"{message('140.82.112.3', 443)}], 2, 0) = 2\n"
    )
    trace = StraceParser.parse(line)
    assert trace.destinations == {"127.0.0.1:9000": 1, "140.82.112.3:443": 1}


# How strace prints a sendmmsg another thread's line interrupted: the descriptor on the first line,
# the messages (decoded only once the call returns) on the `resumed` line.
INTERLEAVED_SENDMMSG = (
    "5 sendmmsg(7<UDP:[1234]>,  <unfinished ...>\n"
    '6 write(2</dev/null>, "x", 1) = 1\n'
    "5 <... sendmmsg resumed>[{msg_hdr={msg_name={sa_family=AF_INET, sin_port=htons(443), "
    'sin_addr=inet_addr("198.51.100.7")}, msg_namelen=16, msg_iov=[{iov_base="x", iov_len=1}], '
    "msg_iovlen=1, msg_controllen=0, msg_flags=0}, msg_len=1}], 1, 0) = 1\n"
)


@pytest.mark.parametrize("result", ["= 1", "= -1 EAGAIN (Resource temporarily unavailable)"])
def test_a_sendmmsg_whose_messages_are_on_its_resumed_line_is_a_destination(result):
    # The resumed line was not read at all: a batch sent off this machine left no destination and
    # the verdict passed. A failed send is still an attempt.
    trace = StraceParser.parse(INTERLEAVED_SENDMMSG.replace("= 1\n", f"{result}\n"))
    assert trace.destinations == {"198.51.100.7:443": 1} and trace.lines == 3
    assert EgressAudit.judge(trace, ALLOWED, replied=True).status == FAIL


@pytest.mark.parametrize("resumed", [True, False])
def test_an_interrupted_sendmmsg_on_a_route_lookup_socket_reaches_it_once(resumed):
    # On a connected socket the messages name no address: the payload is what moves the route
    # lookup to the destinations, once, whether or not strace printed the call's end.
    text = (
        "5 connect(7<UDP:[1234]>, {sa_family=AF_INET, sin_port=htons(443), "
        'sin_addr=inet_addr("198.51.100.7")}, 16) = 0\n'
        "5 sendmmsg(7<UDP:[1234]>,  <unfinished ...>\n"
    )
    if resumed:
        text += (
            "5 <... sendmmsg resumed>[{msg_hdr={msg_name=NULL, msg_namelen=0, "
            'msg_iov=[{iov_base="x", iov_len=1}], msg_iovlen=1, msg_controllen=0, msg_flags=0}, '
            "msg_len=1}], 1, 0) = 1\n"
        )
    trace = StraceParser.parse(text)
    assert trace.destinations == {"198.51.100.7:443": 1}


@pytest.mark.parametrize(
    "vllm_host, port",
    [
        ("localhost:8001", 8001),
        ("http://localhost:8001", 8001),
        ("https://localhost", 443),
        ("localhost", 80),
    ],
)
def test_the_model_servers_port_is_allowed_with_or_without_a_scheme(vllm_host, port):
    # Without `http://`, urlparse would read `localhost` as the scheme and find no port.
    assert EgressAudit.allowed_ports(vllm_host)[port] == "model server"


@pytest.mark.parametrize(
    "send",
    [
        # sendmsg names its destination in the message header.
        "5 sendmsg(7<UDP:[1234]>, {msg_name={sa_family=AF_INET, sin_port=htons(443), "
        'sin_addr=inet_addr("192.0.2.7")}, msg_namelen=16, msg_iov=[{iov_base="x", iov_len=1}], '
        "msg_iovlen=1, msg_controllen=0, msg_flags=0}, 0) = 1\n",
        # writev on a socket whose connect was only a route lookup sends to what it named.
        "5 connect(7<UDP:[1234]>, {sa_family=AF_INET, sin_port=htons(443), "
        'sin_addr=inet_addr("192.0.2.7")}, 16) = 0\n'
        '5 writev(7<UDP:[1234]>, [{iov_base="x", iov_len=1}], 1) = 1\n',
    ],
)
def test_a_payload_sent_with_sendmsg_or_writev_reaches_its_destination(send):
    trace = StraceParser.parse('5 execve("/bin/true", ["true"], 0x0 /* 1 var */) = 0\n' + send)
    assert trace.destinations == {"192.0.2.7:443": 1}
    assert EgressAudit.judge(trace, ALLOWED, replied=True).status == FAIL


QUERY = r"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x0baudit-probe\x07example\x03com\x00\x00\x01\x00\x01"


def test_a_query_on_a_resolver_socket_is_read_when_strace_splits_its_sendmmsg():
    # The descriptor is on the first line, the messages on the resumed one: only both together
    # say this is a query to the resolver the socket was connected to.
    trace = StraceParser.parse(
        "5 connect(7<UDP:[1234]>, {sa_family=AF_INET, sin_port=htons(53), "
        'sin_addr=inet_addr("127.0.0.53")}, 16) = 0\n'
        "5 sendmmsg(7<UDP:[127.0.0.1:40000->127.0.0.53:53]>,  <unfinished ...>\n"
        '6 write(2</dev/null>, "x", 1) = 1\n'
        "5 <... sendmmsg resumed>[{msg_hdr={msg_name=NULL, msg_namelen=0, "
        f'msg_iov=[{{iov_base="{QUERY}", iov_len=40}}], msg_iovlen=1, msg_controllen=0, msg_flags=0}}, '
        "msg_len=40}], 1, 0) = 1\n"
    )
    assert trace.dns_names == {"audit-probe.example.com": 1}


def test_a_query_in_a_later_message_of_a_sendmmsg_is_read():
    trace = StraceParser.parse(
        "5 sendmmsg(7<UDP:[1234]>, [{msg_hdr={msg_name={sa_family=AF_INET, sin_port=htons(443), "
        'sin_addr=inet_addr("192.0.2.7")}, msg_namelen=16, msg_iov=[{iov_base="x", iov_len=1}], '
        "msg_iovlen=1, msg_controllen=0, msg_flags=0}, msg_len=1}, "
        '{msg_hdr={msg_name={sa_family=AF_INET, sin_port=htons(53), sin_addr=inet_addr("127.0.0.53")}, '
        f'msg_namelen=16, msg_iov=[{{iov_base="{QUERY}", iov_len=40}}], msg_iovlen=1, msg_controllen=0, '
        "msg_flags=0}, msg_len=40}], 2, 0) = 2\n"
    )
    assert trace.destinations == {"192.0.2.7:443": 1} and trace.dns_servers == {"127.0.0.53:53": 1}
    assert trace.dns_names == {"audit-probe.example.com": 1}


def test_a_failed_execve_that_strace_split_is_not_a_program_that_ran():
    trace = StraceParser.parse(
        '5 execve("/usr/bin/git", ["git", "fetch"], 0x0 /* 1 var */ <unfinished ...>\n'
        '6 write(2</dev/null>, "x", 1) = 1\n'
        "5 <... execve resumed>) = -1 ENOENT (No such file or directory)\n"
    )
    assert trace.processes == {} and trace.networked_git == []
    assert EgressAudit.judge(trace, ALLOWED, replied=True).status == TRACE_FAILED


def test_strace_parser_read_execve_without_string_literals_counts_nothing():
    # strace -s 0 (or a truncated read) prints execve without its argv strings; the parser
    # reads nothing, so the process is not counted as having run.
    trace = EgressTrace()
    StraceParser._read_execve("execve(0x7ffe0000, 0x7ffe0008, 0x0 /* 1 var */) = 0", trace)
    assert trace.processes == {} and trace.networked_git == []
    parsed = StraceParser.parse("5 execve(0x7ffe0000, 0x7ffe0008, 0x0) = 0\n")
    assert parsed.processes == {} and parsed.networked_git == []


TO_RESOLVER = '5 connect({fd}, {{sa_family=AF_INET, sin_port=htons(53), sin_addr=inet_addr("127.0.0.53")}}, 16) = 0\n'


@pytest.mark.parametrize(
    "fd, reconnect, destinations",
    [
        # A UDP socket connected again only looks up a route; the payload then reaches it.
        (
            "7<UDP:[1234]>",
            '{sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("192.0.2.7")}',
            {"192.0.2.7:443": 1},
        ),
        (
            "7",
            '{sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("192.0.2.7")}',
            {"192.0.2.7:443": 1},
        ),
        ("7", '{sa_family=AF_UNIX, sun_path="/run/x.sock"}', {}),
    ],
)
def test_a_socket_connected_away_from_the_resolver_sends_it_no_query(fd, reconnect, destinations):
    sent = "7<UDP:[127.0.0.1:40000->192.0.2.7:443]>" if "UDP" in fd else "7"
    trace = StraceParser.parse(
        TO_RESOLVER.format(fd=fd)
        + f"5 connect({fd}, {reconnect}, 16) = 0\n"
        + f'5 sendto({sent}, "{QUERY}", 40, MSG_NOSIGNAL, NULL, 0) = 40\n'
    )
    assert trace.dns_servers == {"127.0.0.53:53": 1} and trace.dns_names == {}
    assert trace.destinations == destinations


@pytest.mark.parametrize(
    "send",
    [
        f'write(7<UDP:[127.0.0.1:40000->127.0.0.53:53]>, "{QUERY}", 40) = 40',
        f'writev(7<UDP:[127.0.0.1:40000->127.0.0.53:53]>, [{{iov_base="{QUERY}", iov_len=40}}], 1) = 40',
    ],
)
def test_a_query_written_on_a_socket_connected_to_the_resolver_is_read(send):
    # Go's resolver connects a UDP socket and write()s its query: the name is what the report shows.
    trace = StraceParser.parse(TO_RESOLVER.format(fd="7<UDP:[555]>") + f"5 {send}\n")
    assert trace.dns_names == {"audit-probe.example.com": 1}
    assert trace.dns_servers == {"127.0.0.53:53": 1} and trace.destinations == {}


@pytest.mark.parametrize(
    "send",
    [
        f'write(8<TCP:[127.0.0.1:40001->127.0.0.53:53]>, "{QUERY}", 40) = 40',
        f'writev(8<TCP:[127.0.0.1:40001->127.0.0.53:53]>, [{{iov_base="{QUERY}", iov_len=40}}], 1) = 40',
    ],
)
def test_bytes_written_on_a_stream_to_the_resolver_are_not_read_as_a_datagram(send):
    # A query over TCP comes after a two-byte length, and a stream's write is no datagram.
    trace = StraceParser.parse(TO_RESOLVER.format(fd="8<TCP:[556]>") + f"5 {send}\n")
    assert trace.dns_servers == {"127.0.0.53:53": 1} and trace.dns_names == {}


def test_a_udp_connect_on_a_socket_already_connected_is_a_destination():
    # Only a socket that is not connected yet (its label an inode) can be a route lookup.
    trace = StraceParser.parse(
        "5 connect(7<UDP:[127.0.0.1:40000->192.0.2.8:443]>, {sa_family=AF_INET, sin_port=htons(443), "
        'sin_addr=inet_addr("192.0.2.7")}, 16) = 0\n'
    )
    assert trace.destinations == {"192.0.2.7:443": 1} and trace.route_lookups == {}


BUS_LOOKUP = (
    '5 sendmsg(9<UNIX-STREAM:[600->601]>, {msg_name=NULL, msg_namelen=0, msg_iov=[{iov_base="l\\1\\0\\1'
    "\\30\\0\\0\\0\\1\\0\\0\\0\\240\\0\\0\\0\\1\\1o\\0\\31\\0\\0\\0/org/freedesktop/resolve1\\0\\6\\1s\\0"
    '\\30\\0\\0\\0org.freedesktop.resolve1\\0\\3\\1s\\0\\17\\0\\0\\0ResolveHostname\\0", iov_len=176}], '
    "msg_iovlen=1, msg_controllen=0, msg_flags=0}, MSG_NOSIGNAL) = 176\n"
)


@pytest.mark.parametrize(
    "line, socket",
    [
        (
            '5 connect(7<UNIX-STREAM:[500]>, {sa_family=AF_UNIX, sun_path="/run/avahi-daemon/socket"}, 110) = 0\n',
            "/run/avahi-daemon/socket",
        ),
        (
            '5 connect(7<UNIX-STREAM:[500]>, {sa_family=AF_UNIX, sun_path="/run/systemd/resolve/io.systemd.Resolve"}, '
            "110) = 0\n",
            "/run/systemd/resolve/io.systemd.Resolve",
        ),
        (BUS_LOOKUP, "org.freedesktop.resolve1 on the D-Bus"),
        (BUS_LOOKUP.replace("resolve1", "Avahi"), "org.freedesktop.Avahi on the D-Bus"),
    ],
)
def test_a_lookup_through_a_local_resolver_socket_fails_and_names_the_socket(line, socket):
    # nss-mdns and nss-resolve ask avahi or systemd-resolved over a unix socket or the system bus,
    # and those resolve the name on the network: no DNS packet is ever traced, so this passed.
    trace = StraceParser.parse(line + '5 execve("/opt/ragon", ["ragon"], 0x0 /* 1 vars */) = 0\n')
    assert trace.local_resolvers == {socket: 1}
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert verdict.status == FAIL
    assert verdict.problems == [f"asked a local resolver through {socket} (1x)"]


def test_the_docs_and_sync_audits_fail_a_lookup_through_a_local_resolver_too():
    from dreamference.audit.docs_egress_audit import DocsEgressAudit
    from dreamference.audit.sync_egress_audit import SyncEgressAudit

    trace = StraceParser.parse(
        BUS_LOOKUP + '5 execve("/opt/ragon", ["ragon"], 0x0 /* 1 vars */) = 0\n'
    )
    line = "asked a local resolver through org.freedesktop.resolve1 on the D-Bus (1x)"
    assert line in DocsEgressAudit.judge(trace, indexed=True, found=True).problems
    assert line in SyncEgressAudit.judge(trace, 8080, published=True, exec_held=True).problems


def test_the_system_bus_and_other_unix_sockets_are_not_a_lookup():
    trace = StraceParser.parse(
        '5 connect(7<UNIX-STREAM:[500]>, {sa_family=AF_UNIX, sun_path="/run/dbus/system_bus_socket"}, 110) = 0\n'
        + BUS_LOOKUP.replace("org.freedesktop.resolve1", "org.a11y.atspi.Registry")
        + '5 connect(8, {sa_family=AF_UNIX, sun_path="/var/run/nscd/socket"}, 110) = -1 ENOENT\n'
        + '5 write(3</tmp/ragon.log>, "asked org.freedesktop.resolve1", 30) = 30\n'
    )
    assert trace.local_resolvers == {}


def test_the_preview_page_opens_a_peer_connection_with_a_stun_and_a_tcp_turn_server():
    from dreamference.audit.preview_page import PAGE

    assert "new where.RTCPeerConnection" in PAGE
    assert "stun:" in PAGE
    assert "turn:" in PAGE and "transport=tcp" in PAGE
    assert PAGE.index("RTCPeerConnection") < PAGE.index('fetch("/seen")')


def test_a_search_backend_is_allowed_and_named_only_when_it_is_turned_on(tmp_path, monkeypatch):
    from dreamference.config.ports import SEARXNG_PORT

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr("pathlib.Path.home", lambda: tmp_path)
    assert EgressAudit.search_backends() == ["searxng"]
    config = tmp_path / ".config" / "dreamference"
    config.mkdir(parents=True)
    (config / "config.toml").write_text(
        '[search]\nbackends = ["Nothing", "SearXNG"]\n', encoding="utf-8"
    )
    assert EgressAudit.search_backends() == ["searxng"]
    assert "search backend" in EgressAudit.allowed_ports("http://localhost:8000")[SEARXNG_PORT]
    (config / "config.toml").write_text("[search\nbroken", encoding="utf-8")
    assert EgressAudit.search_backends() == ["searxng"]


def test_egress_audit_search_backends_treats_a_non_list_setting_as_absent(tmp_path, monkeypatch):
    # `[search] backends` is not a list: the guard resets it to none, not an error.
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr("pathlib.Path.home", lambda: tmp_path)
    config = tmp_path / ".config" / "dreamference"
    config.mkdir(parents=True)
    (config / "config.toml").write_text('[search]\nbackends = "SearXNG"\n', encoding="utf-8")
    assert EgressAudit.search_backends() == ["searxng"]


def test_egress_audit_trace_session_tui_reports_failure_when_popen_raises_oserror(
    tmp_path, monkeypatch
):
    """A tui session whose pty cannot open reports no reply and stage `start`."""
    work_dir = tmp_path / "work"
    work_dir.mkdir()

    def raise_oserror(*_args, **_kwargs):
        raise OSError("no pty available")

    monkeypatch.setattr(TuiSession, "run", classmethod(raise_oserror))
    trace, replied, _ = EgressAudit.trace_session(
        "/opt/ragon", "http://localhost:8000", "hi", str(work_dir), "tui"
    )
    assert replied is False
    assert EgressAudit.tui_stage == "start"
    assert trace is not None


# -- the editor's session, `audit egress --ide` (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §6, T8) [key]

# A headless run as strace records it: the runner (100) starts the editor (200); an editor thread
# (201) starts the extension host (300), whose worker thread (301) is made by a clone3 split over
# two lines; the extension host starts `ragon` (400), which starts git (500). The editor's own
# main process reaches its update server, which is outside the scope.
IDE_HOST_EXEC = (
    '300 execve("/opt/editor/code", ["code", "--type=utility", '
    '"--utility-sub-type=node.mojom.NodeService"], '
    '["VSCODE_ESM_ENTRYPOINT=vs/workbench/api/node/extensionHostProcess", '
    '"VSCODE_CRASH_REPORTER_PROCESS_TYPE=extensionHost"]) = 0'
)
IDE_TRACE = f"""\
100 execve("/usr/bin/node", ["node", "egress-run.mjs"], 0x1 /* 9 vars */) = 0
100 clone(child_stack=NULL, flags=SIGCHLD) = 200
200 execve("/opt/editor/code", ["code"], 0x1 /* 9 vars */) = 0
200 connect(41, {{sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("13.107.5.93")}}, 16) = -1 EINPROGRESS
200 clone3({{flags=CLONE_VM|CLONE_SIGHAND|CLONE_THREAD, exit_signal=0}} => {{parent_tid=[201]}}, 88) = 201
201 clone(child_stack=NULL, flags=SIGCHLD) = 300
{IDE_HOST_EXEC}
300 clone3({{flags=CLONE_VM|CLONE_SIGHAND|CLONE_THREAD, exit_signal=0}} <unfinished ...>
300 <... clone3 resumed> => {{parent_tid=[301]}}, 88) = 301
300 clone3({{flags=CLONE_VM|CLONE_VFORK, exit_signal=SIGCHLD}} <unfinished ...>
400 execve("/opt/ragon", ["/opt/ragon", "app-server"], 0x1 /* 9 vars */) = 0
300 <... clone3 resumed> => {{parent_tid=[0]}}, 88) = 400
400 connect(9, {{sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}}, 16) = 0
400 vfork() = 500
500 execve("/usr/bin/git", ["git", "status"], 0x1 /* 9 vars */) = 0
"""
EDITOR = "/opt/editor/code"
# A name asked by the extension host's worker thread, the way Node resolves.
IDE_WORKER_LOOKUP = (
    '301 sendto(15, "\\333X\\1 \\0\\1\\0\\0\\0\\0\\0\\1\\7example\\3com\\0\\0\\1\\0\\1", 29, '
    'MSG_NOSIGNAL, {sa_family=AF_INET, sin_port=htons(53), sin_addr=inet_addr("127.0.0.53")}, 16) = 29\n'
)
IDE_GIT_REMOTE = (
    '500 connect(5, {sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("140.82.112.3")}, '
    "16) = -1 EINPROGRESS (Operation now in progress)\n"
)


def _ide_scoped(
    text: str, reported: str | None = "300"
) -> tuple[EgressTrace, EgressTrace, str | None]:
    from dreamference.audit.ide_editor_session import IdeEditorSession

    kept, rest, _, reason = IdeEditorSession.scoped(text, "/opt/ragon", reported, EDITOR)
    return StraceParser.parse(kept), StraceParser.parse(rest), reason


def test_the_ide_scope_is_the_extension_host_its_threads_and_everything_it_started():
    trace, outside, reason = _ide_scoped(IDE_TRACE)
    assert reason is None
    assert trace.destinations == {"127.0.0.1:8000": 1}
    assert trace.processes == {"code": 1, "ragon": 1, "git": 1}
    # The editor's own update check is listed outside the scope, not judged.
    assert outside.destinations == {"13.107.5.93:443": 1}
    assert EgressAudit.judge(trace, ALLOWED, replied=True).status == PASS


def test_a_lookup_from_a_worker_thread_of_the_extension_host_fails_the_ide_audit():
    trace, _, reason = _ide_scoped(IDE_TRACE + IDE_WORKER_LOOKUP)
    assert reason is None
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert verdict.status == FAIL
    assert any("example.com" in problem for problem in verdict.problems)


def test_a_connection_from_a_process_ragon_started_fails_the_ide_audit():
    trace, _, _ = _ide_scoped(IDE_TRACE + IDE_GIT_REMOTE)
    verdict = EgressAudit.judge(trace, ALLOWED, replied=True)
    assert verdict.status == FAIL
    assert any("140.82.112.3:443" in problem for problem in verdict.problems)


def test_a_reported_extension_host_must_be_the_verified_extension_host_itself():
    # Neither the editor's main process above the host, nor `ragon` below it, nor an unknown pid
    # is the verified extension host.
    for reported in ("200", "400", "999"):
        trace, outside, reason = _ide_scoped(IDE_TRACE + IDE_WORKER_LOOKUP, reported=reported)
        assert (
            reason is not None
            and "is not the extension host that started `ragon` (pid 300)" in reason
        )
        assert trace.destinations == {} and trace.dns_names == {}
        assert outside.dns_names == {"example.com": 1}


def test_an_ide_trace_without_the_ragon_child_or_its_parent_proves_nothing():
    without_ragon = "".join(
        line + "\n" for line in IDE_TRACE.splitlines() if not line.startswith(("400", "500"))
    )
    _, outside, reason = _ide_scoped(without_ragon)
    assert reason == "the extension never started its `ragon` child"
    assert outside.destinations == {"13.107.5.93:443": 1}
    orphan = "".join(line + "\n" for line in IDE_TRACE.splitlines() if "= 400" not in line)
    _, _, reason = _ide_scoped(orphan)
    assert reason == "the trace does not show the editor process that started `ragon`"


def test_only_the_nodes_exact_address_and_port_are_allowed_off_this_machine(monkeypatch):
    import socket

    from dreamference.audit.ide_editor_session import IdeEditorSession

    def resolve(host, port, *args, **kwargs):
        assert host == "node.example"
        return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("10.1.2.3", port))]

    monkeypatch.setattr(socket, "getaddrinfo", resolve)
    node = IdeEditorSession.node_destinations("http://node.example:8000")
    assert node == frozenset({"10.1.2.3:8000"})
    for target, status in (
        ("10.1.2.3:8000", PASS),
        ("10.1.2.3:8001", FAIL),
        ("10.1.2.4:8000", FAIL),
    ):
        trace = EgressTrace(destinations={target: 1}, processes={"ragon": 1})
        verdict = EgressAudit.judge(trace, ALLOWED, replied=True, remote_allowed=node)
        assert verdict.status == status, target
    # On this machine the loopback port allowlist covers the node; nothing off it is admitted.
    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda host, port, *a, **k: [
            (socket.AF_INET, socket.SOCK_STREAM, 6, "", ("127.0.0.1", port))
        ],
    )
    assert IdeEditorSession.node_destinations("http://localhost:8000") == frozenset()


def _fake_ide_run(text: str, replied: bool = True, reported: str | None = "300"):
    def run(cls, strace, env, *rest):
        # The trace goes where the strace command says, as strace -o would write it.
        assert (
            "trace=connect,sendto,sendmsg,sendmmsg,execve,write,writev,clone,clone3,fork,vfork"
            in strace
        )
        assert "abbrev=!execve" in strace
        assert env["DREAMFERENCE_VLLM_HOST"] == "http://localhost:8000"
        assert env["HOME"].endswith("home-dir") and env["CODEX_HOME"] != env["HOME"]
        Path(strace[strace.index("-o") + 1]).write_text(text, encoding="utf-8")
        Path(rest[0], "ide-result.json").write_text(
            json.dumps({"editor_executable": EDITOR}), encoding="utf-8"
        )
        return replied, reported

    return classmethod(run)


@pytest.mark.parametrize(
    ("text", "replied", "code", "said"),
    [
        (IDE_TRACE, True, 0, "Egress audit: pass"),
        (IDE_TRACE + IDE_WORKER_LOOKUP, True, 1, "asked a resolver for example.com"),
        (IDE_TRACE, False, 2, "the session produced no reply"),
        ("", True, 2, "the extension never started its `ragon` child"),
    ],
)
def test_audit_egress_ide_judges_the_scope_and_lists_the_rest(
    monkeypatch, capsys, text, replied, code, said
):
    from dreamference.audit.ide_editor_session import IdeEditorSession

    monkeypatch.setattr(IdeEditorSession, "missing", classmethod(lambda cls, ragon_bin: None))
    monkeypatch.setattr(
        IdeEditorSession, "node_destinations", classmethod(lambda cls, host: frozenset())
    )
    monkeypatch.setattr(IdeEditorSession, "run", _fake_ide_run(text, replied))
    monkeypatch.setattr(EgressAudit, "declared_exceptions", classmethod(lambda cls: []))
    assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == code
    out = capsys.readouterr().out
    assert said in out
    if text:
        assert (
            "Outside the audit's scope (the editor's own processes, not judged): destinations 13.107.5.93:443 (1x)"
            in out
        )


def test_audit_egress_ide_without_its_runner_or_a_display_fails_as_unproven(monkeypatch, capsys):
    from dreamference.audit import ide_editor_session
    from dreamference.audit.ide_editor_session import IdeEditorSession

    monkeypatch.setattr(
        ide_editor_session.shutil, "which", lambda name, path=None: f"/usr/bin/{name}"
    )
    monkeypatch.setattr(IdeEditorSession, "runner", classmethod(lambda cls: None))
    monkeypatch.setattr(
        IdeEditorSession, "run", classmethod(lambda cls, *a: pytest.fail("no run without a runner"))
    )
    assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2
    assert "ide/vscode/test/e2e/egress-run.mjs" in capsys.readouterr().out
    monkeypatch.setattr(IdeEditorSession, "runner", classmethod(lambda cls: "/repo/egress-run.mjs"))
    monkeypatch.delenv("DISPLAY", raising=False)
    monkeypatch.delenv("WAYLAND_DISPLAY", raising=False)
    assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2
    assert "the editor needs a display" in capsys.readouterr().out


def _ide_stand_in(tmp_path, monkeypatch, result: str, code: int = 0):
    # A stand-in `node` that records what the runner script would be given and writes its result.
    from dreamference.audit.ide_editor_session import IdeEditorSession

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    (tmp_path / "result.txt").write_text(result)
    _write_python_standin(
        bin_dir,
        "node",
        "import os, shutil, sys\n"
        "keys = ('RAGON_IDE_AUDIT_RAGON', 'RAGON_IDE_AUDIT_WORKSPACE', "
        "'RAGON_IDE_AUDIT_USER_DATA_DIR', 'RAGON_IDE_AUDIT_EXTENSIONS_DIR', "
        "'RAGON_IDE_AUDIT_PROMPT')\n"
        f"with open({str(tmp_path / 'seen.txt')!r}, 'w', encoding='utf-8') as out:\n"
        "    for name in keys:\n"
        "        out.write(f'{name}={os.environ.get(name, \"\")}\\n')\n"
        f"shutil.copyfile({str(tmp_path / 'result.txt')!r}, os.environ['RAGON_IDE_AUDIT_RESULT'])\n"
        f"sys.exit({code})\n",
    )
    (tmp_path / "egress-run.mjs").write_text("")
    monkeypatch.setattr(
        IdeEditorSession, "runner", classmethod(lambda cls: str(tmp_path / "egress-run.mjs"))
    )
    for name in ("work", "repo"):
        (tmp_path / name).mkdir(exist_ok=True)
    return IdeEditorSession.run(
        [],
        {"PATH": os.pathsep.join([str(bin_dir), os.environ.get("PATH", "")])},
        str(tmp_path / "work"),
        str(tmp_path / "repo"),
        "/opt/ragon",
        "hi",
    )


def test_the_ide_runner_gets_its_settings_and_environment_and_its_result_is_read(
    tmp_path, monkeypatch
):
    from dreamference.audit.ide_editor_session import EDITOR_SETTINGS

    result = _ide_stand_in(tmp_path, monkeypatch, '{"replied": true, "extension_host_pid": 300}')
    assert result == (True, "300")
    seen = dict(
        line.split("=", 1)
        for line in (tmp_path / "seen.txt").read_text(encoding="utf-8").splitlines()
    )
    assert seen["RAGON_IDE_AUDIT_RAGON"] == "/opt/ragon"
    assert seen["RAGON_IDE_AUDIT_WORKSPACE"] == str(tmp_path / "repo")
    assert seen["RAGON_IDE_AUDIT_PROMPT"] == "hi"
    assert seen["RAGON_IDE_AUDIT_EXTENSIONS_DIR"].startswith(str(tmp_path / "work"))
    settings = json.loads(
        Path(seen["RAGON_IDE_AUDIT_USER_DATA_DIR"], "User", "settings.json").read_text(
            encoding="utf-8"
        )
    )
    assert settings == EDITOR_SETTINGS
    assert settings["telemetry.telemetryLevel"] == "off"
    assert settings["update.mode"] == "none"
    assert settings["extensions.autoCheckUpdates"] is False


@pytest.mark.parametrize(
    ("result", "code", "expected"),
    [
        ('{"replied": "yes", "extension_host_pid": 300}', 0, (False, "300")),
        ('{"replied": true, "extension_host_pid": true}', 0, (True, None)),
        ('{"replied": true, "extension_host_pid": -4}', 0, (True, None)),
        ("not json", 0, (False, None)),
        ("[true]", 0, (False, None)),
        ('{"replied": true}', 1, (False, None)),
    ],
)
def test_an_ide_runner_result_that_is_not_plainly_a_reply_is_no_reply(
    tmp_path, monkeypatch, result, code, expected
):
    assert _ide_stand_in(tmp_path, monkeypatch, result, code) == expected


def test_ragon_admin_audit_egress_ide_runs_the_editor_session():
    from unittest.mock import patch

    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    with (
        patch.object(EgressAudit, "run_ide", return_value=0) as run_ide,
        patch.object(EgressAudit, "run", side_effect=AssertionError("not the session audit")),
    ):
        with pytest.raises(SystemExit) as exit_info:
            DreamferenceCLIController.run_cli(["audit", "egress", "--ide", "--json"])
        assert exit_info.value.code == 0
        run_ide.assert_called_once_with(prompt=None, write_json=True)
        with pytest.raises(SystemExit) as exit_info:
            DreamferenceCLIController.run_cli(["audit", "egress", "--ide", "--app"])
        assert exit_info.value.code == 2


def test_an_ide_scope_needs_the_reported_extension_host_and_unique_thread_ids():
    _, _, reason = _ide_scoped(IDE_TRACE, reported=None)
    assert (
        reason == "the runner did not report the extension host's pid, so the scope cannot be shown"
    )
    # The editor's main process makes a thread whose id an extension host thread had.
    _, _, reason = _ide_scoped(IDE_TRACE + "200 clone(child_stack=NULL, flags=SIGCHLD) = 301\n")
    assert reason is not None and "thread id 301 was created twice" in reason


def test_a_thread_the_trace_cannot_place_is_judged_not_dropped():
    unplaced = (
        '777 connect(5, {sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("93.184.216.34")}, '
        "16) = -1 EINPROGRESS\n"
    )
    trace, outside, reason = _ide_scoped(IDE_TRACE + unplaced)
    assert reason is None
    assert (
        "93.184.216.34:443" in trace.destinations
        and "93.184.216.34:443" not in outside.destinations
    )
    assert EgressAudit.judge(trace, ALLOWED, replied=True).status == FAIL


def test_only_a_successful_execve_of_ragon_counts():
    failed = IDE_TRACE.replace(
        '400 execve("/opt/ragon", ["/opt/ragon", "app-server"], 0x1 /* 9 vars */) = 0',
        '400 execve("/opt/ragon", ["/opt/ragon", "app-server"], 0x1 /* 9 vars */) = -1 ENOENT (No such file)',
    )
    _, _, reason = _ide_scoped(failed)
    assert reason == "the extension never started its `ragon` child"
    split = IDE_TRACE.replace(
        '400 execve("/opt/ragon", ["/opt/ragon", "app-server"], 0x1 /* 9 vars */) = 0',
        '400 execve("/opt/ragon", ["/opt/ragon", "app-server"], 0x1 /* 9 vars */ <unfinished ...>\n'
        "400 <... execve resumed>) = 0",
    )
    trace, _, reason = _ide_scoped(split)
    assert reason is None and trace.destinations == {"127.0.0.1:8000": 1}


def test_a_shell_between_the_extension_host_and_ragon_keeps_the_host_judged():
    # The extension host (300) starts a shell (350), which starts `ragon` (400).
    shell = IDE_TRACE.replace(
        "300 <... clone3 resumed> => {parent_tid=[0]}, 88) = 400",
        "300 <... clone3 resumed> => {parent_tid=[0]}, 88) = 350\n"
        '350 execve("/bin/sh", ["sh", "-c", "ragon app-server"], 0x1 /* 9 vars */) = 0\n'
        "350 vfork() = 400",
    )
    trace, _, reason = _ide_scoped(shell + IDE_WORKER_LOOKUP)
    assert reason is None
    assert trace.dns_names == {"example.com": 1}
    assert EgressAudit.judge(trace, ALLOWED, replied=True).status == FAIL
    # The shell reported as the extension host would leave the host's worker unjudged: refused.
    _, outside, reason = _ide_scoped(shell + IDE_WORKER_LOOKUP, reported="350")
    assert reason is not None and "extension host that started `ragon` (pid 300)" in reason
    assert outside.dns_names == {"example.com": 1}


def test_an_ide_run_whose_ragon_never_reached_the_model_server_proves_nothing(monkeypatch, capsys):
    from dreamference.audit.ide_editor_session import IdeEditorSession

    silent = IDE_TRACE.replace(
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n',
        "",
    )
    monkeypatch.setattr(IdeEditorSession, "missing", classmethod(lambda cls, ragon_bin: None))
    monkeypatch.setattr(
        IdeEditorSession, "node_destinations", classmethod(lambda cls, host: frozenset())
    )
    monkeypatch.setattr(IdeEditorSession, "run", _fake_ide_run(silent))
    monkeypatch.setattr(EgressAudit, "declared_exceptions", classmethod(lambda cls: []))
    assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2
    assert "never reached the model server" in capsys.readouterr().out


def test_the_node_is_admitted_only_on_the_gates_port_and_recorded_in_the_result(
    tmp_path, monkeypatch
):
    import socket

    from dreamference.audit.ide_editor_session import IdeEditorSession

    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda host, port, *a, **k: [
            (socket.AF_INET, socket.SOCK_STREAM, 6, "", ("10.1.2.3", port))
        ],
    )
    assert IdeEditorSession.node_destinations("http://10.1.2.3:443") == frozenset()
    node = IdeEditorSession.node_destinations("http://10.1.2.3:8000")
    trace = EgressTrace(destinations={"10.1.2.3:8000": 1})
    assert IdeEditorSession.reached_model(trace, "http://10.1.2.3:8000", node)
    assert not IdeEditorSession.reached_model(EgressTrace(), "http://10.1.2.3:8000", node)
    result = tmp_path / "result.json"
    result.write_text('{"verdict": "pass"}', encoding="utf-8")
    IdeEditorSession.annotate(
        str(result),
        node,
        EgressTrace(destinations={"13.107.5.93:443": 1}, dns_names={"x.invalid": 1}),
    )
    written = json.loads(result.read_text(encoding="utf-8"))
    assert written["node_gate_destinations"] == ["10.1.2.3:8000"]
    assert written["outside_scope"] == {
        "destinations": {"13.107.5.93:443": 1},
        "dns_names": {"x.invalid": 1},
    }


def test_a_creation_inside_a_pid_namespace_is_read_by_strace_s_own_id():
    # `ragon` (400) starts a sandboxed helper in its own pid namespace: the clone returns 2 there.
    sandboxed = (
        "400 clone(child_stack=NULL, flags=CLONE_NEWPID|SIGCHLD) = 2 /* 9000 in strace's PID NS */\n"
        '9000 connect(5, {sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("140.82.112.3")}, '
        "16) = -1 EINPROGRESS\n"
    )
    # The editor (200) once had a thread with the same id, outside the scope.
    reuse = "200 clone3({flags=CLONE_VM|CLONE_THREAD, exit_signal=0} => {parent_tid=[9000]}, 88) = 9000\n"
    trace, _, reason = _ide_scoped(IDE_TRACE + sandboxed)
    assert reason is None and "140.82.112.3:443" in trace.destinations
    _, _, reason = _ide_scoped(IDE_TRACE + reuse + sandboxed)
    assert reason is not None and "thread id 9000 was created twice" in reason


def test_only_the_ragon_the_extension_was_pointed_at_counts_and_must_reach_the_model(
    monkeypatch, capsys
):
    from dreamference.audit.ide_editor_session import IdeEditorSession

    other = IDE_TRACE.replace('400 execve("/opt/ragon"', '400 execve("/usr/local/bin/ragon"')
    _, _, reason = _ide_scoped(other)
    assert reason == "the extension never started its `ragon` child"
    # The model port reached by the extension host, not by `ragon`, proves nothing.
    host_only = IDE_TRACE.replace(
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0',
        '300 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0',
    )
    monkeypatch.setattr(IdeEditorSession, "missing", classmethod(lambda cls, ragon_bin: None))
    monkeypatch.setattr(
        IdeEditorSession, "node_destinations", classmethod(lambda cls, host: frozenset())
    )
    monkeypatch.setattr(IdeEditorSession, "run", _fake_ide_run(host_only))
    monkeypatch.setattr(EgressAudit, "declared_exceptions", classmethod(lambda cls: []))
    assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2
    assert "never reached the model server" in capsys.readouterr().out


def _ide_witness(text: str, reported: str | None = "300") -> tuple[str | None, EgressTrace]:
    from dreamference.audit.ide_editor_session import IdeEditorSession

    _, _, ragon_part, reason = IdeEditorSession.scoped(text, "/opt/ragon", reported, EDITOR)
    return reason, StraceParser.parse(ragon_part)


def test_a_nested_wrapper_of_an_ordinary_program_is_never_the_extension_host():
    # The extension host (300) starts a shell (350), which starts a second shell (360), which
    # starts `ragon` (400): the inner shell runs the same path as its parent, but not the editor.
    nested = IDE_TRACE.replace(
        "300 <... clone3 resumed> => {parent_tid=[0]}, 88) = 400",
        "300 <... clone3 resumed> => {parent_tid=[0]}, 88) = 350\n"
        '350 execve("/bin/sh", ["sh"], 0x1 /* 9 vars */) = 0\n'
        "350 vfork() = 360\n"
        '360 execve("/bin/sh", ["sh"], 0x1 /* 9 vars */) = 0\n'
        "360 vfork() = 400",
    )
    trace, outside, reason = _ide_scoped(nested + IDE_WORKER_LOOKUP, reported="360")
    assert reason is not None and "extension host that started `ragon` (pid 300)" in reason
    assert trace.dns_names == {} and outside.dns_names == {"example.com": 1}
    trace, _, reason = _ide_scoped(nested + IDE_WORKER_LOOKUP, reported="300")
    assert reason is None and trace.dns_names == {"example.com": 1}


def test_an_ide_scope_needs_the_editor_executable_the_runner_reported():
    from dreamference.audit.ide_editor_session import IdeEditorSession

    _, _, _, reason = IdeEditorSession.scoped(IDE_TRACE, "/opt/ragon", "300", None)
    assert reason is not None and "editor's executable" in reason
    # Another binary than the one the runner launched is not the editor.
    _, _, _, reason = IdeEditorSession.scoped(IDE_TRACE, "/opt/ragon", "300", "/opt/other/code")
    assert reason == "the trace does not show the editor process that started `ragon`"


def test_two_editor_processes_that_could_have_started_ragon_are_refused():
    # The extension host (300) starts a second editor process (310) from the same binary, which
    # starts `ragon`: both qualify, so the host cannot be told.
    two = IDE_TRACE.replace(
        "300 <... clone3 resumed> => {parent_tid=[0]}, 88) = 400",
        "300 <... clone3 resumed> => {parent_tid=[0]}, 88) = 310\n"
        '310 execve("/opt/editor/code", ["code", "--type=utility"], 0x1 /* 9 vars */) = 0\n'
        "310 vfork() = 400",
    )
    _, _, reason = _ide_scoped(two)
    assert reason == "the trace shows more than one editor process that could have started `ragon`"


def test_only_ragon_itself_proves_the_model_connection_not_what_it_started():
    # Only the git helper (500) reaches the gate; ragon itself stays silent.
    gate = (
        '500 connect(5, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, '
        "16) = 0\n"
    )
    silent = IDE_TRACE.replace(
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n',
        "",
    )
    reason, witness = _ide_witness(silent + gate)
    assert reason is None and witness.destinations == {}
    # A connection made before the process became `ragon` is no proof either.
    before = IDE_TRACE.replace(
        '400 execve("/opt/ragon"',
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n'
        '400 execve("/opt/ragon"',
    ).replace(
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n400 vfork',
        "400 vfork",
    )
    reason, witness = _ide_witness(before)
    assert reason is None and witness.destinations == {}
    reason, witness = _ide_witness(IDE_TRACE)
    assert witness.destinations == {"127.0.0.1:8000": 1}


def test_a_ragon_another_editor_utility_started_does_not_supply_the_model_evidence():
    # A second utility (600) of the same editor starts its own `ragon` (700), which reaches the
    # model server; the reported extension host's `ragon` (400) stays silent.
    other = (
        "200 clone(child_stack=NULL, flags=SIGCHLD) = 600\n"
        '600 execve("/opt/editor/code", ["code", "--type=utility"], 0x1 /* 9 vars */) = 0\n'
        "600 vfork() = 700\n"
        '700 execve("/opt/ragon", ["/opt/ragon", "app-server"], 0x1 /* 9 vars */) = 0\n'
        '700 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n'
    )
    silent = IDE_TRACE.replace(
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n',
        "",
    )
    # The other utility's `ragon` comes first in the trace, so it used to be the one chosen.
    first = other + silent
    reason, witness = _ide_witness(first)
    assert reason is None and witness.destinations == {}
    # Its connections are listed outside the scope, not judged.
    _, outside, _ = _ide_scoped(first)
    assert outside.destinations.get("127.0.0.1:8000") == 1


def test_an_editor_utility_without_the_extension_host_role_is_refused():
    # A utility running the editor binary below the editor, with another service role (or none),
    # is never the extension host, even when the runner reports its pid.
    for wrong in (
        '300 execve("/opt/editor/code", ["code", "--type=utility"], 0x1 /* 9 vars */) = 0',
        '300 execve("/opt/editor/code", ["code", "--type=gpu-process"], 0x1 /* 9 vars */) = 0',
        '300 execve("/opt/editor/code", ["code", "--type=renderer"], 0x1 /* 9 vars */) = 0',
        (
            '300 execve("/opt/editor/code", ["code", "--type=utility", '
            '"--utility-sub-type=network.mojom.NetworkService"], 0x1 /* 9 vars */) = 0'
        ),
        (
            '300 execve("/opt/editor/code", ["code", "--type=utility", '
            '"--utility-sub-type=node.mojom.NodeService"], '
            '["VSCODE_ESM_ENTRYPOINT=vs/platform/terminal/node/ptyHostMain", '
            '"VSCODE_CRASH_REPORTER_PROCESS_TYPE=ptyHost"]) = 0'
        ),
        (
            '300 execve("/opt/editor/code", ["code", "--type=extensionHost"], '
            '["VSCODE_CRASH_REPORTER_PROCESS_TYPE=ptyHost"]) = 0'
        ),
    ):
        trace, _, reason = _ide_scoped(IDE_TRACE.replace(IDE_HOST_EXEC, wrong), reported="300")
        assert reason == "the trace does not show an extension host that started `ragon`", wrong
        assert trace.destinations == {}
    # Classic `--type=extensionHost` and `/proc/self/exe` split across lines both qualify.
    for valid_exec in (
        '300 execve("/opt/editor/code", ["code", "--type=extensionHost"], 0x1 /* 9 vars */) = 0',
        (
            '300 execve("/proc/self/exe", ["code", "--type=utility", '
            '"--utility-sub-type=node.mojom.NodeService"], '
            '["VSCODE_CRASH_REPORTER_PROCESS_TYPE=extensionHost"] <unfinished ...>\n'
            "300 <... execve resumed>) = 0"
        ),
    ):
        trace, _, reason = _ide_scoped(IDE_TRACE.replace(IDE_HOST_EXEC, valid_exec), reported="300")
        assert reason is None and trace.destinations == {"127.0.0.1:8000": 1}
    # Neither the main editor process nor a worker thread has the extension-host role.
    for reported in ("200", "301"):
        trace, _, reason = _ide_scoped(IDE_TRACE, reported=reported)
        assert reason is not None and trace.destinations == {}, reported


def test_a_common_editor_ancestor_cannot_use_a_sibling_utility_s_ragon_as_model_evidence(
    monkeypatch, capsys
):
    from dreamference.audit.ide_editor_session import IdeEditorSession

    # The editor (200) makes no outside connection; the extension host's `ragon` (400) stays
    # silent, while a sibling utility (600) starts its own `ragon` (700) that reaches `:8000`.
    editor_update = (
        '200 connect(41, {sa_family=AF_INET, sin_port=htons(443), sin_addr=inet_addr("13.107.5.93")}, '
        "16) = -1 EINPROGRESS\n"
    )
    ragon_gate = (
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, '
        "16) = 0\n"
    )
    silent_host = IDE_TRACE.replace(editor_update, "").replace(ragon_gate, "")
    pty_host = (
        '600 execve("/opt/editor/code", ["code", "--type=utility", '
        '"--utility-sub-type=node.mojom.NodeService"], '
        '["VSCODE_CRASH_REPORTER_PROCESS_TYPE=ptyHost"]) = 0\n'
    )
    for sibling_exec in (pty_host, IDE_HOST_EXEC.replace("300 execve", "600 execve") + "\n"):
        sibling = (
            "200 clone(child_stack=NULL, flags=SIGCHLD) = 600\n"
            + sibling_exec
            + "600 vfork() = 700\n"
            + '700 execve("/opt/ragon", ["/opt/ragon", "app-server"], 0x1 /* 9 vars */) = 0\n'
            + '700 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n'
        )
        combined = silent_host + sibling
        reason, witness = _ide_witness(combined, reported="200")
        assert reason is not None and witness.destinations == {}
        monkeypatch.setattr(IdeEditorSession, "missing", classmethod(lambda cls, ragon_bin: None))
        monkeypatch.setattr(
            IdeEditorSession, "node_destinations", classmethod(lambda cls, host: frozenset())
        )
        monkeypatch.setattr(IdeEditorSession, "run", _fake_ide_run(combined, reported="200"))
        monkeypatch.setattr(EgressAudit, "declared_exceptions", classmethod(lambda cls: []))
        assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2
        capsys.readouterr()


def test_the_model_witness_ends_when_the_ragon_process_executes_another_image(monkeypatch, capsys):
    from dreamference.audit.ide_editor_session import IdeEditorSession

    # PID 400 executes `/opt/ragon`, stays silent, then replaces its image in the same PID (or
    # from a thread of PID 400) and connects to the model gate only afterward: not `ragon`.
    ragon_gate = (
        '400 connect(9, {sa_family=AF_INET, sin_port=htons(8000), sin_addr=inet_addr("127.0.0.1")}, '
        "16) = 0"
    )
    for replacement in (
        '400 execve("/usr/bin/curl", ["curl", "http://127.0.0.1:8000"], 0x1 /* 9 vars */) = 0\n'
        + ragon_gate,
        (
            "400 clone3({flags=CLONE_VM|CLONE_SIGHAND|CLONE_THREAD, exit_signal=0} => "
            "{parent_tid=[401]}, 88) = 401\n"
            '401 execve("/usr/bin/curl", ["curl", "http://127.0.0.1:8000"], [/* 9 vars */] '
            "<pid changed to 400 ...>\n"
            "400 +++ superseded by execve in pid 401 +++\n"
            "400 <... execve resumed>) = 0\n" + ragon_gate
        ),
    ):
        replaced = IDE_TRACE.replace(ragon_gate, replacement)
        reason, witness = _ide_witness(replaced)
        assert reason is None and witness.destinations == {}
        monkeypatch.setattr(IdeEditorSession, "missing", classmethod(lambda cls, ragon_bin: None))
        monkeypatch.setattr(
            IdeEditorSession, "node_destinations", classmethod(lambda cls, host: frozenset())
        )
        monkeypatch.setattr(IdeEditorSession, "run", _fake_ide_run(replaced))
        monkeypatch.setattr(EgressAudit, "declared_exceptions", classmethod(lambda cls: []))
        assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2
        assert "never reached the model server" in capsys.readouterr().out
    # A failed execve in `ragon` does not replace its image, so its later gate connection counts.
    failed_exec = IDE_TRACE.replace(
        ragon_gate,
        '400 execve("/usr/bin/missing", ["missing"], 0x1 /* 9 vars */) = -1 ENOENT (No such file)\n'
        + ragon_gate,
    )
    reason, witness = _ide_witness(failed_exec)
    assert reason is None and witness.destinations == {"127.0.0.1:8000": 1}


def test_a_worker_thread_exec_in_the_real_strace_format_is_parsed():
    from dreamference.audit.ide_editor_session import IdeEditorSession

    # strace prints a non-leader thread's exec as three lines; the old parser dropped all three.
    trace = (
        '401 execve("/usr/bin/python3", ["python3"], [/* 9 vars */] <pid changed to 400 ...>\n'
        "400 +++ superseded by execve in pid 401 +++\n"
        "400 <... execve resumed>) = 0\n"
    )
    records = IdeEditorSession.exec_records(trace)
    assert [(r[2], r[3]) for r in records] == [("400", "/usr/bin/python3")]
    assert records[0][0] == 0 and records[0][1] == 2


def test_secondary_node_counts_any_bridge_as_a_failure_and_allows_no_bridge_hosts(
    monkeypatch, tmp_path
):
    """T13 (BRIDGES_ON_PRIMARY §8): secondary fails on bridges and bridge hosts; primary unchanged."""
    from dreamference.audit.egress_audit import DISCORD_HOSTS
    from dreamference.node import NodeBrowser, NodeSettings

    files = {
        "telegram.json": {"token": "t"},
        "discord.json": {"token": "d"},
        "matrix-admin.json": {"push": False},
    }
    _chat_files(monkeypatch, tmp_path, files)
    wants = tmp_path / "systemd" / "multi-user.target.wants"
    wants.mkdir(parents=True)
    (wants / "ragon-signal@work.service").write_text("", encoding="utf-8")
    all_units = {
        "ragon-signal.service",
        "ragon-signal@work.service",
        "ragon-chat.service",
        "ragon-matrix-proxy.socket",
    }
    _fake_units(monkeypatch, all_units)
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", str(tmp_path / "systemd"))

    # Single and primary produce byte-identical declared exceptions and allow DISCORD_HOSTS.
    single_exceptions = EgressAudit.declared_exceptions()
    assert len(single_exceptions) == 5
    NodeSettings.set_self_primary()
    assert EgressAudit.declared_exceptions() == single_exceptions
    assert EgressAudit.discord_hosts() == DISCORD_HOSTS
    clean_trace = EgressTrace()
    clean_trace.processes = {"ragon": 1}
    assert (
        EgressAudit.judge(
            clean_trace, {}, replied=True, bridge_hosts=EgressAudit.discord_hosts()
        ).status
        == PASS
    )

    # Secondary: declared_exceptions lists no bridges, discord_hosts is empty, and each enabled
    # bridge unit is a failure naming the primary (browse name when found, short id otherwise).
    pin = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
    NodeSettings.set_pinned_primary(pin)
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {"node": pin, "name": "legacy-instance", "display-name": "Test Primary"}
            ]
        ),
    )
    assert EgressAudit.declared_exceptions() == []
    assert EgressAudit.discord_hosts() == ()

    verdict = EgressAudit.judge(
        clean_trace, {}, replied=True, bridge_hosts=EgressAudit.discord_hosts()
    )
    assert verdict.status == FAIL
    assert verdict.problems == [
        "Phone bridge ragon-signal.service is on, but this node is a secondary; "
        "phone bridges run only on the primary Test Primary.",
        "Phone bridge ragon-signal@work.service is on, but this node is a secondary; "
        "phone bridges run only on the primary Test Primary.",
        "Phone bridge ragon-chat.service is on, but this node is a secondary; "
        "phone bridges run only on the primary Test Primary.",
        "Phone bridge ragon-matrix-proxy.socket is on, but this node is a secondary; "
        "phone bridges run only on the primary Test Primary.",
    ]

    # Unreachable primary (browse empty) falls back to short id and is not a finding when bridges are off.
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    _fake_units(monkeypatch, {"ragon-chat.service"})
    short_verdict = EgressAudit.judge(clean_trace, {}, replied=True)
    assert short_verdict.status == FAIL
    assert short_verdict.problems == [
        "Phone bridge ragon-chat.service is on, but this node is a secondary; "
        "phone bridges run only on the primary node-7c1e0c7a."
    ]

    _fake_units(monkeypatch, set())
    assert EgressAudit.judge(clean_trace, {}, replied=True).status == PASS
    for host in (*DISCORD_HOSTS, "api.telegram.org", "chat.signal.org"):
        dns_verdict = EgressAudit.judge(
            _dns_trace(host), {}, replied=True, bridge_hosts=EgressAudit.discord_hosts()
        )
        assert dns_verdict.status == FAIL and host in dns_verdict.problems[0]


def test_secondary_audit_detects_runtime_requires_and_systemd_listed_signal_instances_and_ide_unscoped(
    monkeypatch, tmp_path, capsys
):
    """Alternate Signal instance enablement (`/run`, `.requires`, `systemctl`) and unscoped IDE trace."""
    from dreamference.audit.ide_editor_session import IdeEditorSession
    from dreamference.node import NodeBrowser, NodeSettings

    pin = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
    NodeSettings.set_pinned_primary(pin)
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    req_dir = tmp_path / "run-systemd" / "multi-user.target.requires"
    req_dir.mkdir(parents=True)
    (req_dir / "ragon-signal@runtime.service").write_text("", encoding="utf-8")
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", "/nonexistent/etc-systemd")
    monkeypatch.setattr(EgressAudit, "SYSTEMD_RUNTIME_DIR", str(tmp_path / "run-systemd"))
    monkeypatch.setattr(
        "dreamference.audit.egress_audit.shutil.which", lambda name: "/usr/bin/" + name
    )

    enabled = {"ragon-signal@runtime.service", "ragon-signal@listed.service"}

    def fake_systemctl(command, **_kwargs):
        if "list-units" in command:
            return subprocess.CompletedProcess(
                command, 0, stdout="ragon-signal@listed.service loaded active running\n", stderr=""
            )
        if "is-enabled" in command:
            return subprocess.CompletedProcess(
                command, 0 if command[-1] in enabled else 1, stdout="", stderr=""
            )
        return subprocess.CompletedProcess(command, 0, stdout="", stderr="")

    monkeypatch.setattr("dreamference.audit.egress_audit.subprocess.run", fake_systemctl)

    clean_trace = EgressTrace()
    clean_trace.processes = {"ragon": 1}
    verdict = EgressAudit.judge(clean_trace, {}, replied=True)
    assert verdict.status == FAIL
    assert verdict.problems == [
        "Phone bridge ragon-signal@listed.service is on, but this node is a secondary; "
        "phone bridges run only on the primary node-7c1e0c7a.",
        "Phone bridge ragon-signal@runtime.service is on, but this node is a secondary; "
        "phone bridges run only on the primary node-7c1e0c7a.",
    ]

    # Unscoped IDE trace preserves secondary FAIL instead of downgrading to TRACE_FAILED (2),
    # while primary/single keeps TRACE_FAILED (2) unchanged.
    monkeypatch.setattr(IdeEditorSession, "missing", classmethod(lambda cls, ragon_bin: None))
    monkeypatch.setattr(
        IdeEditorSession, "node_destinations", classmethod(lambda cls, host: frozenset())
    )
    monkeypatch.setattr(IdeEditorSession, "run", _fake_ide_run("", replied=True))
    monkeypatch.setattr(
        EgressAudit,
        "judge",
        classmethod(lambda cls, *_a, **_kw: pytest.fail("unscoped trace cannot be judged")),
    )
    assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 1
    out = capsys.readouterr().out
    assert "Egress audit: fail" in out
    assert "Phone bridge ragon-signal@listed.service is on" in out
    assert "never started its `ragon` child" in out

    NodeSettings.set_self_primary()
    monkeypatch.setattr(EgressAudit, "declared_exceptions", classmethod(lambda cls: []))
    assert EgressAudit.run_ide(ragon_bin="/opt/ragon", vllm_host="http://localhost:8000") == 2


class TestNightlyEgressAuditWiring:
    """The nightly dry run traces --tui and --web under strace and keeps negative controls (#108)."""

    REPO = Path(__file__).resolve().parents[1]

    def _load_workflow(self, name: str) -> dict:
        import yaml

        return yaml.safe_load((self.REPO / ".github/workflows" / name).read_text(encoding="utf-8"))

    def test_dry_run_turns_the_audit_on(self):
        dry_run = self._load_workflow("release-dry-run.yml")
        build_with = dry_run["jobs"]["build"]["with"]
        assert build_with["audit_egress"] is True

    def test_release_leaves_the_audit_off(self):
        release = self._load_workflow("release.yml")
        build_with = release["jobs"]["build"]["with"]
        assert build_with.get("audit_egress", False) is False

    def test_release_build_has_it_off_by_default_and_gates_the_step_after_build(self):
        release_build = self._load_workflow("release-build.yml")
        triggers = release_build.get("on") or release_build.get(True)
        audit_input = triggers["workflow_call"]["inputs"]["audit_egress"]
        assert audit_input["type"] == "boolean"
        assert audit_input["default"] is False

        steps = release_build["jobs"]["ragon"]["steps"]
        names = [step.get("name") for step in steps]
        build_index = names.index("Build ragon")
        audit_index = names.index("Egress audit (TUI and web, under strace)")
        assert audit_index > build_index

        audit_step = steps[audit_index]
        assert audit_step["if"] == "${{ inputs.audit_egress }}"
        run_script = audit_step["run"]
        assert "apt-get update" in run_script
        assert "bubblewrap" in run_script
        assert "strace" in run_script
        # Read, never set: the name stands in the read and in its error message, nowhere else.
        assert "sysctl -n kernel.apparmor_restrict_unprivileged_userns" in run_script
        assert run_script.count("apparmor_restrict_unprivileged_userns") == 2
        assert "profile ragon-bwrap /usr/bin/bwrap" in run_script
        assert "pexpect" in run_script and "pyte" in run_script
        assert "scripts/ci_egress_audit.sh" in run_script

    @pytest.mark.parametrize(
        ("outcomes", "expected_code", "expected_message"),
        [
            (["0", "0", "1:target", "1:target"], 0, ""),
            (
                ["1", "0", "1:target", "1:target"],
                1,
                "ragon-admin audit egress --tui exited 1 (0 expected)",
            ),
            (
                ["0", "1", "1:target", "1:target"],
                1,
                "ragon-admin audit egress --web exited 1 (0 expected)",
            ),
            (
                ["2", "0", "1:target", "1:target"],
                1,
                "ragon-admin audit egress --tui exited 2 (0 expected)",
            ),
            (
                ["0", "2", "1:target", "1:target"],
                1,
                "ragon-admin audit egress --web exited 2 (0 expected)",
            ),
            (
                ["0", "0", "0:clean", "1:target"],
                1,
                "the negative control for --tui (an injected external connect) exited 0, 1 expected: "
                "the audit cannot see an external connect",
            ),
            (
                ["0", "0", "1:target", "0:clean"],
                1,
                "the negative control for --web (an injected external connect) exited 0, 1 expected: "
                "the audit cannot see an external connect",
            ),
            (
                ["0", "0", "2:trace", "1:target"],
                1,
                "the negative control for --tui (an injected external connect) exited 2, 1 expected",
            ),
            (
                ["0", "0", "1:other", "1:target"],
                1,
                "the negative control for --tui exited 1 without reporting 192.0.2.1:9",
            ),
            (
                ["0", "0", "1:target", "1:other"],
                1,
                "the negative control for --web exited 1 without reporting 192.0.2.1:9",
            ),
        ],
    )
    def test_script_passes_only_when_both_modes_pass_and_both_controls_catch_target(
        self, tmp_path, monkeypatch, outcomes, expected_code, expected_message
    ):
        if shutil.which("curl") is None:
            pytest.skip("curl is not installed")
        import socket

        bin_dir = tmp_path / "bin"
        bin_dir.mkdir()
        call_log = tmp_path / "calls.jsonl"
        outcomes_file = tmp_path / "outcomes.txt"
        outcomes_file.write_text("\n".join(outcomes) + "\n", encoding="utf-8")
        fake = bin_dir / "ragon-admin"
        fake.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys, urllib.request\n"
            "from pathlib import Path\n"
            "host = os.environ.get('DREAMFERENCE_VLLM_HOST', '')\n"
            "with urllib.request.urlopen(f'{host}/v1/models', timeout=5) as resp:\n"
            "    models_status = resp.status\n"
            "req = urllib.request.Request(\n"
            "    f'{host}/v1/responses',\n"
            "    data=json.dumps({'tools': [{'name': 'exec_command'}], 'input': []}).encode(),\n"
            "    headers={'Content-Type': 'application/json'},\n"
            ")\n"
            "with urllib.request.urlopen(req, timeout=5) as resp:\n"
            "    sse = resp.read().decode('utf-8', errors='replace')\n"
            "log_path = Path(os.environ['FAKE_CALL_LOG'])\n"
            "outcomes = Path(os.environ['FAKE_OUTCOMES']).read_text().splitlines()\n"
            "existing = log_path.read_text().splitlines() if log_path.exists() else []\n"
            "idx = len(existing)\n"
            "entry = {\n"
            "    'argv': sys.argv[1:],\n"
            "    'host': host,\n"
            "    'models_status': models_status,\n"
            "    'shell_injected': '192.0.2.1' in sse,\n"
            "    'streamed_delta': 'response.output_text.delta' in sse,\n"
            "}\n"
            "with log_path.open('a', encoding='utf-8') as handle:\n"
            "    handle.write(json.dumps(entry) + '\\n')\n"
            "spec = outcomes[idx] if idx < len(outcomes) else '9:unexpected'\n"
            "rc_str, _, kind = spec.partition(':')\n"
            "if kind == 'target':\n"
            "    print('connected to 192.0.2.1:9 (1x): not on this machine')\n"
            "elif kind == 'other':\n"
            "    print('connected to 127.0.0.1:9999 (1x): a local port that is not on the allowlist')\n"
            "else:\n"
            "    print('Egress audit: pass')\n"
            "sys.exit(int(rc_str))\n",
            encoding="utf-8",
        )
        fake.chmod(fake.stat().st_mode | stat.S_IEXEC)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        expected_host = f"http://127.0.0.1:{port}"
        monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
        monkeypatch.setenv("EGRESS_AUDIT_STUB_PORT", str(port))
        monkeypatch.setenv("FAKE_CALL_LOG", str(call_log))
        monkeypatch.setenv("FAKE_OUTCOMES", str(outcomes_file))
        result = subprocess.run(
            ["bash", str(self.REPO / "scripts/ci_egress_audit.sh")],
            capture_output=True,
            text=True,
            timeout=120,
        )
        assert result.returncode == expected_code, result.stdout + result.stderr
        if expected_message:
            assert expected_message in result.stdout
        else:
            assert "::error::" not in result.stdout

        records = [json.loads(line) for line in call_log.read_text(encoding="utf-8").splitlines()]
        assert [rec["argv"] for rec in records] == [
            ["audit", "egress", "--tui"],
            ["audit", "egress", "--web"],
            ["audit", "egress", "--tui"],
            ["audit", "egress", "--web"],
        ]
        assert [rec["host"] for rec in records] == [expected_host] * 4
        assert [rec["models_status"] for rec in records] == [200] * 4
        assert [rec["shell_injected"] for rec in records] == [False, False, True, True]
        assert [rec["streamed_delta"] for rec in records] == [True, True, False, False]
