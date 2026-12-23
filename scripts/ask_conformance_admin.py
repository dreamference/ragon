#!/usr/bin/env python3
"""`ragon-admin` for the conformance node (the rig's `askconf-ragon-admin` runs this).

It is the tree's own `ragon-admin`, except that while the home carries the marker
`ask_conformance_stage_b.SOURCE_ABSENT` it reports no source checkout beside the package, as a
release install does (row 62: "Open Developer tools." on a node that cannot build them).
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE_ABSENT = Path(".config") / "dreamference" / "askconf-source-absent"


def hide_source(home: Path) -> bool:
    """Make the node's source checks answer no, when the home asks for it."""
    if not (home / SOURCE_ABSENT).is_file():
        return False
    from dreamference.chat.desktop_runner import DesktopRunner
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    CodexBrandedBuilder.has_source = classmethod(lambda cls: False)  # type: ignore[method-assign]
    DesktopRunner.has_source = classmethod(lambda cls: False)  # type: ignore[method-assign]
    return True


def main() -> int:
    """Run the tree's `ragon-admin` with the source hidden when asked."""
    sys.path.insert(0, str(ROOT))
    hide_source(Path.home())
    from dreamference.cli import main as admin

    return int(admin() or 0)


if __name__ == "__main__":
    sys.exit(main())
