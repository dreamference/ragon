"""Limits the bytes read from both pipes of a paired SSH command."""

import os
import subprocess
import time
from concurrent.futures import FIRST_EXCEPTION, ThreadPoolExecutor, wait
from typing import IO, Final

from dreamference.advisor.ssh_exit_error import SshExitError

CHUNK_BYTES: Final[int] = 64 * 1024
STDERR_LIMIT: Final[int] = 16 * 1024


class SshReply:
    """Drains both pipes concurrently and retains stdout only when the caller needs it."""

    @staticmethod
    def _read(pipe: IO[bytes], limit: int, stream: str, keep: bool) -> tuple[int, bytes]:
        size = 0
        body = bytearray()
        while chunk := os.read(pipe.fileno(), min(CHUNK_BYTES, limit - size + 1)):
            size += len(chunk)
            if size > limit:
                raise RuntimeError(f"SSH {stream} exceeds {limit} bytes")
            if keep:
                body.extend(chunk)
        return size, bytes(body)

    @classmethod
    def read(
        cls, argv: list[str], *, limit: int, timeout: float, keep: bool = False
    ) -> tuple[int, bytes]:
        """Runs SSH within a deadline and returns stdout's byte count and optional contents."""
        deadline = time.monotonic() + timeout
        with (
            subprocess.Popen(
                argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE
            ) as child,
            ThreadPoolExecutor(max_workers=2) as readers,
        ):
            try:
                assert child.stdout is not None and child.stderr is not None
                output = readers.submit(cls._read, child.stdout, limit, "stdout", keep)
                diagnostics = readers.submit(cls._read, child.stderr, STDERR_LIMIT, "stderr", True)
                completed, pending = wait(
                    (output, diagnostics), max(0, deadline - time.monotonic()), FIRST_EXCEPTION
                )
                for reader in completed:
                    reader.result()
                if pending:
                    raise subprocess.TimeoutExpired(argv[:1], timeout)
                code = child.wait(timeout=max(0, deadline - time.monotonic()))
                if code:
                    raise SshExitError(code, diagnostics.result()[1].decode(errors="replace"))
                return output.result()
            finally:
                if child.poll() is None:
                    child.kill()
