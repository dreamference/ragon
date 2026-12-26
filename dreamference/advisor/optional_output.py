"""An output that may be gone: what is written to it then is dropped."""

import contextlib
import sys
from collections.abc import Iterator
from typing import TextIO


class OptionalOutput:
    """Passes everything on to a stream, and goes on when that cannot be written to.

    The output of a dropped session raises at every line, which would end an undo between two steps.
    """

    def __init__(self, stream: TextIO) -> None:
        """Binds the stream."""
        self._stream = stream

    def write(self, text: str) -> int:
        """Writes the text if it can be written."""
        with contextlib.suppress(OSError):
            self._stream.write(text)
        return len(text)

    def flush(self) -> None:
        """Flushes if that is possible."""
        with contextlib.suppress(OSError):
            self._stream.flush()

    def __getattr__(self, name: str) -> object:
        """Everything else is the stream's own."""
        return getattr(self._stream, name)

    @classmethod
    @contextlib.contextmanager
    def of_this_program(cls) -> Iterator[None]:
        """Makes the standard output and the standard error optional for the body."""
        with (
            contextlib.redirect_stdout(cls(sys.stdout)),
            contextlib.redirect_stderr(cls(sys.stderr)),
        ):
            yield
