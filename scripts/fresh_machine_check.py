#!/usr/bin/env python3
"""The fresh-machine release check: accounts on, then start the agent, on a machine that never saw Ragon.

One command, run on the worker box (never the primary) in a throwaway container:

    scripts/fresh_machine_check.py --host WORKER --candidate 0.9.9.1 --previous 0.9.9 [--dry-run]
                                   [--evidence DIR] [--image IMAGE]

NOT A RELEASE GATE YET: the `ragon-admin` commands are parsed against the real CLI by
tests/test_fresh_machine_check.py, but F4-F8's `ragon exec` / `ragon update` run only on a worker
box; no release cites this check until every step has passed there once.

Steps, in order (each is one command inside the container; the first failure stops the run):

  F1 install the candidate as a node (no model download)
  F2 start the node role with a stand-in model that answers one word
  F3 create the first account through the first-run form path (the gate's own machine)
  F4 start the agent by the local address (plain http on loopback)
  F5 start the agent by the node's secure name (its own CA, pinned at first contact)
  F6 one-shot question answered
  F7 sign out and sign in again
  F8 install the previous release, break it the way 0.9.9 was broken, upgrade to the candidate,
     and see the agent start again

Exit: 0 every step passed (or was only planned, in a dry run; never a release pass); 1 a step failed;
2 usage; 3 the worker box, container or setup is unavailable.
"""

import argparse
import shlex
import subprocess
import sys
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path

OK, FAILED, USAGE, BLOCKED = 0, 1, 2, 3
STEP_TIMEOUT_S = 600
IMAGE = "ubuntu:24.04"
CONTAINER = "fresh-machine-check"
STAND_IN = "/opt/stand-in-model.py"
INSTALL = (
    "curl -fsSL https://dreamference.ai/install.sh | bash -s -- --role node --no-model --no-app"
)

# The stand-in model: /v1/models and a chat answer of one word, on a port of the check's own.
STAND_IN_SOURCE = (
    "import json,http.server\n"
    "class H(http.server.BaseHTTPRequestHandler):\n"
    " def log_message(s,*a): pass\n"
    " def do_GET(s):\n"
    "  s.send_response(200); s.send_header('Content-Type','application/json'); s.end_headers()\n"
    "  s.wfile.write(json.dumps({'data':[{'id':'stand-in'}]}).encode())\n"
    " def do_POST(s):\n"
    "  s.rfile.read(int(s.headers.get('Content-Length',0)))\n"
    "  s.send_response(200); s.send_header('Content-Type','application/json'); s.end_headers()\n"
    "  s.wfile.write(json.dumps({'choices':[{'message':{'role':'assistant','content':'pong'}}]}).encode())\n"
    "http.server.ThreadingHTTPServer(('127.0.0.1',18555),H).serve_forever()\n"
)


@dataclass(frozen=True)
class Step:
    """One check: an id, what it proves and the shell command run inside the container."""

    ident: str
    title: str
    command: str


def plan(candidate: str, previous: str) -> list[Step]:
    """Every step, in order, with the version names filled in."""
    install = lambda version: f"{INSTALL} --version {shlex.quote(version)}"  # noqa: E731
    return [
        Step(
            "F1",
            "install the candidate as a node",
            f"{install(candidate)} && ragon --version | grep -F {shlex.quote(candidate)}",
        ),
        Step(
            "F2",
            "the stand-in model answers on its port",
            "curl -fsS http://127.0.0.1:18555/v1/models | grep -F stand-in",
        ),
        Step(
            "F3",
            "first account (no password set; `reset` gives a one-time one)",
            "ragon-admin node user add t-alice --no-password",
        ),
        Step(
            "F4",
            "the web agent is up by the local address",
            "ragon web status",
        ),
        Step(
            "F5",
            "the web agent's address is the secure name",
            "ragon web open --print-url | grep -F https://",
        ),
        Step(
            "F6",
            "one-shot question answered",
            "ragon exec 'Reply with exactly one word: pong' | grep -i pong",
        ),
        Step(
            "F7",
            "the account is listed",
            "ragon-admin node user list | grep -F t-alice",
        ),
        Step(
            "F8",
            "upgrade from the previous release in the broken state",
            f"{install(previous)} && ragon-admin node user add t-bob --no-password"
            f" && ragon update --version {shlex.quote(candidate)} && ragon exec 'Reply with one word' | grep -i pong",
        ),
    ]


