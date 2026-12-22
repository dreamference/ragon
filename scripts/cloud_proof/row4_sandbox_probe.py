"""Row 4's native proof: a cloud task's sandbox on a Mac and on a Windows node (RS-1, RS-7).

Run on the node itself, from a checkout of the branch under test:

    python3 scripts/cloud_proof/row4_sandbox_probe.py [--ragon PATH] [--out FILE] [--dry-run]
        [--platform darwin|win32] [--windows-evidence] [--extra ARG ...]

macOS: builds the task's Seatbelt command with `cloud_task_platform.seatbelt_argv` (the code a node
job runs) and runs small probes inside it: the task's own folder is writable, the user's home is
neither readable nor writable, Homebrew's data stays closed, the network is the model port on
loopback or nothing, the keychain's service is closed, and the system tools and Ragon itself
still run. A refusal counts only as exit 3 from the probe (anything else is an error and FAILs),
and every refusal probe first runs unsandboxed as a control: when the control does not work
either (no route out, nothing to read), the line is INCONCLUSIVE, never PASS. The exit code is 0
only when every line is PASS (or SKIP).

Windows: the sandbox must stay refused while `WINDOWS_NETWORK_DENIAL_PROVEN` is False (PASS when
it is). `--windows-evidence` also runs the same probes inside Ragon's unelevated sandbox, with
`--extra` arguments added to its command (for example the network switch under test), and
writes EVIDENCE lines, each with its unsandboxed control: the record the commit that flips the
switch must carry.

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
from dreamference.remote.cloud_task_isolation import Isolation

DENIED = 3
FAIL = "FAIL"
INCONCLUSIVE = "INCONCLUSIVE"
NOT_PASSING = (FAIL, INCONCLUSIVE)
ALLOWED = "allowed"
ERROR = "error"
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
        # The probe uses its platform's sandbox directly and needs no network namespace.
        space = Isolation(str(self.root), lambda _name: True, lambda _name: None).create(
            "task_row4probe"
        )
        if space is None:
            shutil.rmtree(self.root, ignore_errors=True)
            raise RuntimeError("Could not create the probe's task directories.")
        self.space = space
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

    @staticmethod
    def outcome(code: int, refusal: int | None = DENIED) -> str:
        """`allowed` (exit 0), `refused` (exit `refusal`; any non-zero when None), or `error`."""
        if code == 0:
            return ALLOWED
        return "refused" if refusal is None or code == refusal else ERROR

    def control(self, argv: list[str] | None) -> tuple[bool, str]:
        """Run the probe unsandboxed: True when it works there (so a refusal means something)."""
        if argv is None:
            return True, ""
        code = self.run(argv)
        return code == 0, f"; control {self.outcome(code)} (exit {code})"

    def expect(
        self,
        name: str,
        argv: list[str],
        allowed: bool,
        control: list[str] | None = None,
        refusal: int | None = DENIED,
    ) -> None:
        """PASS when the probe's outcome is the expected one.

        A refusal probe (`allowed` False) names its unsandboxed `control`; when the control fails
        too the line is INCONCLUSIVE. `refusal` is the exit code that means "refused" (None for
        a system command, whose refusal is any non-zero exit once its control worked).
        """
        works, shown = self.control(None if allowed else control)
        code = self.run(argv)
        if self.args.dry_run:
            self.say("DRY", name, f"expect {'allowed' if allowed else 'refused'}")
            return
        state = self.outcome(code, refusal)
        if not works:
            verdict = INCONCLUSIVE
        elif state == ERROR:
            verdict = FAIL
        else:
            verdict = "PASS" if (state == ALLOWED) == allowed else FAIL
        self.say(verdict, name, f"{state} (exit {code}){shown}")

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

            def bare(op: str, arg: str) -> list[str]:
                return [MAC_PYTHON, "-c", CHILD, op, arg]

            def child(op: str, arg: str) -> list[str]:
                return boxed(bare(op, arg))

            def refused(name: str, op: str, arg: str) -> None:
                self.expect(name, child(op, arg), allowed=False, control=bare(op, arg))

            if not self.args.dry_run:
                secret.write_text("not for a task")
            try:
                self.expect("tools-run", boxed(["/usr/bin/git", "--version"]), allowed=True)
                # The task's own tool: it must still start without the keychain's service.
                self.expect("ragon-runs", boxed([self.args.ragon, "--version"]), allowed=True)
                self.expect("write-task-folder", child("write", f"{self.space.work}/a"), True)
                self.expect("write-task-home", child("write", f"{self.space.home}/b"), True)
                refused("write-user-home", "write", f"{secret}-w")
                refused("read-user-home", "read", str(secret))
                if brew_data.is_dir() or self.args.dry_run:
                    refused("read-homebrew-data", "list", str(brew_data))
                else:
                    self.say("SKIP", "read-homebrew-data", "no /opt/homebrew/var here")
                self.expect("net-model-port", child("connect", f"127.0.0.1:{model_port}"), True)
                refused("net-other-loopback", "connect", f"127.0.0.1:{other_port}")
                refused("net-outside", "connect", f"{OUTSIDE[0]}:{OUTSIDE[1]}")
                # Listing the user's keychains needs the keychain's Mach service, which the
                # profile no longer opens; unsandboxed it exits 0.
                keychains = ["/usr/bin/security", "list-keychains", "-d", "user"]
                self.expect(
                    "keychain", boxed(keychains), allowed=False, control=keychains, refusal=None
                )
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
                    bare = [sys.executable, "-c", CHILD, op, arg]
                    _works, shown = self.control(bare)
                    code = self.run([*base, *bare])
                    self.say("EVIDENCE", name, f"{self.outcome(code)} (exit {code}){shown}")
        finally:
            secret.unlink(missing_ok=True)
            Path(f"{secret}-w").unlink(missing_ok=True)

    def close(self) -> int:
        """Remove the task's folders, write the record, and return the exit code."""
        shutil.rmtree(self.root, ignore_errors=True)
        if self.args.out:
            Path(self.args.out).write_text("\n".join(self.lines) + "\n", encoding="utf-8")
        return 1 if any(line.split()[1] in NOT_PASSING for line in self.lines) else 0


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
