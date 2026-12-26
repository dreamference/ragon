"""`/app` in the terminal opens Ragon's own desktop window, never another vendor's (#2809)."""

import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

REPO = Path(__file__).resolve().parent.parent
HISTORY = "codex-rs/tui/src/app/history_ui.rs"


def test_app_runs_ragon_app_and_no_vendor_program(tmp_path):
    source = REPO / "codex" / HISTORY
    if not source.is_file():
        pytest.skip("the codex submodule is not checked out")
    (tmp_path / HISTORY).parent.mkdir(parents=True)
    shutil.copy(source, tmp_path / HISTORY)
    for patch in CodexBrandedBuilder.patches():
        if f"+++ b/{HISTORY}\n" in Path(patch).read_text(encoding="utf-8"):
            subprocess.run(
                ["git", "apply", f"--include={HISTORY}", str(patch)], cwd=tmp_path, check=True
            )

    text = (tmp_path / HISTORY).read_text(encoding="utf-8")
    assert "codex://" not in text
    assert "OpenAI.Codex" not in text
    # The command, and what of the session goes with it, are the launcher's (ragon-rs/src/app.rs).
    assert "ragon_launcher::app::open_from_session(ragon, " in text
