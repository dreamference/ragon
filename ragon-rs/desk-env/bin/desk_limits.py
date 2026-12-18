"""Process limits and serialization shared by the desk conversion commands."""

import contextlib
import os
import re
import select
import selectors
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path
from urllib.parse import quote

GIB = 1024**3
CONVERSION_SECONDS = 60
PR_SET_PDEATHSIG = 1
TIMEOUT_EXIT = 124
KILLED_EXIT = 137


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


def scope_for(cap: int, runtime_seconds: int | None = None) -> list[str]:
    """Use a user scope when the session bus and the scope manager are reachable."""
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if sys.platform != "linux" or not runtime or not (Path(runtime) / "bus").is_socket():
        return []
    properties = [f"--property=MemoryMax={cap}"]
    if runtime_seconds is not None:
        properties.append(f"--property=RuntimeMaxSec={runtime_seconds}s")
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
                *properties,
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
    if sys.platform in ("darwin", "win32"):
        return
    import resource

    soft, hard = resource.getrlimit(resource.RLIMIT_AS)
    bounds = [
        bound for bound in (cap, soft, hard) if bound >= 0 and bound != resource.RLIM_INFINITY
    ]
    if not bounds:
        return
    limit = min(bounds)
    with contextlib.suppress(ValueError):
        resource.setrlimit(resource.RLIMIT_AS, (limit, limit))


@contextlib.contextmanager
def conversion_lock(path: Path):
    """Hold the same advisory lock across office and PDF tools."""
    with path.open("rb") as lock:
        if os.name == "nt":
            from desk_windows import lock_file

            lock_file(lock)
            yield None
        else:
            import fcntl

            fcntl.flock(lock, fcntl.LOCK_EX)
            yield lock.fileno()


@contextlib.contextmanager
def handle_termination():
    """Unwind subprocess and lock cleanup when the calling shell terminates us."""
    if threading.current_thread() is not threading.main_thread():
        yield
        return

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


def _arm_linux_pdeathsig(sig: int, expected_ppid: int) -> bool:
    if sys.platform != "linux":
        return os.getppid() != expected_ppid
    import ctypes

    libc = ctypes.CDLL(None, use_errno=True)
    libc.prctl(PR_SET_PDEATHSIG, sig, 0, 0, 0)
    return os.getppid() != expected_ppid


def _lifeline_closed(fd: int) -> bool:
    try:
        return os.read(fd, 1) == b""
    except BlockingIOError:
        return False


def _drain_fd(fd: int) -> None:
    with contextlib.suppress(BlockingIOError):
        while os.read(fd, 64):
            pass


def _terminate_conversion_group(child: subprocess.Popen, cleanup_dir: str) -> None:
    with contextlib.suppress(ProcessLookupError, PermissionError):
        os.killpg(child.pid, signal.SIGKILL)
    with contextlib.suppress(subprocess.TimeoutExpired):
        child.wait(timeout=5)
    deadline = time.monotonic() + 1.0
    while time.monotonic() < deadline:
        try:
            os.killpg(child.pid, 0)
        except (ProcessLookupError, PermissionError):
            break
        time.sleep(0.005)
    if cleanup_dir:
        shutil.rmtree(cleanup_dir, ignore_errors=True)


class _ParentMonitor:
    """Wait for signal wakeups, lifeline EOF or macOS NOTE_EXIT without polling."""

    def __init__(self, caller_pid: int, lifeline_fd: int, sig_r: int) -> None:
        self.caller_pid = caller_pid
        self.lifeline_fd = lifeline_fd
        self.sig_r = sig_r
        self.caller_gone = _arm_linux_pdeathsig(signal.SIGTERM, caller_pid)
        self._kqueue = select.kqueue() if hasattr(select, "kqueue") else None
        self._selector = None if self._kqueue is not None else selectors.DefaultSelector()
        if self._kqueue is not None:
            self._kqueue.control(
                [
                    select.kevent(
                        lifeline_fd, filter=select.KQ_FILTER_READ, flags=select.KQ_EV_ADD
                    ),
                    select.kevent(sig_r, filter=select.KQ_FILTER_READ, flags=select.KQ_EV_ADD),
                ],
                0,
                0,
            )
            try:
                self._kqueue.control(
                    [
                        select.kevent(
                            caller_pid,
                            filter=select.KQ_FILTER_PROC,
                            flags=select.KQ_EV_ADD | select.KQ_EV_ONESHOT,
                            fflags=select.KQ_NOTE_EXIT,
                        )
                    ],
                    0,
                    0,
                )
            except OSError:
                self.caller_gone = True
        elif self._selector is not None:
            self._selector.register(lifeline_fd, selectors.EVENT_READ)
            self._selector.register(sig_r, selectors.EVENT_READ)

    def caller_exited(self) -> bool:
        if (
            self.caller_gone
            or os.getppid() != self.caller_pid
            or _lifeline_closed(self.lifeline_fd)
        ):
            self.caller_gone = True
        return self.caller_gone

    def wait(self, timeout: float) -> None:
        if self._kqueue is not None:
            for event in self._kqueue.control(None, 4, timeout):
                if event.filter == select.KQ_FILTER_PROC:
                    self.caller_gone = True
        elif self._selector is not None:
            self._selector.select(timeout)
        _drain_fd(self.sig_r)

    def close(self) -> None:
        if self._kqueue is not None:
            self._kqueue.close()
        if self._selector is not None:
            self._selector.close()


