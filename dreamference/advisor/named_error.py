"""Gives the path to an error of the system that has none, or has only the entry's name."""

from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path


@contextmanager
def naming(path: Path) -> Iterator[None]:
    """Adds `path` to an error of the body that does not name it.

    A read or a write goes by a descriptor, so the system's error has no path. An entry of a folder
    that is held open is looked up by its name alone.

    Raises:
        OSError: The body's error, of the same kind, with a path.
    """
    try:
        yield
    except OSError as error:
        if error.filename == str(path):
            raise
        code = getattr(error, "winerror", None)
        said = error.strerror or str(error) or type(error).__name__
        named = OSError(error.errno, said, str(path), code)
        # An error without a number has the general class; a caller may tell it by its own one.
        raise (named if error.errno is not None else type(error)(None, said, str(path))) from error
