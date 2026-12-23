"""0.9.11 changes in audit and runner that had no test.

Session stop where there is no process group (Windows), the skip-list entry check,
the snapshot overlay copy and hashing, and the test-tree preparation steps.
"""

from __future__ import annotations

import subprocess
from pathlib import Path

import pytest

from dreamference.audit import compat_print_session, docs_egress_audit, ide_editor_session
from dreamference.audit.compat_print_session import CompatPrintSession
from dreamference.audit.docs_egress_audit import DocsEgressAudit
from dreamference.audit.ide_editor_session import IdeEditorSession
from dreamference.runner import codex_test_runner
from dreamference.runner.codex_test_runner import CodexTestRunner


class _Proc:
    """A stand-in process that records what was done to it."""

    pid = 4242

    def __init__(self, waits=None):
        self.calls = []
        self.waits = list(waits or [])

    def kill(self):
        self.calls.append("kill")

    def terminate(self):
        self.calls.append("terminate")

    def wait(self, timeout=None):
        self.calls.append("wait")
        if self.waits:
            outcome = self.waits.pop(0)
            if isinstance(outcome, BaseException):
                raise outcome
            return outcome
        return 0

    def communicate(self, timeout=None):
        self.calls.append("communicate")
        if self.calls.count("communicate") == 1:
            raise subprocess.TimeoutExpired("x", timeout)
        return ("", "")


def test_compat_stop_without_killpg_kills_the_process(monkeypatch):
    monkeypatch.delattr(compat_print_session.os, "killpg", raising=False)
    proc = _Proc()
    CompatPrintSession.stop(proc)
    assert proc.calls == ["kill", "wait"]


def test_compat_stop_without_killpg_survives_a_wait_timeout(monkeypatch):
    monkeypatch.delattr(compat_print_session.os, "killpg", raising=False)
    proc = _Proc(waits=[subprocess.TimeoutExpired("x", 10)])
    CompatPrintSession.stop(proc)  # must not raise
    assert proc.calls == ["kill", "wait"]


def test_ide_wait_on_windows_terminates_then_kills(monkeypatch):
    monkeypatch.setattr(ide_editor_session.os, "name", "nt")
    monkeypatch.setattr(
        ide_editor_session.os, "killpg", lambda *a: pytest.fail("no killpg on nt"), raising=False
    )
    proc = _Proc(waits=[subprocess.TimeoutExpired("x", 1), subprocess.TimeoutExpired("x", 1), 0])
    assert IdeEditorSession.wait(proc) is None
    # the run's own wait timed out, terminate's wait timed out, kill's wait succeeded
    assert proc.calls == ["wait", "terminate", "wait", "kill", "wait"]


def test_ide_wait_on_windows_stops_after_terminate_when_it_exits(monkeypatch):
    monkeypatch.setattr(ide_editor_session.os, "name", "nt")
    proc = _Proc(waits=[subprocess.TimeoutExpired("x", 1), 0])
    assert IdeEditorSession.wait(proc) is None
    assert "kill" not in proc.calls


def test_ide_wait_returns_the_exit_code_in_time():
    assert IdeEditorSession.wait(_Proc(waits=[7])) == 7


def test_docs_step_without_killpg_kills_the_process(monkeypatch):
    proc = _Proc()
    monkeypatch.setattr(docs_egress_audit.subprocess, "Popen", lambda *a, **k: proc)
    monkeypatch.delattr(docs_egress_audit.os, "killpg", raising=False)
    out = DocsEgressAudit.step(["x"], "/tmp", {})
    assert "did not finish" in out
    assert "kill" in proc.calls


def test_docs_step_with_killpg_signals_the_group(monkeypatch):
    proc = _Proc()
    sent = []
    monkeypatch.setattr(docs_egress_audit.subprocess, "Popen", lambda *a, **k: proc)
    monkeypatch.setattr(docs_egress_audit.os, "killpg", lambda p, s: sent.append(p), raising=False)
    DocsEgressAudit.step(["x"], "/tmp", {})
    assert sent == [4242]
    assert "kill" not in proc.calls


@pytest.mark.parametrize("missing", ["name", "reason"])
def test_validate_skip_entry_rejects_a_missing_or_blank_key(missing):
    entry = {"name": "t", "reason": "why"}
    entry[missing] = "   "
    with pytest.raises(ValueError, match=f"has no {missing}"):
        CodexTestRunner._validate_skip_entry("skips.toml", "test", entry, ("name",))


def test_validate_skip_entry_accepts_a_full_entry():
    CodexTestRunner._validate_skip_entry("s", "test", {"name": "t", "reason": "r"}, ("name",))


