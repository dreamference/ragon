"""A saved record that is there and cannot be used, which is never the same as one that is absent."""

import functools
import sys
from collections.abc import Callable
from typing import ParamSpec

P = ParamSpec("P")


class RemoteRecordError(Exception):
    """A record of remote access that is unreadable, broken or incomplete; the text says which.

    Not an `OSError` or a `ValueError`: a caller that expects one of those from another file must
    not take this for it.
    """

    @staticmethod
    def said(command: Callable[P, int]) -> Callable[P, int]:
        """A command that ends in this error says it and exits 1, wherever it was read.

        Args:
            command: The function behind a `ragon-admin` command.

        Returns:
            Callable[P, int]: The same command, with exit status 1 for a record it cannot use.
        """

        @functools.wraps(command)
        def wrapped(*args: P.args, **kwargs: P.kwargs) -> int:
            try:
                return command(*args, **kwargs)
            except RemoteRecordError as error:
                sys.stdout.write(f"❌ {error}. It has to be repaired or restored first.\n")
                return 1

        return wrapped


__all__ = ["RemoteRecordError"]