def _child_preexec(supervisor_pid: int):
    if sys.platform != "linux":
        return None

    def arm() -> None:
        if _arm_linux_pdeathsig(signal.SIGKILL, supervisor_pid):
            os._exit(KILLED_EXIT)

    return arm


def _run_supervised_child(
    command: list[str],
    monitor: _ParentMonitor,
    timeout_seconds: float,
    cleanup_dir: str,
    interrupted,
) -> tuple[int | None, bool]:
    preexec = _child_preexec(os.getpid())
    with subprocess.Popen(command, start_new_session=True, preexec_fn=preexec) as child:
        deadline = time.monotonic() + timeout_seconds
        try:
            while True:
                code = child.poll()
                if code is not None or interrupted() or monitor.caller_exited():
                    return code, False
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return None, True
                monitor.wait(remaining)
        finally:
            _terminate_conversion_group(child, cleanup_dir)


def _supervise(argv: list[str]) -> int:
    caller_pid, lifeline_fd, status_fd, lock_fd = map(int, argv[:4])
    timeout_seconds = float(argv[4])
    cleanup_dir = argv[5]
    command = argv[6:]

    for fd in (lifeline_fd, status_fd, lock_fd):
        if fd >= 0:
            os.set_inheritable(fd, False)
    os.set_blocking(lifeline_fd, False)

    sig_r, sig_w = os.pipe()
    os.set_blocking(sig_r, False)
    os.set_blocking(sig_w, False)
    signaled = False

    def on_signal(signum, _frame):
        nonlocal signaled
        if signum != signal.SIGCHLD:
            signaled = True

    for sig in (signal.SIGCHLD, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, on_signal)
    signal.set_wakeup_fd(sig_w)

    monitor = _ParentMonitor(caller_pid, lifeline_fd, sig_r)
    try:
        if monitor.caller_exited():
            if cleanup_dir:
                shutil.rmtree(cleanup_dir, ignore_errors=True)
            return KILLED_EXIT
        code, timed_out = _run_supervised_child(
            command, monitor, timeout_seconds, cleanup_dir, lambda: signaled
        )
    finally:
        signal.set_wakeup_fd(-1)
        monitor.close()
        os.close(sig_r)
        os.close(sig_w)

    if timed_out:
        with contextlib.suppress(OSError):
            os.write(status_fd, b"T")
        return TIMEOUT_EXIT
    if code is None:
        return KILLED_EXIT
    exit_code = code if code >= 0 else 128 - code
    with contextlib.suppress(OSError):
        os.write(status_fd, f"E{exit_code}".encode("ascii"))
    return exit_code


def _run_windows_conversion(
    command: list[str], env: dict[str, str] | None, cleanup_dir: Path | None
) -> int:
    try:
        with subprocess.Popen(command, env=env) as child:
            try:
                code = child.wait(timeout=CONVERSION_SECONDS)
            except subprocess.TimeoutExpired:
                print("Desk conversion exceeded 60 seconds.", file=sys.stderr)
                return TIMEOUT_EXIT
            finally:
                with contextlib.suppress(ProcessLookupError):
                    child.kill()
        return code if code >= 0 else 128 - code
    finally:
        if cleanup_dir is not None:
            shutil.rmtree(cleanup_dir, ignore_errors=True)


def _read_status(fd: int) -> bytes:
    chunks: list[bytes] = []
    while chunk := os.read(fd, 32):
        chunks.append(chunk)
    return b"".join(chunks)


def run_conversion(
    command: list[str],
    env: dict[str, str] | None = None,
    *,
    lock_fd: int | None = None,
    cleanup_dir: Path | None = None,
) -> int:
    """Run one conversion and clean up its process group on exit or caller kill."""
    if os.name == "nt":
        return _run_windows_conversion(command, env, cleanup_dir)
    lifeline_r, lifeline_w = os.pipe()
    status_r, status_w = os.pipe()
    passed = [lifeline_r, status_w]
    if lock_fd is not None:
        passed.append(lock_fd)
    supervisor_cmd = [
        sys.executable,
        "-I",
        "-S",
        "-B",
        str(Path(__file__).resolve()),
        "_supervise",
        str(os.getpid()),
        str(lifeline_r),
        str(status_w),
        str(-1 if lock_fd is None else lock_fd),
        str(CONVERSION_SECONDS),
        str(cleanup_dir or ""),
        *command,
    ]
    status = b""
    try:
        with subprocess.Popen(
            supervisor_cmd,
            env=env,
            start_new_session=True,
            pass_fds=tuple(passed),
        ) as supervisor:
            os.close(lifeline_r)
            lifeline_r = -1
            os.close(status_w)
            status_w = -1
            try:
                status = _read_status(status_r)
                supervisor.wait()
            finally:
                if lifeline_w >= 0:
                    os.close(lifeline_w)
                    lifeline_w = -1
                with contextlib.suppress(subprocess.TimeoutExpired):
                    supervisor.wait(timeout=5)
    finally:
        for fd in (lifeline_r, lifeline_w, status_r, status_w):
            if fd >= 0:
                with contextlib.suppress(OSError):
                    os.close(fd)
    if status == b"T":
        print("Desk conversion exceeded 60 seconds.", file=sys.stderr)
        return TIMEOUT_EXIT
    if status.startswith(b"E"):
        return int(status[1:])
    return supervisor.returncode if supervisor.returncode >= 0 else 128 - supervisor.returncode


if __name__ == "__main__" and sys.argv[1:2] == ["_supervise"]:
    sys.exit(_supervise(sys.argv[2:]))
