"""Unit tests for `scripts/rbrb_refresh.py`."""

import datetime
import importlib.util
import subprocess
import sys
from pathlib import Path
from types import ModuleType, SimpleNamespace

import pytest

SCRIPTS = Path(__file__).resolve().parent.parent / "scripts"
GATE_BIN = "/opt/node-a/bin/rbrb-gate"
FIXED_DAY = datetime.date(2026, 11, 18)


def _load(name: str, path: Path) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _load_refresh() -> ModuleType:
    prior = sys.modules.get("rbrb")
    sys.modules["rbrb"] = _load("rbrb", SCRIPTS / "rbrb.py")
    try:
        return _load("rbrb_refresh", SCRIPTS / "rbrb_refresh.py")
    finally:
        if prior is None:
            sys.modules.pop("rbrb", None)
        else:
            sys.modules["rbrb"] = prior


REFRESH = _load_refresh()


@pytest.fixture
def data(tmp_path: Path) -> Path:
    """A stand-in RBRB data checkout with one closed week and every published file."""
    root = tmp_path / "rbrb-data"
    for name in REFRESH.PATHS:
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text("x", encoding="utf-8")
    (root / "docs" / "rbrb.json").write_text('{"points": [{"week": "2026-W46"}]}', encoding="utf-8")
    return root


def _where(data: Path) -> list[str]:
    return ["--data-dir", str(data), "--ref", "origin/main"]


def _mocks(monkeypatch, *, write_export=True, gate_rc=0, ingest_rc=0, staged=""):
    calls: list[list[str]] = []
    ingests: list[list[str]] = []
    monkeypatch.setattr(REFRESH.shutil, "which", lambda n: GATE_BIN if n == "rbrb-gate" else None)

    def fake_ingest(argv: list[str]) -> int:
        ingests.append(argv)
        assert Path(argv[1]).exists()
        return ingest_rc

    def fake_run(cmd: list[str], **_kw: object) -> subprocess.CompletedProcess[str]:
        calls.append([str(part) for part in cmd])
        if cmd[0] == GATE_BIN:
            if write_export:
                Path(cmd[2]).write_text(
                    '{"url":"https://node-a.example.invalid"}', encoding="utf-8"
                )
            return subprocess.CompletedProcess(cmd, gate_rc, "", "")
        if cmd[0] == "git" and cmd[3] == "diff":
            return subprocess.CompletedProcess(cmd, 0, staged, "")
        return subprocess.CompletedProcess(cmd, 0, "", "")

    monkeypatch.setattr(REFRESH.rbrb, "main", fake_ingest)
    monkeypatch.setattr(REFRESH.subprocess, "run", fake_run)
    return calls, ingests


def test_running_week_and_ours_boundaries():
    assert REFRESH.running_week(datetime.date(2026, 1, 5)) == "2026-W02"
    assert REFRESH.running_week(datetime.date(2025, 12, 29)) == "2026-W01"
    assert REFRESH.running_week(datetime.date(2027, 1, 1)) == "2026-W53"
    assert REFRESH.running_week(FIXED_DAY) == "2026-W47"
    for allowed in REFRESH.PATHS:
        assert REFRESH._ours(allowed)
    for denied in ("website/index.html", "docs/other.json", "scripts/rbrb.py"):
        assert not REFRESH._ours(denied)


def test_refresh_skips_when_gate_missing(monkeypatch, capsys):
    monkeypatch.setattr(REFRESH.shutil, "which", lambda _name: None)
    monkeypatch.setattr(REFRESH.subprocess, "run", lambda *_a, **_kw: pytest.fail("unexpected run"))
    assert REFRESH.refresh(commit=True, today=FIXED_DAY) == 0
    assert "rbrb-gate is not on PATH" in capsys.readouterr().out


