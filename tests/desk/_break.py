"""Builds the deliberately broken copy of a desk task's reference output.

Every file under a task's ``reference/`` folder is replaced by a valid but empty file of the same
type, so a checker that asserts real facts must fail on it (specs/DREAMFERENCE_RAGON_DESK_WORK.md
§9.2). The folder's layout is kept.
"""

from __future__ import annotations

from pathlib import Path

import docx
import openpyxl
import pptx
import pypdf


def blank_file(path: Path) -> None:
    """Overwrite ``path`` with an empty document of the type its suffix names.

    Args:
        path: An existing file.
    """
    suffix = path.suffix.lower()
    if suffix == ".docx":
        docx.Document().save(str(path))
    elif suffix == ".xlsx":
        openpyxl.Workbook().save(str(path))
    elif suffix == ".pptx":
        pptx.Presentation().save(str(path))
    elif suffix == ".pdf":
        writer = pypdf.PdfWriter()
        writer.add_blank_page(width=612, height=792)
        with path.open("wb") as handle:
            writer.write(handle)
    else:
        path.write_bytes(b"")


def blank_tree(root: Path) -> None:
    """Blank every file below ``root``.

    Args:
        root: A folder of reference outputs.
    """
    for path in sorted(root.rglob("*")):
        if path.is_file():
            blank_file(path)
