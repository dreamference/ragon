"""A local owner holds the lane until its worker and the worker's descendants have ended."""

import ctypes
import json
import os
import shutil
import tempfile
import signal
import subprocess
import sys
import time
import uuid
from contextlib import contextmanager, suppress
from pathlib import Path

TICK = 0.05
REFUSED = 75


class CleanupError(RuntimeError):
    """The owner cannot prove that the private process group has ended."""


@contextmanager
def process_tree(child):
    """Contain the worker before opening its input gate. Its children inherit the containment."""
    if os.name != "nt":
        try:
            yield
        finally:
            with suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            if sys.platform == "linux":
                with suppress(ChildProcessError):
                    while os.waitpid(-child.pid, 0)[0] > 0:
                        pass
        return

    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    handle, word, ptr = wintypes.HANDLE, wintypes.DWORD, ctypes.c_void_p

    def api(name, returns, *args):
        fn = getattr(kernel, name)
        fn.argtypes, fn.restype = args, returns
        return fn

    create = api("CreateJobObjectW", handle, ptr, wintypes.LPCWSTR)
    assign = api("AssignProcessToJobObject", wintypes.BOOL, handle, handle)
    end = api("TerminateJobObject", wintypes.BOOL, handle, wintypes.UINT)
    query = api("QueryInformationJobObject", wintypes.BOOL, handle, ctypes.c_int, ptr, word, ptr)
    close = api("CloseHandle", wintypes.BOOL, handle)

    class Limits(ctypes.Structure):
        _fields_ = [
            ("per_process", ctypes.c_longlong),
            ("per_job", ctypes.c_longlong),
            ("flags", word),
            ("min_ws", ctypes.c_size_t),
            ("max_ws", ctypes.c_size_t),
            ("active", word),
            ("affinity", ctypes.c_size_t),
            ("priority", word),
            ("sched", word),
        ]

    class Extended(ctypes.Structure):
        _fields_ = [
            ("basic", Limits),
            ("io", ctypes.c_ulonglong * 6),
            ("memory", ctypes.c_size_t * 4),
        ]

    class Accounting(ctypes.Structure):
        _fields_ = [
            ("times", ctypes.c_longlong * 4),
            ("faults", word),
            ("total", word),
            ("active", word),
            ("terminated", word),
        ]

    job = create(None, None)
    if not job:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        limit = Extended()
        limit.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        configure = api("SetInformationJobObject", wintypes.BOOL, handle, ctypes.c_int, ptr, word)
        if not configure(job, 9, ctypes.byref(limit), ctypes.sizeof(limit)):
            raise ctypes.WinError(ctypes.get_last_error())
        if not assign(job, int(child._handle)):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            yield
        finally:
            if not end(job, 1):
                raise CleanupError("could not end the Windows job")
            info = Accounting()
            while True:
                if not query(job, 1, ctypes.byref(info), ctypes.sizeof(info), None):
                    raise CleanupError("could not confirm the end of the Windows job")
                if not info.active:
                    break
                time.sleep(TICK)
            child.wait()
    finally:
        close(job)


def lock(script, stage, label, owner, expires):
    """Wait for the independent local supervisor to acknowledge acquisition."""
    # Break away from an SSH session's job or fail before acquiring the lane.
    flags = (
        (subprocess.CREATE_BREAKAWAY_FROM_JOB | subprocess.DETACHED_PROCESS)
        if os.name == "nt"
        else 0
    )
    child = subprocess.Popen(
        [sys.executable, script, "own", str(stage), label, owner, str(expires)],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        start_new_session=os.name != "nt",
        creationflags=flags,
        text=True,
    )
    with child.stdout as pipe:
        answer = pipe.readline().strip()
    if answer == "held":
        return 0
    print(answer or "the lane owner could not start")
    return child.wait() or 1


def owner_folder(folder, label, token):
    """Identify a live acquisition. Each request is written inside its unique subdirectory."""
    try:
        if (folder / "label.txt").read_text(encoding="utf-8") != label:
            return None
        owner = uuid.UUID(hex=token).hex
        here = folder / uuid.UUID(hex=owner).hex
        return here if here.is_dir() else None
    except (OSError, ValueError):
        return None


def request(folder, label, token, what, name, records):
    """Ask the local owner to run or cancel, and wait for its cleanup."""
    here = owner_folder(folder, label, token)
    if here is None:
        if what == "unlock":
            return 0
        print("no time is left in the hold; nothing was started")
        return 1
    try:
        if what == "unlock":
            (here / "cancel").touch()
        else:
            with tempfile.NamedTemporaryFile(mode="w", dir=here, delete=False) as pending:
                json.dump([what, name], pending)
            Path(pending.name).replace(here / "request")
    except FileNotFoundError:
        pass
    while here.exists():
        if (here / "failed").exists():
            print("the box could not confirm worker cleanup; its lane remains held")
            return 1
        time.sleep(TICK)
    if what == "unlock":
        return 0
    receipt = records / ("pack-" + name if what == "pack" else name) / f".done-{here.name}"
    try:
        output = receipt.read_text()
    except FileNotFoundError:
        print("no time is left in the hold or the stage failed; nothing was started or completed")
        return 1
    print(output, end="")
    return 0


def supervise(script, stage, folder, label, token, expires, seconds, records, prefix):
    """Take the lock, own one child group and release only after that group has ended."""
    if sys.platform == "linux":
        # Reap orphaned descendants of the worker group before releasing its lane.
        if ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0) != 0:
            raise OSError(ctypes.get_errno(), "cannot supervise the worker group")
    end = time.monotonic() + min(seconds, expires - time.time())
    if end <= time.monotonic():
        print("the hold has expired", flush=True)
        return REFUSED
    here = folder / uuid.UUID(hex=token).hex
    try:
        folder.mkdir()
    except FileExistsError:
        print("the box is taken", flush=True)
        return REFUSED
    safe = True
    try:
        here.mkdir()
        (folder / "label.txt").write_text(label, encoding="utf-8")
        print("held", flush=True)
        while time.monotonic() < end and not (here / "cancel").exists():
            if (here / "request").is_file():
                what, name = json.loads((here / "request").read_text())
                block = f"pack-{name}" if what == "pack" else name
                if what in ("run", "pack") and label == f"{prefix}-{block}":
                    work(script, stage, here, end, what, name, records / block)
                break
            time.sleep(TICK)
    except CleanupError:
        safe = False
        (here / "failed").touch()
        raise
    finally:
        if safe and here.is_dir():
            released = folder.with_name(f"{folder.name}.released-{token}")
            folder.rename(released)
            shutil.rmtree(released)
    return 0


def work(script, stage, here, end, what, name, destination):
    """Start the worker behind a pipe gate. A blocked write in that worker cannot delay expiry."""
    child = subprocess.Popen(
        [sys.executable, script, "worker", str(stage), name, what, str(end), here.name],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        start_new_session=os.name != "nt",
    )
    finished = False
    try:
        with process_tree(child):
            child.stdin.write(b"1")
            child.stdin.close()
            while time.monotonic() < end and not (here / "cancel").exists():
                if child.poll() is not None:
                    finished = child.returncode == 0
                    break
                time.sleep(TICK)
    finally:
        child.kill()
        child.wait()
    with child.stdout as stream:
        output = stream.read().decode()
    if finished and output.startswith("list "):
        (destination / f".done-{here.name}").write_text(output)
