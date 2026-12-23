r"""Box proof of session placement on two nodes (placement row 4; remote sessions spec §7.2, T13, S22).

Runs on a client machine that has `ragon` installed and is signed in (`ragon login`) to the
primary of a two-node group; reaches each node over ssh only to read and to stop and start its
model gate. Every case prints what it checked; the script exits 0 only when every check held.

    python3 scripts/placement_box_proof.py --primary <ssh host> --secondary <ssh host> \\
        --primary-node <node id> --secondary-node <node id> --primary-address <address> \\
        --secondary-address <address> [--dry-run] [--report FILE]

Cases, in order (each needs the ones before it):

1. `preflight`: `ragon` answers; both gates are active.
2. `remembered`: `ragon node use <primary address>` remembers the primary; `ragon node remote
   place` (no `--address`) reaches it at its certificate name with the pin checked, and
   `attach-check` refuses the bare address, which the certificate does not name.
3. `choice`: `ragon --remote --node <secondary>` says the session goes there, and afterwards the
   primary sends the next session to the secondary as the node used last (S22: choice, then last).
4. `notice`: a bare `ragon --remote` prints one line naming the node and why before the session.
5. `least-loaded`: `ragon node remote place --auto` skips the last node for the least loaded one.
6. `closed-gate`: with the secondary's gate stopped, the view shows it down, the next session goes
   to the primary, and `--node <secondary>` is refused in one sentence; the gate is started again.
7. `secondary-gate`: with the secondary remembered (the launcher's gate is a secondary), a bare
   `ragon --remote` still goes to the primary (the CA bundle of RS17).
8. `primary-down`: with the primary's gate stopped, a bare `ragon --remote` ends with a refusal
   within the time limit instead of hanging; the gate is started again.

A stopped gate is always started again (also on a failure or Ctrl-C), and the whole run stops at
`--budget-min` (60, the longest hold of a box slot). Tokens never appear in argv or output.
"""

from __future__ import annotations

import argparse
import contextlib
import os
import re
import shlex
import signal
import subprocess
import sys
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from pathlib import Path

