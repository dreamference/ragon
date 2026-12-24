"""`shutil.rmtree` with an error handler, on every Python version the package accepts."""

import shutil
import sys
from collections.abc import Callable
from pathlib import Path
from types import TracebackType
from typing import Any


def remove_tree(folder: Path, on_error: Callable[[Callable[..., Any], str, Any], object]) -> None:
    """Removes `folder` and what is in it.

    Args:
        folder: The folder to remove.
        on_error: Called with the function that failed, its path and the exception, as `onexc` is.
            Python 3.11 knows only `onerror`, which gives the exception inside a triple.
    """
    if sys.version_info >= (3, 12):
        shutil.rmtree(folder, onexc=on_error)
        return

    def with_exception(
        func: Callable[..., Any],
        target: str,
        info: tuple[type[BaseException], BaseException, TracebackType],
    ) -> None:
        on_error(func, target, info[1])

    shutil.rmtree(folder, onerror=with_exception)
