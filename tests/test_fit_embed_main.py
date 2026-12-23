"""Tests for scripts/fit_embed.py main(): exit status, messages, and UTF-8 output on a cp1252 console."""

from __future__ import annotations

import io
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import fit_embed  # noqa: E402

SEED = ROOT / "tests" / "fixtures" / "fit" / "fit-table.json"


def _cp1252_stream() -> io.TextIOWrapper:
    return io.TextIOWrapper(io.BytesIO(), encoding="cp1252", errors="strict", write_through=True)


def test_main_reports_the_written_assets_in_utf8_on_a_cp1252_console(tmp_path, monkeypatch):
    out, err = _cp1252_stream(), _cp1252_stream()
    monkeypatch.setattr(sys, "stdout", out)
    monkeypatch.setattr(sys, "stderr", err)
    code = fit_embed.main(["--release", "9.9.9", "--table", str(SEED), "--out", str(tmp_path)])
    assert code == 0
    assert out.encoding == "utf-8" and err.encoding == "utf-8"
    lines = out.buffer.getvalue().decode("utf-8").splitlines()
    assert len(lines) == 2 and all(line.startswith("✅ ") for line in lines)
    assert sorted(Path(line[2:].strip()).name for line in lines) == ["fit.ps1", "fit.sh"]


def test_main_returns_one_and_names_a_bad_release_on_stderr(tmp_path, monkeypatch):
    out, err = _cp1252_stream(), _cp1252_stream()
    monkeypatch.setattr(sys, "stdout", out)
    monkeypatch.setattr(sys, "stderr", err)
    code = fit_embed.main(["--release", "nine", "--table", str(SEED), "--out", str(tmp_path)])
    assert code == 1
    assert err.buffer.getvalue().decode("utf-8").startswith("❌ invalid release 'nine'")
    assert out.buffer.getvalue() == b""


def test_main_returns_one_for_a_table_that_is_not_json(tmp_path, capsys):
    bad = tmp_path / "table.json"
    bad.write_text("{not json", encoding="utf-8")
    assert (
        fit_embed.main(["--release", "9.9.9", "--table", str(bad), "--out", str(tmp_path / "o")])
        == 1
    )
    assert capsys.readouterr().err.startswith("❌ ")


def test_main_returns_one_for_a_missing_table(tmp_path, capsys):
    missing = tmp_path / "none.json"
    assert (
        fit_embed.main(["--release", "9.9.9", "--table", str(missing), "--out", str(tmp_path)]) == 1
    )
    assert "does not exist" in capsys.readouterr().err
