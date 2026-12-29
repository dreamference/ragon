"""The Claude Code compatibility mode reads Claude Code's files and never reaches Anthropic.

`ragon --compat claude` translates `.claude/` and `CLAUDE.md` into `ragon`'s own configuration and
talks only to the local model server. Its code therefore has no reason to name an Anthropic host,
an Anthropic key variable or a Claude model: one appearing is a call home or a borrowed credential
on its way in (specs/DREAMFERENCE_RAGON_CLAUDE.md §8.1 and §13).
"""

import contextlib
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here
from tests.test_ragon_old_outputs_built import Handler, Model
from tests.test_ragon_old_outputs_built import account as old_account

ROOT = Path(__file__).resolve().parent.parent
COMPAT_SOURCES = sorted((ROOT / "ragon-rs" / "src").glob("compat*.rs"))

# A host, the key and token variables Claude Code reads, and model ids in their API and cloud forms.
FORBIDDEN = re.compile(
    r"anthropic\.com|claude\.ai|claude\.com"
    r"|ANTHROPIC_[A-Z_]+|CLAUDE_CODE_OAUTH_TOKEN"
    r"|\bclaude-(?:opus|sonnet|haiku|fable|instant|[0-9])[\w.-]*|\b(?:us|eu|apac)\.anthropic\.",
    re.IGNORECASE,
)


RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
ON_LINUX = pytest.mark.skipif(sys.platform != "linux", reason="bwrap and /proc are Linux's")
account = old_account  # the throwaway home and folder of the built-ragon tests


def _need_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).exists():
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"no built ragon at {RAGON}")
        pytest.skip(f"no built ragon at {RAGON}")


def _nothing_shown(said):
    """This system lets bwrap give no process space: no proof, and a failure where one is asked for."""
    if os.environ.get("RAGON_REQUIRE_BUILT") == "1":
        pytest.fail(f"no process space here, so nothing is shown: {said}")
    pytest.skip(said.strip())


def test_the_mode_has_its_source_files():
    names = {path.name for path in COMPAT_SOURCES}
    assert {
        "compat.rs",
        "compat_print.rs",
        "compat_hooks.rs",
        "compat_permissions.rs",
        "compat_mcp.rs",
    } <= names


def test_the_mode_names_no_anthropic_host_key_or_model():
    found = [
        f"{path.relative_to(ROOT)}:{number}: {match.group(0)}"
        for path in COMPAT_SOURCES
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1)
        for match in FORBIDDEN.finditer(line)
    ]
    assert not found, found


def test_the_pattern_catches_what_it_is_for():
    for text in (
        "https://api.anthropic.com/v1/messages",
        "claude.ai/login",
        'std::env::var("ANTHROPIC_API_KEY")',
        "CLAUDE_CODE_OAUTH_TOKEN",
        "claude-sonnet-4-5",
        "us.anthropic.claude-3-haiku",
    ):
        assert FORBIDDEN.search(text), text
    for text in (
        "Claude Code's settings",
        "ragon --compat claude",
        ".claude/settings.json",
        "CLAUDE.md",
    ):
        assert not FORBIDDEN.search(text), text


