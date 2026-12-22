"""Reading the text files a run keeps: UTF-8, or the locale encoding of an older Windows file."""

from __future__ import annotations

import locale
from pathlib import Path


def read_text(path: Path | str) -> str:
    """A file's text, decoded as UTF-8 and, failing that, with the locale's encoding.

    Task lists and run records are written in UTF-8. Ones written on Windows before that are in
    the locale's encoding (cp1252 and the like) and must stay readable.

    Args:
        path: The file.

    Returns:
        str: The decoded text.

    Raises:
        OSError: When the file cannot be read.
        UnicodeDecodeError: When it is in neither encoding.
    """
    data = Path(path).read_bytes()
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        return data.decode(locale.getencoding())
