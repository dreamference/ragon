"""The fleet spec's size row names the image that is pinned and says what the figure measures."""

import re
from pathlib import Path
from typing import Final

SPEC: Final[Path] = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_FLEET.md"
ROW_START: Final[str] = "| Sizes for the default model with its SGLang fallback |"


def _row() -> str:
    lines = [
        line for line in SPEC.read_text(encoding="utf-8").splitlines() if line.startswith(ROW_START)
    ]
    assert len(lines) == 1
    return lines[0]


def test_the_size_row_gives_the_image_size_on_disk_and_its_download():
    """dreamference/ragon-tracker#2984: the image is 49.4 GB unpacked and 14.8 GB to download."""
    row = _row()
    assert "33.4 GB" not in row
    assert "**49.4 GB** on disk" in row
    assert "14.8 GB to download" in row


def test_the_size_row_total_adds_up_from_its_parts():
    """The stated total is the rounded sum of the image, model, drafter, diffusion and embedding sizes in the row."""
    row = _row()
    image = float(re.search(r"\*\*([\d.]+) GB\*\* on disk", row).group(1))
    model = float(re.search(r"Qwen3\.8-27B-NVFP4 \*\*([\d.]+) GB\*\*", row).group(1))
    others = [
        float(m)
        for m in re.findall(r"(?:drafter|Diffusion model|embedding model) ([\d.]+) GB", row)
    ]
    assert len(others) == 3
    total = float(re.search(r"About \*\*([\d.]+) GB\*\*", row).group(1))
    assert round(image + model + sum(others)) == total
