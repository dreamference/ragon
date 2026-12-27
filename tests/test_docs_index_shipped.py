"""The `ragon-docs` that ships obeys none of the switches its own tests set.

`cargo test` builds the crate with its `test-host` feature, so no test inside the crate sees the
program a release carries. These read and run that program: RAGON_DOCS_BIN names it, and a workflow
step that sets RAGON_RELEASE_GATE=1 fails without it.
"""

from __future__ import annotations

import json
import os
import subprocess
from collections.abc import Callable
from pathlib import Path

import pytest


@pytest.fixture(name="program")
def _program(built_example: Callable[[str], str]) -> str:
    named = os.environ.get("RAGON_DOCS_BIN", "")
    if named and os.access(named, os.X_OK):
        return built_example(named)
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


def test_a_built_index_waits_for_the_real_model(program: str, tmp_path: Path) -> None:
    """The stand-in embedder is not in the program (dreamference/ragon-tracker#4127)."""
    _notes(program, tmp_path)
    ran = _run(
        program, tmp_path, "index", RAGON_DOCS_TEST_EMBEDDER="1", RAGON_DOCS_TEST_HOST="direct"
    )
    assert "notes: deferred: PDFium" in ran.stdout, ran.stdout + ran.stderr
    worker = ("index-worker", "--collection", "notes", "--db", "db", "--events", "events")
    places = ("--lib-dir", "lib", "--model-dir", "model")
    ran = _run(program, tmp_path, *worker, *places, "--test-embedder")
    assert ran.returncode == 2, ran.stdout + ran.stderr
    assert "unexpected argument '--test-embedder'" in ran.stderr


def test_a_built_ocr_worker_makes_up_no_text(program: str, tmp_path: Path) -> None:
    """The stand-in OCR is not in the program (dreamference/ragon-tracker#4127)."""
    (tmp_path / "scan.png").write_bytes(b"not a picture")
    job = {"id": 1, "path": str(tmp_path / "scan.png"), "kind": "image", "pages": [1]}
    (tmp_path / "jobs").write_text(json.dumps(job) + "\n", encoding="utf-8")
    places = ("--lib-dir", "lib", "--ocr-dir", "ocr")
    ran = _run(program, tmp_path, "ocr-worker", "jobs", "out", *places, RAGON_DOCS_TEST_OCR="fake")
    events = (tmp_path / "out").read_text(encoding="utf-8")
    assert "Recognised text of" not in events
    assert '"ocrfailed"' in events, events + ran.stderr


def test_a_built_ragon_docs_names_no_test_switch(program: str) -> None:
    """Every switch the crate's tests set is left out of the build (tracker #4126, #4127)."""
    assert b"RAGON_DOCS_TEST_" not in Path(program).read_bytes()


def test_program_stages_the_selected_executable(tmp_path, monkeypatch, request) -> None:
    """The release gate reads and runs a scratch copy of the exact selected artifact."""
    artifact = tmp_path / "ragon-docs"
    artifact.write_bytes(b"selected release artifact")
    artifact.chmod(0o755)
    monkeypatch.setenv("RAGON_DOCS_BIN", str(artifact))

    staged = Path(request.getfixturevalue("program"))
    assert not staged.samefile(artifact)
    assert staged.read_bytes() == artifact.read_bytes()
    assert os.access(staged, os.X_OK)
