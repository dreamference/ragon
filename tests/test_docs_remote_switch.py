"""The pages that say how to turn on remote sessions on the primary name a command that works there.

Dreamference tracker #4811. The primary is a Linux node; `ragon server` exits 2 on Linux, so its model server is
restarted with `ragon-admin server`.
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import Final

import pytest

_PAGES: Final[Path] = Path(__file__).parents[1] / "docs" / "nodes"


@pytest.mark.parametrize("page", ["remote-sessions.md", "remote.md"])
def test_the_restart_of_the_primary_uses_the_linux_command(page: str) -> None:
    text = " ".join((_PAGES / page).read_text(encoding="utf-8").split())

    assert "`ragon-admin server stop` and then" in text
    assert "`ragon-admin server start`" in text
    assert not re.search(r"`ragon server (stop|start)`", text)