GATE_UNIT = "ragon-model-gate.service"
STATUS_TTL_S = 6
SESSION_S = 25
COMMAND_TIMEOUT_S = 60
BUDGET_MIN = 60
STOP, START, ACTIVE, DOWN = "stop", "start", "active", "down"
LEAST_LOADED = "the least loaded node"
MASKS = (
    (re.compile(r"(?i)(bearer\s+)\S+"), r"\1***"),
    (re.compile(r"sk-ragon-[A-Za-z0-9_\-]+"), "sk-ragon-***"),
    (re.compile(r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+(\.[A-Za-z0-9_\-]*)?"), "eyJ***"),
)
ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07")


def mask(text: str) -> str:
    """The text with anything that looks like a credential masked."""
    for pattern, replacement in MASKS:
        text = pattern.sub(replacement, text)
    return text


def next_session(view: str) -> tuple[str, str] | None:
    """(node, reason in words) from `ragon node remote place`, or None when no node can take it."""
    found = re.search(r"Your next session goes to (\S+) \(([^)]*)\)\.", view)
    return (found.group(1), found.group(2)) if found else None


def node_state(view: str, node: str) -> str | None:
    """The state word `place` prints for `node` (ready, down, full, ...), or None if not listed."""
    found = re.search(rf"^\s+{re.escape(node)}(?: \(primary\))?: ([^,\n]+)", view, re.MULTILINE)
    return found.group(1).strip() if found else None


def session_notice(text: str) -> tuple[str, str] | None:
    """(node, reason in words) from the line before a `ragon --remote` session, or None."""
    found = re.search(r"Session on (\S+) \(([^)]*)\)\. Another node: ragon --remote --node", text)
    return (found.group(1), found.group(2)) if found else None


@dataclass
class Result:
    """What one command printed and how it ended."""

    code: int
    text: str


@dataclass
class Proof:
    """One run against two nodes: the commands it runs, the checks it made, the gates it stopped."""

    args: argparse.Namespace
    run: Callable[[Sequence[str], int], Result] = field(default_factory=lambda: run_local)
    session: Callable[[Sequence[str], int], Result] = field(default_factory=lambda: run_session)
    lines: list[str] = field(default_factory=list)
    failed: list[str] = field(default_factory=list)
    stopped: list[str] = field(default_factory=list)
    started_at: float = field(default_factory=time.monotonic)

    def say(self, line: str) -> None:
        """Prints a line (credentials masked) and keeps it for the report."""
        line = mask(line)
        self.lines.append(line)
        sys.stdout.write(line + "\n")
        sys.stdout.flush()

    def check(self, ok: bool, what: str) -> bool:
        """Records one check; returns whether it held."""
        self.say(f"  {'ok  ' if ok else 'FAIL'} {what}")
        if not ok:
            self.failed.append(what)
        return ok

    def budget_left(self) -> bool:
        """Whether the run is still inside its time budget."""
        return time.monotonic() - self.started_at < self.args.budget_min * 60

    def ragon(self, *words: str, timeout: int = COMMAND_TIMEOUT_S) -> Result:
        """Runs `ragon <words>` on this client."""
        argv = [self.args.ragon, *words]
        self.say(f"$ {shlex.join(argv)}")
        if self.args.dry_run:
            return Result(0, "")
        result = self.run(argv, timeout)
        for line in result.text.strip().splitlines()[-12:]:
            self.say(f"  | {line}")
        return result

    def remote_session(self, *words: str) -> Result:
        """Runs `ragon --remote <words>` in a terminal for the session time."""
        argv = [self.args.ragon, "--remote", *words]
        self.say(f"$ {shlex.join(argv)}  (in a terminal, {self.args.session_s} s)")
        if self.args.dry_run:
            return Result(0, "")
        result = self.session(argv, self.args.session_s)
        for line in result.text.strip().splitlines()[:6]:
            self.say(f"  | {line}")
        return result

    def ssh(self, host: str, command: str) -> Result:
        """Runs one command on a node."""
        argv = ["ssh", "-o", "BatchMode=yes", host, command]
        self.say(f"$ {shlex.join(argv)}")
        if self.args.dry_run:
            return Result(0, "")
        return self.run(argv, COMMAND_TIMEOUT_S)

    def gate(self, host: str, action: str) -> Result:
        """Stops, starts or queries the model gate on a node; remembers what it stopped."""
        command = self.args.gate_command.format(action=action, unit=self.args.gate_unit)
        # Remembered before the command runs and whatever it answers: a stop that timed out over
        # ssh may still have reached the node, and a start of a gate that runs is harmless.
        if action == STOP and host not in self.stopped:
            self.stopped.append(host)
        result = self.ssh(host, command)
        if action == START and result.code == 0 and host in self.stopped:
            self.stopped.remove(host)
        return result

    def settle(self) -> None:
        """Waits out the primary's cached view of its peers."""
        self.say(f"  (waiting {STATUS_TTL_S} s for the primary's view of its peers)")
        if not self.args.dry_run:
            time.sleep(STATUS_TTL_S)

    def view(self) -> str:
        """The primary's placement view as `ragon node remote place` prints it."""
        return self.ragon("node", "remote", "place").text

    def restore(self) -> None:
        """Starts every gate this run stopped, whatever happened before."""
        for host in list(self.stopped):
            self.check(self.gate(host, START).code == 0, f"the gate on {host} is started again")


def run_local(argv: Sequence[str], timeout: int) -> Result:
    """Runs a command here; its output (stdout and stderr) and exit code."""
    try:
        done = subprocess.run(
            list(argv), capture_output=True, text=True, timeout=timeout, check=False
        )
    except subprocess.TimeoutExpired as error:
        out = (error.stdout or b"") + (error.stderr or b"")
        return Result(124, out.decode("utf-8", "replace") if isinstance(out, bytes) else str(out))
    return Result(done.returncode, done.stdout + done.stderr)


def run_session(argv: Sequence[str], seconds: int) -> Result:
    """Runs an interactive `ragon --remote` in a terminal for `seconds`, then ends it.

    Code 0: it was still running (the session started), else its own exit code.
    """
    import pty
    import select

    pid, fd = pty.fork()
    if pid == 0:
        env = {**os.environ, "TERM": "xterm-256color", "COLUMNS": "120", "LINES": "40"}
        try:
            os.execvpe(argv[0], list(argv), env)
        finally:
            os._exit(127)
    seen = b""
    deadline = time.monotonic() + seconds
    ended = False
    while time.monotonic() < deadline:
        ready, _, _ = select.select([fd], [], [], 0.5)
        if not ready:
            continue
        try:
            chunk = os.read(fd, 65536)
        except OSError:
            ended = True
            break
        if not chunk:
            ended = True
            break
        seen += chunk
    if not ended:
        os.kill(pid, signal.SIGTERM)
        time.sleep(1)
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGKILL)
    _, status = os.waitpid(pid, 0)
    with contextlib.suppress(OSError):
        os.close(fd)
    text = ANSI.sub("", seen.decode("utf-8", "replace")).replace("\r", "")
    return Result(os.waitstatus_to_exitcode(status) if ended else 0, text)


def case_preflight(proof: Proof) -> None:
    """Case 1: ragon answers and both gates are active."""
    a = proof.args
    proof.check(proof.ragon("--version").code == 0, "ragon answers on this client")
    for host in (a.primary, a.secondary):
        active = proof.ssh(host, a.gate_command.format(action="is-active", unit=a.gate_unit))
        proof.check(a.dry_run or active.text.strip() == ACTIVE, f"the gate on {host} is active")


def case_remembered(proof: Proof) -> None:
    """Case 2: the remembered primary is dialled by name with the pin checked."""
    a = proof.args
    proof.check(
        proof.ragon("node", "use", a.primary_address).code == 0,
        "the primary is the remembered node",
    )
    proof.ragon("node", "remote", "place", "--clear")
    view = proof.view()
    proof.check(
        a.dry_run or next_session(view) is not None,
        "place reaches the remembered primary by name, pin checked",
    )
    by_address = proof.ragon(
        "node", "remote", "attach-check", address_url(a.primary_address, a.port)
    )
    proof.check(
        a.dry_run or (by_address.code != 0 and CONNECT_FAILED in by_address.text),
        "the bare address is refused: the certificate names the node, not an address",
    )


def case_choice(proof: Proof) -> None:
    """Case 3: `--node` picks the node; it becomes the node used last."""
    a = proof.args
    started = proof.remote_session("--node", a.secondary_node)
    notice = session_notice(started.text)
    proof.check(
        a.dry_run or (notice is not None and notice[0] == a.secondary_node),
        f"the notice names {a.secondary_node} (your choice)",
    )
    proof.check(a.dry_run or started.code == 0, "the session started (no refusal, no TLS error)")
    proof.settle()
    nxt = next_session(proof.view())
    proof.check(
        a.dry_run or nxt == (a.secondary_node, "the node you used last"),
        f"the next session goes to {a.secondary_node}, the node used last (S22)",
    )


def case_notice(proof: Proof) -> None:
    """Case 4: one line before a bare `ragon --remote`."""
    a = proof.args
    started = proof.remote_session()
    proof.check(
        a.dry_run or session_notice(started.text) is not None,
        "one line says where the session goes and why",
    )
    proof.check(a.dry_run or started.code == 0, "the session started")


def case_least_loaded(proof: Proof) -> None:
    """Case 5: `--auto` goes to the least loaded node."""
    a = proof.args
    proof.check(proof.ragon("node", "remote", "place", "--auto").code == 0, "--auto is accepted")
    view = proof.view()
    nxt = next_session(view)
    proof.check(
        a.dry_run or (nxt is not None and nxt[1] == LEAST_LOADED),
        "--auto sends the next session to the least loaded node",
    )
    proof.ragon("node", "remote", "place", "--clear")


def case_closed_gate(proof: Proof) -> None:
    """Case 6: a closed gate is skipped, and choosing it is refused."""
    a = proof.args
    if not proof.check(
        proof.gate(a.secondary, STOP).code == 0, f"the gate on {a.secondary} is stopped"
    ):
        return
    try:
        proof.settle()
        view = proof.view()
        proof.check(
            a.dry_run or node_state(view, a.secondary_node) == DOWN,
            f"the view shows {a.secondary_node} down",
        )
        nxt = next_session(view)
        proof.check(
            a.dry_run or (nxt is not None and nxt[0] == a.primary_node),
            f"the next session goes to {a.primary_node}, not the closed gate",
        )
        proof.ragon("node", "remote", "place", a.secondary_node)
        refused = proof.view()
        proof.check(
            a.dry_run
            or f"The node you chose ({a.secondary_node}) cannot take a session now." in refused,
            f"choosing the closed {a.secondary_node} is refused in one sentence",
        )
        started = proof.remote_session("--node", a.secondary_node)
        proof.check(
            a.dry_run or started.code != 0,
            f"a session with --node {a.secondary_node} does not start on the closed gate",
        )
        proof.ragon("node", "remote", "place", "--clear")
    finally:
        proof.check(
            proof.gate(a.secondary, START).code == 0,
            f"the gate on {a.secondary} is started again",
        )
        proof.settle()


def case_secondary_gate(proof: Proof) -> None:
    """Case 7: behind a secondary gate, a bare `--remote` still reaches the primary."""
    a = proof.args
    try:
        proof.check(
            proof.ragon("node", "use", a.secondary_address).code == 0,
            "the secondary is the remembered node",
        )
        started = proof.remote_session()
        proof.check(
            a.dry_run or session_notice(started.text) is not None,
            "a bare --remote reaches the primary's placement",
        )
        proof.check(
            a.dry_run or started.code == 0,
            "the session started through the CA bundle (no TLS error)",
        )
    finally:
        proof.check(
            proof.ragon("node", "use", a.primary_address).code == 0,
            "the primary is remembered again",
        )


def case_primary_down(proof: Proof) -> None:
    """Case 8: the primary down ends in a refusal, not a hang."""
    a = proof.args
    if not proof.check(
        proof.gate(a.primary, STOP).code == 0, f"the gate on {a.primary} is stopped"
    ):
        return
    try:
        started = proof.remote_session()
        proof.check(
            a.dry_run or started.code not in (0, 124),
            "a bare --remote ends with a refusal while the primary is down, without hanging",
        )
    finally:
        proof.check(
            proof.gate(a.primary, START).code == 0, f"the gate on {a.primary} is started again"
        )


CASES: dict[str, Callable[[Proof], None]] = {
    "preflight": case_preflight,
    "remembered": case_remembered,
    "choice": case_choice,
    "notice": case_notice,
    "least-loaded": case_least_loaded,
    "closed-gate": case_closed_gate,
    "secondary-gate": case_secondary_gate,
    "primary-down": case_primary_down,
}


CONNECT_FAILED = "Could not connect and verify the node:"


def address_url(address: str, default_port: int) -> str:
    """A wss URL for the bare address, from any form `ragon node use` accepts."""
    host = address.strip()
    host = host.split("://", 1)[-1].split("/", 1)[0]
    port = str(default_port)
    if host.startswith("["):
        end = host.find("]")
        tail = host[end + 1 :]
        host = host[1:end]
        if tail.startswith(":") and tail[1:].isdigit():
            port = tail[1:]
    elif host.count(":") == 1:
        host, embedded = host.split(":")
        if embedded.isdigit():
            port = embedded
    return f"wss://{bracket(host)}:{port}/"


def bracket(address: str) -> str:
    """An address as it sits in a URL (IPv6 in brackets)."""
    return f"[{address}]" if address.count(":") > 1 else address


def parse(argv: Sequence[str]) -> argparse.Namespace:
    """The run's arguments."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--primary", required=True, help="ssh name of the primary")
    parser.add_argument("--secondary", required=True, help="ssh name of the secondary")
    parser.add_argument(
        "--primary-node", required=True, help="the primary's node id, as place prints it"
    )
    parser.add_argument(
        "--secondary-node", required=True, help="the secondary's node id, as place prints it"
    )
    parser.add_argument(
        "--primary-address", required=True, help="the primary's address for ragon node use"
    )
    parser.add_argument(
        "--secondary-address", required=True, help="the secondary's address for ragon node use"
    )
    parser.add_argument("--port", type=int, default=8000)
    parser.add_argument("--ragon", default="ragon", help="the ragon binary on this client")
    parser.add_argument("--gate-unit", default=GATE_UNIT)
    parser.add_argument(
        "--gate-command",
        default="systemctl --user {action} {unit}",
        help="how to stop, start and query a gate over ssh ({action}, {unit})",
    )
    parser.add_argument(
        "--session-s", type=int, default=SESSION_S, help="how long each session runs"
    )
    parser.add_argument(
        "--budget-min", type=int, default=BUDGET_MIN, help="the run stops after this"
    )
    parser.add_argument("--cases", default=",".join(CASES), help="comma-separated, in order")
    parser.add_argument("--dry-run", action="store_true", help="print the commands, run nothing")
    parser.add_argument("--report", type=Path, help="also write the lines here")
    args = parser.parse_args(list(argv))
    unknown = [name for name in args.cases.split(",") if name not in CASES]
    if unknown:
        parser.error(f"unknown cases: {', '.join(unknown)} (known: {', '.join(CASES)})")
    return args


def main(argv: Sequence[str] | None = None, proof: Proof | None = None) -> int:
    """Runs the cases in order; 0 when every check held (or on a dry run)."""
    args = parse(sys.argv[1:] if argv is None else argv)
    proof = proof or Proof(args)
    proof.args = args
    try:
        for name in args.cases.split(","):
            if not proof.budget_left():
                proof.check(False, f"the {args.budget_min}-minute budget ran out before {name}")
                break
            proof.say(f"## {name}")
            CASES[name](proof)
    except KeyboardInterrupt:
        proof.check(False, "interrupted")
    finally:
        proof.restore()
    verdict = (
        "DRY RUN"
        if args.dry_run
        else ("PASS" if not proof.failed else f"FAIL ({len(proof.failed)})")
    )
    proof.say(f"## result: {verdict}")
    if args.report:
        args.report.write_text("\n".join(proof.lines) + "\n", encoding="utf-8")
    return 0 if args.dry_run or not proof.failed else 1


if __name__ == "__main__":
    sys.exit(main())
