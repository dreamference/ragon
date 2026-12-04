"""Regenerates the desk quality set's inputs, requests and reference outputs.

Usage: ``python -m tests.desk._gen_all [base]`` (default: this folder). ``check.py`` files are
written by hand and never touched here.
"""

from __future__ import annotations

import sys
from pathlib import Path

from tests.desk._gen_doc_a import generate_doc_a
from tests.desk._gen_doc_b import generate_doc_b


def generate_all(base: Path) -> None:
    """Write every task folder below ``base``.

    Args:
        base: The folder that holds ``doc/``, ``sheet/``, ``slides/`` and ``pdf/``.
    """
    generate_doc_a(base)
    generate_doc_b(base)
    for module, name in (
        ("tests.desk._gen_sheet", "generate_sheet"),
        ("tests.desk._gen_slides", "generate_slides"),
        ("tests.desk._gen_pdf", "generate_pdf"),
    ):
        try:
            mod = __import__(module, fromlist=[name])
        except ModuleNotFoundError:
            continue
        getattr(mod, name)(base)


if __name__ == "__main__":
    generate_all(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent)