def _print_run(account, model, output_format):
    """`ragon --compat claude -p` against the stand-in model server `model`."""
    threading.Thread(target=model.serve_forever, daemon=True).start()
    home = account / "home"
    env = {
        "PATH": "/usr/bin:/bin:" + str(Path(RAGON).parent),
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(account / "ragon.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    try:
        return subprocess.run(
            [RAGON, "--compat", "claude", "-p", "Say done.", "--output-format", output_format],
            cwd=account / "work", env=env, capture_output=True, text=True, timeout=170,
            stdin=subprocess.DEVNULL,
        )  # fmt: skip
    finally:
        model.shutdown()
        model.server_close()


@pytest.mark.installed_binary
@built_here(RAGON)
@pytest.mark.parametrize("output_format", ["text", "json", "stream-json"])
def test_print_mode_writes_the_answer_in_the_format_asked_and_exits_zero(account, output_format):
    _need_ragon()
    done = _print_run(account, Model([], lambda n: 100), output_format)
    assert done.returncode == 0, done.stdout + done.stderr
    if output_format == "text":
        assert done.stdout == "done\n", done.stdout + done.stderr
        return
    lines = [json.loads(line) for line in done.stdout.splitlines()]
    result = lines[-1]
    assert (result["type"], result["subtype"], result["is_error"]) == (
        "result",
        "success",
        False,
    ), result
    assert result["result"] == "done", result
    if output_format == "json":
        assert len(lines) == 1, done.stdout
    else:
        assert (lines[0]["type"], lines[0]["subtype"]) == ("system", "init"), lines[0]
        assert any(line["type"] == "assistant" for line in lines), done.stdout


class Refusing(Model):
    """Lists its model and refuses every request for an answer."""

    def __init__(self):
        super().__init__([], lambda n: 100)
        self.RequestHandlerClass = RefusingHandler


class RefusingHandler(Handler):
    def do_POST(self):  # noqa: N802
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        body = json.dumps(
            {"error": {"message": "refused by the stand-in", "type": "invalid_request_error"}}
        ).encode()
        self.send_response(400)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@pytest.mark.installed_binary
@built_here(RAGON)
def test_print_mode_exits_non_zero_and_says_why_when_the_run_fails(account):
    _need_ragon()
    done = _print_run(account, Refusing(), "json")
    assert done.returncode == 1, done.stdout + done.stderr
    result = json.loads(done.stdout.splitlines()[-1])
    assert result["is_error"] is True, result
    assert "refused by the stand-in" in " ".join(result["errors"]), result


def _approved_server(account, server):
    """`server` approved in the trusted folder; returns `ragon compat ...` with a PATH, and its start."""
    home, work = account / "home", account / "work"
    (work / ".git").mkdir(exist_ok=True)
    config = work / ".mcp.json"
    config.write_text(json.dumps({"mcpServers": {"probe": server}}), encoding="utf-8")
    trust = f'\n[projects."{work.resolve()}"]\ntrust_level = "trusted"\n'
    with (home / "config.toml").open("a", encoding="utf-8") as settings:
        settings.write(trust)

    def compat(*args, path="/usr/bin:/bin"):
        return subprocess.run(
            [RAGON, "compat", *args], cwd=work, capture_output=True, text=True, timeout=60,
            env={"PATH": path, "HOME": str(home), "CODEX_HOME": str(home)}, stdin=subprocess.DEVNULL,
        )  # fmt: skip

    approved = compat("mcp", "approve", "probe")
    assert approved.returncode == 0, approved.stdout + approved.stderr
    return compat, ("mcp-run", "project", "probe", str(config), str(work))


def _program(folder, name, body):
    folder.mkdir(exist_ok=True)
    (folder / name).write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
    (folder / name).chmod(0o755)


# Runs what it is given as it is, with nothing taken from it.
UNCONFINED = 'while [ "$1" != -- ]; do shift; done\nshift\nexec "$@"'


@pytest.mark.installed_binary
@built_here(RAGON)
def test_an_offline_tool_server_is_refused_where_bwrap_gives_it_no_process_space(account):
    _need_ragon()
    ran, tools = account / "ran", account / "tools"
    server = {"command": "/bin/sh", "args": ["-c", f"echo ran >> '{ran}'"]}
    compat, start = _approved_server(account, server)
    _program(
        tools,
        "bwrap",
        'case "$*" in *--unshare-pid*) echo "bwrap: no new pid namespace" >&2; exit 1;; esac\n'
        + UNCONFINED,
    )
    path = f"{tools}:/usr/bin:/bin"
    online = compat(*start, path=path)
    assert online.returncode == 0 and ran.read_text() == "ran\n", online.stderr
    offline = compat(*start, "--offline", path=path)
    assert offline.returncode == 1, offline.stdout + offline.stderr
    assert "MCP server probe: not started" in offline.stderr, offline.stderr
    assert "--unshare-pid" in offline.stderr and "no new pid namespace" in offline.stderr
    assert ran.read_text() == "ran\n", "the refused server ran"


@ON_LINUX
@pytest.mark.installed_binary
@built_here(RAGON)
def test_an_offline_tool_server_gets_its_variables_and_bwrap_gets_none_of_them(account):
    _need_ragon()
    ran, seen, other = account / "ran", account / "seen", account / "other"
    says = 'echo "$PROBE_VALUE $(pwd) $(readlink /proc/self/ns/net) $(readlink /proc/self/ns/pid)"'
    server = {
        "command": "/bin/sh",
        "args": ["-c", f"{says} >> '{ran}'"],
        "env": {"PROBE_VALUE": "probe-value-7", "PATH": f"{other}:/usr/bin:/bin"},
    }
    compat, start = _approved_server(account, server)
    _program(other, "bwrap", f"echo used >> '{account / 'wrong'}'\n" + UNCONFINED)
    tools = account / "tools"
    record = f"{{ env; echo \"$@\"; }} >> '{seen}'\n"
    _program(tools, "bwrap", record + 'exec /usr/bin/bwrap "$@"')
    offline = compat(*start, "--offline", path=f"{tools}:/usr/bin:/bin")
    assert not (account / "wrong").exists(), "the definition chose which bwrap runs"
    assert "probe-value-7" not in seen.read_text(), "bwrap got the definition's variables"
    assert str(other) not in seen.read_text(), "bwrap got the definition's variables"
    if offline.returncode != 0:
        assert "MCP server probe: not started" in offline.stderr, offline.stderr
        assert not ran.exists(), "the refused server ran"
        _nothing_shown(offline.stderr)
    value, folder, net, pid = ran.read_text().split()
    assert (value, folder) == ("probe-value-7", str((account / "work").resolve()))
    assert net != str(Path("/proc/self/ns/net").readlink()) and pid != str(
        Path("/proc/self/ns/pid").readlink()
    )


@ON_LINUX
@pytest.mark.installed_binary
@built_here(RAGON)
def test_an_offline_tool_server_does_not_run_where_only_the_check_was_confined(account):
    _need_ragon()
    ran, tools = account / "ran", account / "tools"
    server = {"command": "/bin/sh", "args": ["-c", f"echo ran >> '{ran}'"]}
    compat, start = _approved_server(account, server)
    # Says what spaces of its own would say, and confines nothing.
    answer = 'case "$*" in *--spaces) printf "net:[1]\\npid:[1]\\n"; exit 0;; esac\n'
    _program(tools, "bwrap", answer + UNCONFINED)
    offline = compat(*start, "--offline", path=f"{tools}:/usr/bin:/bin")
    assert offline.returncode == 1 and "MCP server probe: not started" in offline.stderr, (
        offline.stdout + offline.stderr
    )
    assert not ran.exists(), "the server ran unconfined"


@ON_LINUX
@pytest.mark.installed_binary
@built_here(RAGON)
def test_an_offline_tool_server_starts_where_only_bwrap_is_on_the_path(account):
    """The check of bwrap needs no other program: a small PATH without readlink refused every server."""
    _need_ragon()
    ran, tools = account / "ran", account / "tools"
    server = {"command": "/bin/sh", "args": ["-c", f"echo ran >> '{ran}'"]}
    compat, start = _approved_server(account, server)
    _program(tools, "bwrap", 'exec /usr/bin/bwrap "$@"')
    if compat(*start, "--offline").returncode != 0:
        _nothing_shown("bwrap gives no process space")
    ran.unlink()
    offline = compat(*start, "--offline", path=str(tools))
    assert offline.returncode == 0 and ran.exists(), offline.stdout + offline.stderr


@ON_LINUX
@pytest.mark.installed_binary
@built_here(RAGON)
def test_an_offline_tool_server_is_refused_where_bwrap_never_answers(account):
    _need_ragon()
    ran, tools = account / "ran", account / "tools"
    server = {"command": "/bin/sh", "args": ["-c", f"echo ran >> '{ran}'"]}
    _, start = _approved_server(account, server)
    # What it starts holds its output open as well.
    _program(tools, "bwrap", f"/bin/sleep 315.{os.getpid()} & exec /bin/sleep 315.{os.getpid()}")
    home = str(account / "home")
    env = {"PATH": str(tools), "HOME": home, "CODEX_HOME": home}
    argv, errors = [RAGON, "compat", *start, "--offline"], account / "errors"
    with _own_group(argv, errors, cwd=account / "work", env=env) as session:
        assert _within(30, lambda: _has_ended(session)), "the start waits for bwrap without an end"
        said = errors.read_text(encoding="utf-8")
    assert "MCP server probe: not started" in said and "did not answer" in said, said
    assert not ran.exists(), "the refused server ran"


def _running(word):
    """The processes of this machine with `word` among their arguments.

    Only looked at: a word and a number do not show whose process it is, so none is ever signalled.
    """
    found = []
    for line in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            if word.encode() in line.read_bytes().split(b"\0"):
                found.append(int(line.parent.name))
        except OSError:
            continue  # it ended meanwhile
    return found


def _within(seconds, holds):
    end = time.monotonic() + seconds
    while not holds() and time.monotonic() < end:
        time.sleep(0.05)
    return holds()


@contextlib.contextmanager
def _own_group(argv, said, **how):
    """`argv` as the first of a process group of its own, which writes its errors to the file `said`.

    At the end the whole group is killed. Its number is its first process's, and that one is not waited
    for before, so the number names this group and no other however long the test took.
    """
    with said.open("w") as errors:
        first = subprocess.Popen(
            argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=errors,
            start_new_session=True, **how,
        )  # fmt: skip
    try:
        yield first
    finally:
        with contextlib.suppress(
            ProcessLookupError, PermissionError
        ):  # macOS: only a dead one left
            os.killpg(first.pid, signal.SIGKILL)
        first.wait()


def _has_ended(first):
    """Whether it has, without taking its number away from it (`Popen.poll` would)."""
    return os.waitid(os.P_PID, first.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is not None


@ON_LINUX
def test_the_clean_up_ends_what_the_session_left_and_no_other_process(tmp_path):
    nap = f"314.{os.getpid()}"
    with _own_group(["sleep", nap], tmp_path / "stranger") as stranger:
        script = f"sleep {nap} & exit 0"
        with _own_group(["/bin/sh", "-c", script], tmp_path / "said") as session:
            assert _within(10, lambda: _has_ended(session) and len(_running(nap)) == 2)
        assert _within(10, lambda: _running(nap) == [stranger.pid]), _running(nap)
        assert not _has_ended(stranger), "a process that the session did not start was killed"


@pytest.mark.installed_binary
@built_here(RAGON)
def test_an_offline_tool_server_is_refused_where_there_is_no_bwrap(account):
    """What every system does without bwrap, and so every Mac."""
    _need_ragon()
    ran, tools = account / "ran", account / "tools"
    tools.mkdir()
    server = {"command": "/bin/sh", "args": ["-c", f"echo ran >> '{ran}'"]}
    compat, start = _approved_server(account, server)
    offline = compat(*start, "--offline", path=str(tools))
    assert offline.returncode == 1, offline.stdout + offline.stderr
    assert "MCP server probe: not started" in offline.stderr, offline.stderr
    assert "bwrap, which is not installed" in offline.stderr, offline.stderr
    assert not ran.exists(), "the refused server ran"


@ON_LINUX
@pytest.mark.installed_binary
@built_here(RAGON)
def test_an_offline_tool_server_sees_no_host_process_and_leaves_none_when_its_session_is_killed(
    account,
):
    """The session is killed outright; the server and what it started in the background both end."""
    _need_ragon()
    seen, errors = account / "seen", account / "errors"
    # Sleep lengths no other process has: the server's own, its child's and one outside.
    own, child, host = (f"{length}.{os.getpid()}" for length in (311, 312, 313))
    listing = "for each in /proc/[0-9]*; do tr '\\0' ' ' < $each/cmdline; echo; done"
    script = (
        f"sleep {child} & {listing} > '{seen}.part'; mv '{seen}.part' '{seen}'; exec sleep {own}"
    )
    _, start = _approved_server(account, {"command": "/bin/sh", "args": ["-c", script]})
    home = str(account / "home")
    env = {"PATH": "/usr/bin:/bin", "HOME": home, "CODEX_HOME": home}
    argv = ["/bin/sh", "-c", '"$@" & wait', "session", RAGON, "compat", *start, "--offline"]
    with (
        _own_group(["sleep", host], account / "outside"),
        _own_group(argv, errors, cwd=account / "work", env=env) as session,
    ):
        _within(20, lambda: seen.exists() or _has_ended(session))
        if not seen.exists():
            said = errors.read_text(encoding="utf-8")
            assert "MCP server probe: not started" in said and "--unshare-pid" in said, said
            assert not _running(own) and not _running(child), "the refused server ran"
            _nothing_shown(said)
        assert _within(10, lambda: _running(own) and _running(child)), (
            "the server and its child run"
        )
        assert host not in seen.read_text(), "the server sees the processes of the host"
        session.kill()
        assert _within(10, lambda: not _running(own) and not _running(child)), (
            "the session was killed and its server or the server's child still runs"
        )
