"""The relay box refused a change, which is never the same as a change that failed."""

import functools
import sys
from collections.abc import Callable
from typing import ParamSpec

P = ParamSpec("P")


class RemoteBoxRefusedError(Exception):
    """The box looked before the change and left itself as it was; the text is the sentence why.

    After it nothing here is stopped, cleared or replaced either: the box still serves as before.
    """

    @staticmethod
    def said(command: Callable[P, int]) -> Callable[P, int]:
        """A command that ends in this error says it and exits 1.

        Args:
            command: The function behind a `ragon-admin` command.

        Returns:
            Callable[P, int]: The same command, with exit status 1 for a box that refused.
        """

        @functools.wraps(command)
        def wrapped(*args: P.args, **kwargs: P.kwargs) -> int:
            try:
                return command(*args, **kwargs)
            except RemoteBoxRefusedError as error:
                sys.stdout.write(f"❌ {error}\n")
                return 1

        return wrapped


__all__ = ["RemoteBoxRefusedError"]
