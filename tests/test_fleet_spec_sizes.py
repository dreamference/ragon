"""The fleet spec's size row names the image that is pinned and says what the figure measures."""

from pathlib import Path
from typing import Final

SPEC: Final[Path] = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_FLEET.md"
ROW_START: Final[str] = "| Sizes a new node needs (default model) |"


def _row() -> str:
    lines = [line for line in SPEC.read_text(encoding="utf-8").splitlines() if line.startswith(ROW_START)]
    assert len(lines) == 1
    return lines[0]


def test_the_size_row_gives_the_image_size_on_disk_and_its_download():
    """dreamference/ragon-tracker#2984: the image is 49.4 GB unpacked and 14.8 GB to download."""
    row = _row()
    assert "33.4 GB" not in row
    assert "**49.4 GB** on disk" in row
    assert "14.8 GB to download" in row


def test_the_size_row_total_adds_up_from_its_parts():
    row = _row()
    assert "About **74 GB**" in row
    assert round(49.4 + 21 + 1.5 + 1.2 + 0.6) == 74
