"""The `ragon-docs` that ships obeys none of the switches its own tests set.

`cargo test` builds the crate with its `test-host` feature, so no test inside the crate sees the
program a release carries. These read and run that program: RAGON_DOCS_BIN names it, and a workflow
step that sets RAGON_RELEASE_GATE=1 fails without it.
"""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import pytest


@pytest.fixture(name="program")
def _program() -> str:
    named = os.environ.get("RAGON_DOCS_BIN", "")
    if named and os.access(named, os.X_OK):
        return named
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail("RAGON_DOCS_BIN names no built ragon-docs")
    pytest.skip("RAGON_DOCS_BIN names no built ragon-docs")


def _run(program: str, home: Path, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
    """Run `program` as a user of the scratch `home` whose service manager answers nothing."""
    tools = home / "tools"
    tools.mkdir(exist_ok=True)
    (tools / "systemctl").write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    (tools / "systemctl").chmod(0o755)
    (home / "tmp").mkdir(exist_ok=True)
    return subprocess.run(
        [program, *args],
        env={
            "PATH": f"{tools}:/usr/bin:/bin",
            "HOME": str(home),
            "CODEX_HOME": str(home / ".ragon"),
            "XDG_RUNTIME_DIR": str(home / "run"),
            "TMPDIR": str(home / "tmp"),
            "RAGON_DOCS_LIB_DIR": str(home / "lib"),
            "RAGON_DOCS_MODEL_DIR": str(home / "model"),
            **env,
        },
        cwd=home,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )


def _notes(program: str, home: Path) -> None:
    """Add the collection `notes`, one Markdown file; nothing is indexed without the runtime."""
    folder = home / "notes"
    folder.mkdir()
    (folder / "a.md").write_text("# Alpha\n\nThe review is on Tuesday.\n", encoding="utf-8")
    added = _run(program, home, "add", str(folder))
    assert "Indexing waits" in added.stdout, added.stdout + added.stderr


def test_a_built_index_runs_no_worker_without_its_memory_cap(program: str, tmp_path: Path) -> None:
    """The test host selector is not in the program (dreamference/ragon-tracker#4126)."""
    _notes(program, tmp_path)
    for name in ("lib/libpdfium.so", "lib/libonnxruntime.so", "model/model.onnx"):
        (tmp_path / name).parent.mkdir(exist_ok=True)
        (tmp_path / name).touch()
    (tmp_path / "model/tokenizer.json").touch()
    ran = _run(program, tmp_path, "index", RAGON_DOCS_TEST_HOST="direct")
    assert "notes: deferred: no user systemd" in ran.stdout, ran.stdout + ran.stderr
    assert b"RAGON_DOCS_TEST_HOST" not in Path(program).read_bytes()
