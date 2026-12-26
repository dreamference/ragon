"""Tracker #3377: clippy refuses file modes that are not written in octal."""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "ragon-rs" / "advise" / "tests" / "state_kept.rs"


def test_every_file_mode_in_state_kept_is_written_in_octal() -> None:
    bad = [
        f"line {n}: {line.strip()}"
        for n, line in enumerate(SOURCE.read_text().splitlines(), 1)
        for mode in re.findall(r"from_mode\(\s*([^)\s]+)\s*\)", line)
        if not re.fullmatch(r"0o[0-7]+", mode)
    ]
    assert not bad, bad
