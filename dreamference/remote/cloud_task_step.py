"""One step of a cloud task as a process of its own, bounded in time and in output (tracker #1337).

A step's output is read by the job's worker, which has a memory limit. Both streams are therefore
limited while they are read: a step that writes more is ended at once.
"""

import contextlib
import os
import signal
import subprocess
import threading
import time
from pathlib import Path
from typing import IO, Final

from dreamference.remote.cloud_task_result import Result
from dreamference.remote.cloud_task_rules import DIFF_LIMIT

CHUNK: Final[int] = 64 * 1024
# Of each stream. The largest output that is of use is the diff, which has a limit of its own.
OUTPUT_LIMIT: Final[int] = 2 * DIFF_LIMIT
END_TIMEOUT_S: Final[float] = 10.0
# In `Result.err` in place of what the step wrote.
TIMED_OUT: Final[str] = "TimeoutExpired"
TOO_MUCH_OUTPUT: Final[str] = "TooMuchOutput"


class StepOutput:
    """Reads both streams of one step, up to the limit, while it gets its input."""

    def __init__(self, process: "subprocess.Popen[bytes]", stdin: bytes) -> None:
        """Start reading and writing."""
        self.process = process
        self.kept: dict[str, bytearray] = {"out": bytearray(), "err": bytearray()}
        self.flooded = threading.Event()
        self.threads = [
            threading.Thread(target=self._write, args=(process.stdin, stdin), daemon=True),
            threading.Thread(target=self._read, args=(process.stdout, "out"), daemon=True),
            threading.Thread(target=self._read, args=(process.stderr, "err"), daemon=True),
        ]
        for thread in self.threads:
            thread.start()

    @staticmethod
    def _write(stream: IO[bytes], data: bytes) -> None:
        # A step may end, or close its input, before it has read all of it.
        with contextlib.suppress(OSError, ValueError):
            stream.write(data)
        with contextlib.suppress(OSError, ValueError):
            stream.close()

    def _read(self, stream: IO[bytes], name: str) -> None:
        kept = self.kept[name]
        with contextlib.suppress(OSError, ValueError):
            while chunk := os.read(stream.fileno(), CHUNK):
                if len(kept) + len(chunk) > OUTPUT_LIMIT:
                    self.flooded.set()
                    end_session(self.process)
                    return
                kept += chunk

    def ended_by(self, end: float) -> bool:
        """Wait until both streams are closed and the step has ended; False when `end` is first."""
        for thread in self.threads:
            thread.join(max(0.0, end - time.monotonic()))
        if any(thread.is_alive() for thread in self.threads):
            return False
        try:
            self.process.wait(max(0.0, end - time.monotonic()))
        except subprocess.TimeoutExpired:
            return False
        return True

    def result(self, code: int) -> Result:
        """What the step did. Output that is no text fails it: a repaired diff would be another diff."""
        try:
            out = self.kept["out"].decode()
        except UnicodeDecodeError as error:
            return Result(1, "", type(error).__name__)
        return Result(code, out, self.kept["err"].decode(errors="replace"))


def end_session(process: "subprocess.Popen[bytes]") -> None:
    """Kill a step with its children: one left alive would hold the pipes, and the job, open."""
    if hasattr(os, "killpg"):
        with contextlib.suppress(OSError):
            os.killpg(process.pid, signal.SIGKILL)
    process.kill()


def subprocess_step(
    argv: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    stdin: str = "",
    timeout: float = 60.0,
) -> Result:
    """Run one bounded subprocess step for `NodeJob` without a shell.

    Args:
        argv: Command and arguments.
        cwd: Working directory.
        env: Scrubbed environment dictionary.
        stdin: Standard input text.
        timeout: Step timeout in seconds.

    Returns:
        Result: Exit code, stdout and stderr; a step that was ended here has the code 1 and
            `TIMED_OUT` or `TOO_MUCH_OUTPUT` as its stderr.
    """
    end = time.monotonic() + timeout
    try:
        process = subprocess.Popen(
            argv,
            cwd=str(cwd),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
    except OSError as error:
        return Result(1, "", type(error).__name__)
    output = StepOutput(process, stdin.encode(errors="surrogateescape"))
    in_time = output.ended_by(end)
    if not in_time:
        end_session(process)
        output.ended_by(time.monotonic() + END_TIMEOUT_S)
        with contextlib.suppress(subprocess.TimeoutExpired):
            process.wait(END_TIMEOUT_S)
    for stream in (process.stdout, process.stderr):
        if stream is not None:
            stream.close()
    if output.flooded.is_set():
        return Result(1, "", TOO_MUCH_OUTPUT)
    if not in_time:
        return Result(1, "", TIMED_OUT)
    return output.result(process.returncode)