def test_refresh_export_and_ingest_failures(monkeypatch, capsys, data):
    calls, ingests = _mocks(monkeypatch, write_export=False, gate_rc=1)
    assert REFRESH.refresh(commit=False, today=FIXED_DAY, data=data) == 1
    assert "rbrb-gate could not export 2026-W47" in capsys.readouterr().err
    assert len(calls) == 1 and not ingests

    calls, ingests = _mocks(monkeypatch, write_export=True, gate_rc=1, ingest_rc=2)
    assert REFRESH.refresh(commit=False, today=FIXED_DAY, data=data) == 1
    assert len(calls) == 1 and len(ingests) == 1


def test_refresh_stages_with_default_utc_date_and_tolerates_gate_verdict(monkeypatch, data):
    fake_now = SimpleNamespace(now=lambda tz: datetime.datetime(2026, 11, 18, 23, 30, tzinfo=tz))
    monkeypatch.setattr(
        REFRESH, "datetime", SimpleNamespace(datetime=fake_now, timezone=datetime.timezone)
    )
    calls, ingests = _mocks(monkeypatch, gate_rc=1)
    assert REFRESH.refresh(commit=False, data=data) == 0
    assert calls[0][0] == GATE_BIN and calls[0][3:] == ["--week", "2026-W47"]
    assert not Path(ingests[0][1]).exists()
    assert calls[1:] == [["git", "-C", str(data), "add", "--", *REFRESH.PATHS]]


def test_refresh_says_so_when_the_data_checkout_has_no_data(monkeypatch, capsys, tmp_path):
    calls, _ = _mocks(monkeypatch)
    assert REFRESH.refresh(commit=True, today=FIXED_DAY, data=tmp_path) == 1
    assert "no docs/rbrb.json: nothing written" in capsys.readouterr().err
    assert calls == []


def test_refresh_closes_a_past_week_that_stands_as_provisional(monkeypatch, data):
    (data / "docs" / "rbrb.json").write_text(
        '{"points": [{"week": "2026-W45"}, {"week": "2026-W46", "provisional": true},'
        ' {"week": "2026-W47", "provisional": true}]}',
        encoding="utf-8",
    )
    calls, ingests = _mocks(monkeypatch)
    assert REFRESH.refresh(commit=False, today=FIXED_DAY, data=data) == 0
    assert [c[4] for c in calls if c[0] == GATE_BIN] == ["2026-W46", "2026-W47"]
    assert [argv[2:] for argv in ingests] == [_where(data), ["--provisional", *_where(data)]]


def test_refresh_commit_branches_and_cli_main(monkeypatch, capsys, data):
    calls, _ = _mocks(monkeypatch, staged="\n")
    assert REFRESH.refresh(commit=True, today=FIXED_DAY, data=data) == 0
    assert "RBRB 2026-W47: unchanged" in capsys.readouterr().out and len(calls) == 3

    calls, _ = _mocks(monkeypatch, staged="docs/rbrb.json\nscripts/other.py\n")
    assert REFRESH.refresh(commit=True, today=FIXED_DAY, data=data) == 1
    assert "refusing to commit" in capsys.readouterr().err and len(calls) == 3

    calls, _ = _mocks(monkeypatch, staged="docs/rbrb.json\nREADME.md\n")
    assert REFRESH.refresh(commit=True, today=FIXED_DAY, data=data) == 0
    as_team = str(REFRESH.ROOT / "scripts" / "as_team.py")
    assert calls[3][:4] == [sys.executable, as_team, "commit", "docs"]
    assert calls[3][4:] == ["-m", "docs: RBRB 2026-W47 so far", "--ragon-tokens", "0"]

    seen: list[tuple[bool, Path | None]] = []
    monkeypatch.setattr(REFRESH, "refresh", lambda commit, data: seen.append((commit, data)) or 0)
    assert REFRESH.main([]) == 0 and REFRESH.main(["--commit", "--data-dir", str(data)]) == 0
    assert seen == [(False, None), (True, data)]
    with pytest.raises(SystemExit):
        REFRESH.main(["--unknown"])
