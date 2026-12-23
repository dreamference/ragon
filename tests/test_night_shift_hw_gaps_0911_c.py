"""Gaps of 0.9.11 left by earlier rounds: audit time window, report encoding, non-Linux host."""

import json
import locale
import os
from datetime import datetime

from dreamference.hardware import gpu_platform
from dreamference.night_shift import night_shift_compaction_audit as audit_module
from dreamference.night_shift.night_shift_compaction_audit import NightShiftCompactionAudit
from dreamference.night_shift.night_shift_report import NightShiftReport


def _state(night):
    return json.loads((night / "compaction-audit.json").read_text())["until"]


def test_rollouts_include_a_file_written_exactly_at_the_end_of_the_period(tmp_path):
    sessions = tmp_path / "sessions"
    sessions.mkdir()
    edge, early, late = (
        sessions / n for n in ("rollout-edge.jsonl", "rollout-early.jsonl", "rollout-late.jsonl")
    )
    for path, stamp in ((edge, 500.0), (early, 499.0), (late, 501.0)):
        path.write_text("{}\n")
        os.utime(path, (stamp, stamp))
    assert NightShiftCompactionAudit.rollouts(sessions, 500.0, 500.0) == [edge]
    assert NightShiftCompactionAudit.rollouts(sessions, 499.0, 500.0) == [early, edge]


def test_the_saved_end_is_after_now_so_a_same_tick_write_is_not_lost(tmp_path):
    night = tmp_path / "night"
    NightShiftCompactionAudit.run(tmp_path / "sessions", night, now=1000.0)
    assert _state(night) > 1000.0
    assert _state(night) < 1000.001


def test_the_saved_end_never_moves_back_before_the_previous_end(tmp_path):
    night = tmp_path / "night"
    night.mkdir()
    (night / "compaction-audit.json").write_text(json.dumps({"until": 5000.0}))
    NightShiftCompactionAudit.run(tmp_path / "sessions", night, now=1000.0)
    assert _state(night) == 5000.0


def test_a_run_without_now_leaves_an_end_not_before_the_clock(tmp_path, monkeypatch):
    night = tmp_path / "night"
    monkeypatch.setattr(audit_module.time, "time", lambda: 1234.5)
    NightShiftCompactionAudit.run(tmp_path / "sessions", night)
    assert _state(night) > 1234.5


def test_the_report_is_written_as_utf_8_whatever_the_locale(tmp_path, monkeypatch):
    monkeypatch.setattr(locale, "getpreferredencoding", lambda *a, **k: "ascii")
    started = datetime(2026, 12, 1, 22, 0)
    text = "Report ✓ naïve — done\n"
    first = NightShiftReport.write(tmp_path, started, text)
    second = NightShiftReport.write(tmp_path, started, text + "again")
    assert first.name == "2026-12-01.md" and second.name == "2026-12-01-2.md"
    assert first.read_bytes() == text.encode("utf-8")


def test_a_host_that_is_not_linux_is_never_a_strix_halo(monkeypatch):
    monkeypatch.setattr(gpu_platform.sys, "platform", "win32")
    monkeypatch.setattr(gpu_platform, "strix_halo_on_pci", lambda: True)
    monkeypatch.setattr(gpu_platform, "kfd_properties", lambda: {"gfx_target_version": 110501})
    assert gpu_platform._is_linux_host() is False
    assert gpu_platform.detect_strix_halo() is False


def test_the_machine_comes_from_platform_where_os_has_no_uname(monkeypatch):
    monkeypatch.setattr(gpu_platform, "_is_linux_host", lambda: True)
    monkeypatch.delattr(os, "uname", raising=False)
    monkeypatch.setattr(gpu_platform.platform, "machine", lambda: "AMD64")
    monkeypatch.setattr(gpu_platform, "strix_halo_on_pci", lambda: False)
    assert gpu_platform.detect_strix_halo() is False
    seen = []
    monkeypatch.setattr(gpu_platform, "strix_halo_on_pci", lambda: seen.append(1) or False)
    gpu_platform.detect_strix_halo()
    assert seen, "an AMD64 machine name (any case) must pass the architecture check"
    monkeypatch.setattr(gpu_platform.platform, "machine", lambda: "arm64")
    seen.clear()
    gpu_platform.detect_strix_halo()
    assert not seen
