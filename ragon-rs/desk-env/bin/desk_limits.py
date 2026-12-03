"""Process limits and serialization shared by the desk conversion commands."""

import contextlib
import os
import re
import signal
import subprocess
import sys
from pathlib import Path
from urllib.parse import quote

GIB = 1024**3
CONVERSION_SECONDS = 60


def size_bytes(value: str) -> int:
    """Read a positive byte count, optionally with a binary K, M or G suffix."""
    match = re.fullmatch(r"([0-9]{1,19})([KMG])?(?:i?B)?", value.strip(), re.IGNORECASE)
    if match is None:
        raise ValueError("Invalid memory cap. Use a size such as 512M or 4G.")
    number, unit = match.groups()
    size = int(number) * 1024 ** {"": 0, "K": 1, "M": 2, "G": 3}[(unit or "").upper()]
    if not 0 < size < 2**63:
        raise ValueError("Memory cap is outside the supported range.")
    return size


def scope_for(cap: int) -> list[str]:
    """Use a user scope when the session bus and the scope manager are reachable."""
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if sys.platform != "linux" or not runtime or not (Path(runtime) / "bus").is_socket():
        return []
    for directory in (Path("/usr/bin"), Path("/bin")):
        executable = directory / "systemd-run"
        if os.access(executable, os.X_OK):
            scope = [
                "/usr/bin/env",
                f"DBUS_SESSION_BUS_ADDRESS=unix:path={quote(runtime)}/bus",
                str(executable),
                "--user",
                "--scope",
                "--quiet",
                f"--property=MemoryMax={cap}",
            ]
            try:
                probe = subprocess.run(
                    [*scope, "--", "/bin/true"],
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=2,
                    check=False,
                )
            except (OSError, subprocess.TimeoutExpired):
                return []
            return [*scope, "--"] if probe.returncode == 0 else []
    return []


def apply_address_limit(cap: int) -> None:
    """Apply a POSIX address-space limit without widening inherited limits."""
    import resource

    soft, hard = resource.getrlimit(resource.RLIMIT_AS)
    limit = min(bound for bound in (cap, soft, hard) if bound != resource.RLIM_INFINITY)
    resource.setrlimit(resource.RLIMIT_AS, (limit, limit))


@contextlib.contextmanager
def conversion_lock(path: Path):
    """Hold the same advisory lock across office and PDF tools."""
    with path.open("r+b") as lock:
        if os.name == "nt":
            from desk_windows import lock_file

            lock_file(lock)
        else:
            import fcntl

            fcntl.flock(lock, fcntl.LOCK_EX)
        yield


@contextlib.contextmanager
def handle_termination():
    """Unwind subprocess and lock cleanup when the calling shell terminates us."""

    def interrupted(signum, _frame):
        raise SystemExit(128 + signum)

    signals = [signal.SIGTERM]
    if os.name != "nt":
        signals.append(signal.SIGHUP)
    previous = {sig: signal.signal(sig, interrupted) for sig in signals}
    try:
        yield
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)


def run_conversion(command: list[str], env: dict[str, str] | None = None) -> int:
    """Run one conversion and clean up its process group on exit."""
    windows = os.name == "nt"
    with subprocess.Popen(command, env=env, start_new_session=not windows) as child:
        try:
            code = child.wait(timeout=CONVERSION_SECONDS)
        except subprocess.TimeoutExpired:
            print("Desk conversion exceeded 60 seconds.", file=sys.stderr)
            return 124
        finally:
            # Even a successful native command can leave helpers in the group.
            with contextlib.suppress(ProcessLookupError):
                if windows:
                    child.kill()  # Closing its Job Object kills all descendants.
                else:
                    os.killpg(child.pid, signal.SIGKILL)
    return code if code >= 0 else 128 - code