def test_copy_snapshot_overlay_copies_over_existing_snapshots(tmp_path, monkeypatch):
    overlay = tmp_path / "overlay"
    (overlay / "sub").mkdir(parents=True)
    (overlay / "sub" / "a.snap").write_text("new")
    work = tmp_path / "ws"
    (work / "sub").mkdir(parents=True)
    (work / "sub" / "a.snap").write_text("old")
    monkeypatch.setattr(codex_test_runner, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    assert CodexTestRunner._copy_snapshot_overlay(str(work)) is True
    assert (work / "sub" / "a.snap").read_text() == "new"


def test_copy_snapshot_overlay_refuses_one_with_no_upstream_snapshot(tmp_path, monkeypatch, capsys):
    overlay = tmp_path / "overlay"
    overlay.mkdir()
    (overlay / "gone.snap").write_text("x")
    work = tmp_path / "ws"
    work.mkdir()
    monkeypatch.setattr(codex_test_runner, "SNAPSHOT_OVERLAY_DIR", str(overlay))
    assert CodexTestRunner._copy_snapshot_overlay(str(work)) is False
    assert not (work / "gone.snap").exists()
    assert "gone.snap replaces no upstream snapshot" in capsys.readouterr().out + ""


def test_copy_snapshot_overlay_without_an_overlay_dir_is_fine(tmp_path, monkeypatch):
    monkeypatch.setattr(codex_test_runner, "SNAPSHOT_OVERLAY_DIR", str(tmp_path / "none"))
    assert CodexTestRunner._copy_snapshot_overlay(str(tmp_path)) is True


def test_hash_snapshot_is_sha256_of_the_bytes(tmp_path):
    path = tmp_path / "a.snap"
    path.write_bytes(b"abc")
    assert CodexTestRunner._hash_snapshot(Path(path)) == (
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    )


def test_snapshot_hashes_lists_snap_files_and_skips_the_target_dir(tmp_path):
    (tmp_path / "a").mkdir()
    (tmp_path / "a" / "x.snap").write_bytes(b"1")
    (tmp_path / "a" / "x.rs").write_bytes(b"2")
    (tmp_path / codex_test_runner.CARGO_TARGET_DIR_NAME).mkdir()
    (tmp_path / codex_test_runner.CARGO_TARGET_DIR_NAME / "y.snap").write_bytes(b"3")
    assert list(CodexTestRunner.snapshot_hashes(str(tmp_path))) == ["a/x.snap"]


def _steps(monkeypatch, *, prepare=True, overlay=True, toolchain=True, v8="v8", tools="tools"):
    seen = []
    builder = codex_test_runner.CodexBrandedBuilder
    monkeypatch.setattr(builder, "prepare_source", lambda d: seen.append("prepare") or prepare)
    monkeypatch.setattr(CodexTestRunner, "reset_workspace_version", lambda d: seen.append("reset"))
    monkeypatch.setattr(
        CodexTestRunner, "apply_test_overlay", lambda d: seen.append("overlay") or overlay
    )
    monkeypatch.setattr(
        CodexTestRunner, "install_toolchain", lambda d: seen.append("toolchain") or toolchain
    )
    monkeypatch.setattr(builder, "fetch_rusty_v8", lambda d: seen.append("v8") or v8)
    monkeypatch.setattr(
        CodexTestRunner, "ensure_nextest", classmethod(lambda c: seen.append("nextest") or tools)
    )
    return seen


def test_prepare_test_tree_returns_the_v8_and_tools(monkeypatch):
    seen = _steps(monkeypatch)
    assert CodexTestRunner._prepare_test_tree() == ("v8", "tools")
    assert seen == ["prepare", "reset", "overlay", "toolchain", "v8", "nextest"]


@pytest.mark.parametrize(
    ("kw", "stops_after"),
    [
        ({"prepare": False}, ["prepare"]),
        ({"overlay": False}, ["prepare", "reset", "overlay"]),
        ({"toolchain": False}, ["prepare", "reset", "overlay", "toolchain"]),
        ({"v8": None}, ["prepare", "reset", "overlay", "toolchain", "v8", "nextest"]),
        ({"tools": None}, ["prepare", "reset", "overlay", "toolchain", "v8", "nextest"]),
    ],
)
def test_prepare_test_tree_is_none_when_a_step_fails(monkeypatch, kw, stops_after):
    seen = _steps(monkeypatch, **kw)
    assert CodexTestRunner._prepare_test_tree() is None
    assert seen == stops_after
