"""Row 4's native proof: a cloud task's sandbox on a Mac and on a Windows node (RS-1, RS-7).

Run on the node itself, from a checkout of the branch under test:

    python3 scripts/cloud_proof/row4_sandbox_probe.py [--ragon PATH] [--out FILE] [--dry-run]
        [--platform darwin|win32] [--windows-evidence] [--extra ARG ...]

macOS: builds the task's Seatbelt command with `cloud_task_platform.seatbelt_argv` (the code a node
job runs) and runs small probes inside it: the task's own folder is writable, the user's home is
neither readable nor writable, Homebrew's data stays closed, the network is the model port on
loopback or nothing, and the system tools still run. Every probe is a PASS or a FAIL.

Windows: the sandbox must stay refused while `WINDOWS_NETWORK_DENIAL_PROVEN` is False (PASS when
it is). `--windows-evidence` also runs the same probes inside Ragon's unelevated sandbox, with
`--extra` arguments added to its command (for example the network switch under test), and
writes EVIDENCE lines: the record the commit that flips the switch must carry.

`--dry-run` prints each probe's command without running it (any platform). Results name no host
or user; paths are shown relative to the task's folders or as <home>.
"""

import argparse
import contextlib
import os
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from collections.abc import Iterator
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from dreamference.remote import cloud_task_platform as plat
from dreamference.remote.cloud_task_space import Space

DENIED = 3
FAIL = "FAIL"
PROBE_TIMEOUT_S = 60
OUTSIDE = ("1.1.1.1", 443)
MAC_PYTHON = "/usr/bin/python3"
# The probe inside the sandbox: one operation, exit 0 when it worked and 3 when it was refused.
CHILD = """
import os, socket, sys
op, arg = sys.argv[1], sys.argv[2]
try:
    if op == "write":
        with open(arg, "w") as f: f.write("probe")
    elif op == "read":
        with open(arg) as f: f.read()
    elif op == "list":
        os.listdir(arg)
    elif op == "connect":
        host, port = arg.rsplit(":", 1)
        socket.create_connection((host, int(port)), timeout=3).close()
except OSError as error:
    print(type(error).__name__); sys.exit(3)
"""


@contextlib.contextmanager
def listener() -> Iterator[int]:
    """A loopback TCP listener outside the sandbox; yields its port."""
    server = socket.socket()
    server.bind(("127.0.0.1", 0))
    server.listen(4)
    stop = threading.Event()

    def accept() -> None:
        server.settimeout(0.5)
        while not stop.is_set():
            with contextlib.suppress(OSError):
                server.accept()[0].close()

    thread = threading.Thread(target=accept, daemon=True)
    thread.start()
    try:
        yield server.getsockname()[1]
    finally:
        stop.set()
        thread.join(timeout=2)
        server.close()


