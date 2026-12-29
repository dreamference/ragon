"""The fresh-machine release check: its plan and its exit codes, with a recording runner (no machine touched)."""

import importlib.util
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "fresh_machine_check.py"
spec = importlib.util.spec_from_file_location("fresh_machine_check", SCRIPT)
assert spec and spec.loader
check = importlib.util.module_from_spec(spec)
sys.modules["fresh_machine_check"] = check
spec.loader.exec_module(check)

BASE = ["--host", "t-worker", "--candidate", "0.9.9.1", "--previous", "0.9.8"]


def recorder(fail_on=None):
    calls = []

    def run(argv):
        text = " ".join(argv)
        calls.append(text)
        bad = fail_on is not None and fail_on in text
        return subprocess.CompletedProcess(argv, 1 if bad else 0, "", "boom" if bad else "")

    return calls, run


def test_a_dry_run_lists_every_step_and_touches_nothing():
    calls, run = recorder()
    lines = []
    assert check.main([*BASE, "--dry-run"], run, lines.append) == 0
    assert [line.split()[0] for line in lines] == [f"F{n}" for n in range(1, 9)]
    assert calls == []


def test_every_step_passing_exits_zero_and_the_container_is_removed():
    calls, run = recorder()
    assert check.main(BASE, run, lambda line: None) == 0
    assert "docker rm -f" in calls[-1]
    assert sum("docker exec" in c and "bash -lc" in c for c in calls) == 8


def test_the_first_failing_step_stops_the_run_with_exit_one():
    calls, run = recorder(fail_on="user list")
    assert check.main(BASE, run, lambda line: None) == 1
    assert not any("ragon update" in c for c in calls)
    assert "docker rm -f" in calls[-1]


@pytest.mark.parametrize(
    ("command", "label"),
    [("apt-get", "install tools"), ("printf %s", "write stand-in"), ("nohup", "start stand-in")],
)
def test_setup_failure_blocks_before_steps_and_removes_container(command, label):
    calls, run = recorder(fail_on=command)
    lines = []
    assert check.main(BASE, run, lines.append) == check.BLOCKED
    assert lines == [f"BLOCKED: {label}: boom"]
    assert command in calls[-2]
    assert "docker rm -f" in calls[-1]
    assert all("bash -lc" not in call for call in calls)


def test_no_container_tool_is_blocked_not_failed():
    _, run = recorder(fail_on="docker run")
    assert check.main(BASE, run, lambda line: None) == 3


def test_the_same_version_twice_is_a_usage_error():
    assert (
        check.main(
            ["--host", "t-w", "--candidate", "1", "--previous", "1"],
            recorder()[1],
            lambda line: None,
        )
        == 2
    )


def test_the_plan_installs_the_previous_release_before_the_upgrade():
    steps = check.plan("0.9.9.1", "0.9.8")
    last = steps[-1].command
    assert last.index("--version 0.9.8") < last.index("ragon update --version 0.9.9.1")


# --- row 38 of the fake-tests audit: the plan is checked against the real CLI, not a recorder ----


def _words(command):
    """Every simple command of a step's shell line, as words (the `&&`, `|` and `;` split it)."""
    import re
    import shlex

    return [shlex.split(part) for part in re.split(r"&&|\|\||\||;", command) if part.strip()]


def test_every_ragon_admin_command_of_the_plan_parses_with_the_real_cli():
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    parser = DreamferenceCLIController.build_parser()
    admin = [
        (step.ident, words)
        for step in check.plan("0.9.9.1", "0.9.8")
        for words in _words(step.command)
        if words and words[0] == "ragon-admin"
    ]
    for ident, words in admin:
        try:
            parser.parse_args(words[1:])
        except SystemExit as stop:  # argparse exits 2 on an unknown subcommand or flag
            raise AssertionError(
                f"{ident}: `{' '.join(words)}` is not a ragon-admin command"
            ) from stop
    assert len(admin) >= 2


def test_no_step_uses_a_command_or_flag_the_cli_does_not_have():
    text = " ".join(step.command for step in check.plan("0.9.9.1", "0.9.8"))
    for invented in ("--stand-in", "accounts first-run", "--password-env", "exec --address"):
        assert invented not in text


# The stand-in's last line in scripts/fresh_machine_check.py, and what the test runs instead: the
# stand-in binds a port of its own and names it on stdout.
SERVER_LINE = "http.server.ThreadingHTTPServer(('127.0.0.1',18555),H).serve_forever()"
SERVER_ON_ANY_PORT = (
    "srv=http.server.ThreadingHTTPServer(('127.0.0.1',0),H)\n"
    "print(srv.server_port,flush=True)\n"
    "srv.serve_forever()"
)
# How long one loopback exchange with the stand-in may take once it has named its port. It only
# turns a hang into a failure, and the one exchange bears what fifty attempts of two seconds bore.
ANSWER_TIMEOUT_S = 30


def test_the_stand_in_model_really_answers_models_and_a_chat():
    import json
    import threading
    import urllib.request

    # The stand-in holds its port from the moment the port is chosen and is listening by the time
    # it has named it. A port probed for here and released could be taken by anything before the
    # stand-in bound it, and a loop of sleeps ends before a slow start.
    assert SERVER_LINE in check.STAND_IN_SOURCE, "the stand-in's last line moved"
    source = check.STAND_IN_SOURCE.replace(SERVER_LINE, SERVER_ON_ANY_PORT)
    server: subprocess.Popen[str] = subprocess.Popen(
        [sys.executable, "-I", "-c", source],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        # A stand-in that neither binds nor ends would leave the read below waiting for good.
        watchdog = threading.Timer(ANSWER_TIMEOUT_S, server.kill)
        watchdog.start()
        port_line = server.stdout.readline()
        watchdog.cancel()
        if not port_line.strip():  # it died before it bound: say why
            server.kill()
            server.wait()
            raise AssertionError(f"the stand-in never bound:\n{server.stderr.read()}")
        base = f"http://127.0.0.1:{int(port_line)}"
        models = json.load(urllib.request.urlopen(f"{base}/v1/models", timeout=ANSWER_TIMEOUT_S))
        assert models["data"][0]["id"]
        request = urllib.request.Request(f"{base}/v1/chat/completions", data=b"{}", method="POST")
        answer = json.load(urllib.request.urlopen(request, timeout=ANSWER_TIMEOUT_S))
        assert answer["choices"][0]["message"]["content"] == "pong"
    finally:
        server.kill()
        server.wait()
        server.stdout.close()
        server.stderr.close()


def test_the_container_gets_its_tools_and_the_stand_in_is_started_before_the_steps():
    calls, run = recorder()
    assert check.main(BASE, run, lambda line: None) == 0
    inside = [c for c in calls if "docker exec" in c]
    setup = inside[0] + inside[1]
    assert "apt-get install" in setup and "curl" in setup and "python3" in setup
    started = next(i for i, c in enumerate(inside) if "nohup" in c and "stand-in-model.py" in c)
    first_step = next(i for i, c in enumerate(inside) if "bash -lc" in c)
    assert started < first_step