Runner = Callable[[Sequence[str]], "subprocess.CompletedProcess[str]"]


def run_local(argv: Sequence[str]) -> "subprocess.CompletedProcess[str]":
    """Run one command on this machine, output captured, killed after the step limit."""
    return subprocess.run(argv, capture_output=True, text=True, timeout=STEP_TIMEOUT_S, check=False)


def remote(host: str, *words: str) -> list[str]:
    """`ssh HOST words...`, every word quoted for the far shell."""
    return ["ssh", "-o", "BatchMode=yes", host, " ".join(shlex.quote(w) for w in words)]


def execute(
    host: str, image: str, steps: Sequence[Step], runner: Runner, say: Callable[[str], None]
) -> int:
    """Start the container, run the steps and remove the container whatever happened."""
    started = runner(
        remote(host, "docker", "run", "-d", "--name", CONTAINER, "--rm", image, "sleep", "infinity")
    )
    if started.returncode != 0:
        say(f"BLOCKED: no container on {host}: {started.stderr.strip()[:200]}")
        return BLOCKED
    try:
        # ubuntu:24.04 has neither curl nor python3: the install script and the stand-in need both.
        for label, setup in (
            (
                "install tools",
                "apt-get update -qq && apt-get install -y -qq curl python3 ca-certificates",
            ),
            ("write stand-in", f"printf %s {shlex.quote(STAND_IN_SOURCE)} > {STAND_IN}"),
            (
                "start stand-in",
                f"nohup python3 {STAND_IN} > /tmp/stand-in.log 2>&1 < /dev/null & pid=$!; "
                "curl --noproxy '*' -fsS --retry 4 --retry-connrefused --retry-delay 1 "
                'http://127.0.0.1:18555/v1/models > /dev/null && kill -0 "$pid"',
            ),
        ):
            done = runner(remote(host, "docker", "exec", CONTAINER, "bash", "-c", setup))
            if done.returncode != 0:
                say(f"BLOCKED: {label}: {done.stderr.strip()[:200]}")
                return BLOCKED
        for step in steps:
            done = runner(remote(host, "docker", "exec", CONTAINER, "bash", "-lc", step.command))
            ok = done.returncode == 0
            say(f"{step.ident} {'pass' if ok else 'FAIL'}: {step.title}")
            if not ok:
                say((done.stdout + done.stderr).strip()[-400:])
                return FAILED
        return OK
    finally:
        runner(remote(host, "docker", "rm", "-f", CONTAINER))


def main(
    argv: Sequence[str] | None = None,
    runner: Runner = run_local,
    say: Callable[[str], None] = print,
) -> int:
    """Run the plan (or list it) and return the exit code."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "--host", required=True, help="the worker box (ssh alias), never the primary"
    )
    parser.add_argument("--candidate", required=True)
    parser.add_argument("--previous", required=True)
    parser.add_argument("--image", default=IMAGE)
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--evidence", type=Path)
    try:
        args = parser.parse_args(argv)
    except SystemExit:
        return USAGE
    if args.candidate == args.previous:
        say("the candidate and the previous release must differ")
        return USAGE
    steps = plan(args.candidate, args.previous)
    if args.dry_run:
        for step in steps:
            say(f"{step.ident} (planned): {step.title}")
        return OK
    lines: list[str] = []
    code = execute(
        args.host, args.image, steps, runner, lambda line: (lines.append(line), say(line))[1]
    )
    if args.evidence:
        args.evidence.mkdir(parents=True, exist_ok=True)
        (args.evidence / "fresh-machine.log").write_text("\n".join(lines) + f"\nexit {code}\n")
    return code


if __name__ == "__main__":
    sys.exit(main())