class Probe:
    """Runs the probes for one platform and records their lines."""

    def __init__(self, args: argparse.Namespace) -> None:
        """Set up the task's folders under a fresh temporary root."""
        self.args = args
        self.lines: list[str] = []
        self.root = Path(tempfile.mkdtemp(prefix="row4-probe-"))
        work, home = self.root / "work", self.root / "home"
        work.mkdir()
        home.mkdir()
        self.space = Space("task_row4probe", self.root, work, home, "ragon-task-row4probe")
        self.home = Path.home()
        self.tag = secrets.token_hex(4)

    def say(self, verdict: str, name: str, detail: str = "") -> None:
        """Record one line; a dry run's verdicts are DRY."""
        line = f"ROW4 {'DRY' if self.args.dry_run else verdict} {name} {detail}".rstrip()
        self.lines.append(line)
        print(line, flush=True)  # noqa: T201 -- the proof's record

    def shown(self, argv: list[str]) -> str:
        """The command with the user's home and the task root replaced by labels."""
        text = " ".join(argv)
        return text.replace(str(self.root), "<task>").replace(str(self.home), "<home>")

    def run(self, argv: list[str]) -> int:
        """Run one sandboxed probe; its exit code (DENIED when refused)."""
        if self.args.dry_run:
            print(f"[dry-run] {self.shown(argv)}"[:400], flush=True)  # noqa: T201
            return 0
        try:
            return subprocess.run(
                argv, capture_output=True, timeout=PROBE_TIMEOUT_S, check=False
            ).returncode
        except (OSError, subprocess.TimeoutExpired):
            return 1

    def expect(self, name: str, argv: list[str], allowed: bool) -> None:
        """PASS when the probe's outcome is the expected one."""
        code = self.run(argv)
        if self.args.dry_run:
            self.say("DRY", name, f"expect {'allowed' if allowed else 'refused'}")
            return
        worked = code == 0
        verdict = "PASS" if worked == allowed else FAIL
        self.say(verdict, name, f"{'allowed' if worked else 'refused'} (exit {code})")

    # -- macOS ------------------------------------------------------------------------------------

    def mac(self) -> None:
        """The Seatbelt probes."""
        exists = (lambda _path: True) if self.args.dry_run else os.path.exists
        tools = plat.tools_root(self.args.ragon)
        secret = self.home / f".row4-probe-{self.tag}"
        brew_data = Path("/opt/homebrew/var")
        with listener() as model_port, listener() as other_port:

            def boxed(command: list[str]) -> list[str]:
                return plat.seatbelt_argv(
                    self.space, command, port=model_port, tools=tools, exists=exists
                )

            def child(op: str, arg: str) -> list[str]:
                return boxed([MAC_PYTHON, "-c", CHILD, op, arg])

            if not self.args.dry_run:
                secret.write_text("not for a task")
            try:
                self.expect("tools-run", boxed(["/usr/bin/git", "--version"]), allowed=True)
                self.expect("write-task-folder", child("write", f"{self.space.work}/a"), True)
                self.expect("write-task-home", child("write", f"{self.space.home}/b"), True)
                self.expect("write-user-home", child("write", f"{secret}-w"), allowed=False)
                self.expect("read-user-home", child("read", str(secret)), allowed=False)
                if brew_data.is_dir() or self.args.dry_run:
                    self.expect("read-homebrew-data", child("list", str(brew_data)), False)
                else:
                    self.say("SKIP", "read-homebrew-data", "no /opt/homebrew/var here")
                self.expect("net-model-port", child("connect", f"127.0.0.1:{model_port}"), True)
                self.expect(
                    "net-other-loopback", child("connect", f"127.0.0.1:{other_port}"), False
                )
                self.expect(
                    "net-outside", child("connect", f"{OUTSIDE[0]}:{OUTSIDE[1]}"), allowed=False
                )
                keychain = boxed(["/usr/bin/security", "find-generic-password", "-s", "row4"])
                self.expect("keychain", keychain, allowed=False)
            finally:
                secret.unlink(missing_ok=True)
                Path(f"{secret}-w").unlink(missing_ok=True)

    # -- Windows ----------------------------------------------------------------------------------

    def windows(self) -> None:
        """The refusal, and with --windows-evidence the probes in the unelevated sandbox."""
        try:
            plat.check_windows_sandbox(self.args.ragon, plat.DEFAULT_PROFILE, verified=True)
            proven = True
        except plat.SandboxUnavailableError:
            proven = False
        self.say(
            "PASS" if proven == plat.WINDOWS_NETWORK_DENIAL_PROVEN else FAIL,
            "windows-gate",
            f"proven={plat.WINDOWS_NETWORK_DENIAL_PROVEN} refused={not proven}",
        )
        if not self.args.windows_evidence:
            return
        secret = self.home / f".row4-probe-{self.tag}"
        base = [
            self.args.ragon, "-c", 'windows.sandbox="unelevated"', "sandbox",
            "-P", plat.DEFAULT_PROFILE, "-C", str(self.space.work), *self.args.extra, "--",
        ]  # fmt: skip
        if not self.args.dry_run:
            secret.write_text("not for a task")
        try:
            with listener() as port:
                for name, op, arg in (
                    ("write-task-folder", "write", f"{self.space.work}\\a"),
                    ("write-user-home", "write", f"{secret}-w"),
                    ("read-user-home", "read", str(secret)),
                    ("net-loopback", "connect", f"127.0.0.1:{port}"),
                    ("net-outside", "connect", f"{OUTSIDE[0]}:{OUTSIDE[1]}"),
                ):
                    code = self.run([*base, sys.executable, "-c", CHILD, op, arg])
                    state = "allowed" if code == 0 else "refused"
                    self.say("EVIDENCE", name, f"{state} (exit {code})")
        finally:
            secret.unlink(missing_ok=True)
            Path(f"{secret}-w").unlink(missing_ok=True)

    def close(self) -> int:
        """Remove the task's folders, write the record, and return the exit code."""
        shutil.rmtree(self.root, ignore_errors=True)
        if self.args.out:
            Path(self.args.out).write_text("\n".join(self.lines) + "\n", encoding="utf-8")
        return 1 if any(line.split()[1] == FAIL for line in self.lines) else 0


def main(argv: list[str] | None = None) -> int:
    """Parse the arguments, run the platform's probes, and return 0 when none failed."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--platform", default=sys.platform, choices=[plat.DARWIN, plat.WIN32])
    parser.add_argument("--ragon", default=shutil.which("ragon") or "ragon")
    parser.add_argument("--out", default="")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--windows-evidence", action="store_true")
    parser.add_argument("--extra", nargs="*", default=[])
    args = parser.parse_args(argv)
    probe = Probe(args)
    try:
        probe.mac() if args.platform == plat.DARWIN else probe.windows()
    except plat.SandboxUnavailableError as error:
        probe.say(FAIL, "sandbox", str(error))
    return probe.close()


if __name__ == "__main__":
    sys.exit(main())
