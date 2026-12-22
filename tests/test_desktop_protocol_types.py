"""Tests for `DesktopProtocolTypes` and its module constants.

The pinned Codex submodule is absent from this worktree, so `exports` and `write` are tested
against a stand-in export built here with `zstd`; `drift` against a stand-in folder.
"""

import json
import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.chat.desktop_protocol_types import (
    EXPERIMENTAL_EXPORTS,
    PROTOCOL_DIR,
    TRAILING_WHITESPACE,
    DesktopProtocolTypes,
)

# The product reads the export with the `zstd` program (`has_source` reports its absence), which
# a stock Mac or Windows machine does not carry; only the tests that run the real program need it.
needs_zstd = pytest.mark.skipif(
    shutil.which("zstd") is None,
    reason="the real-program round trip needs the zstd program on PATH",
)

EXPECTED_STAND_IN = {"a/one.ts": "export const A = 1;\n", "two.ts": "x\n"}


def _stand_in_raw() -> bytes:
    """Returns the stand-in export's uncompressed JSON."""
    export = {"typescript": {"a/one.ts": "export const A = 1;  \n", "two.ts": "x\t\n"}}
    return json.dumps(export).encode("utf-8")


def _stand_in_export(tmp_path: Path) -> Path:
    """Writes a compressed stand-in for the precomputed export.

    Args:
        tmp_path: The test's scratch folder.

    Returns:
        Path: The stand-in's path.
    """
    raw = _stand_in_raw()
    path = tmp_path / "export.json.zst"
    subprocess.run(["zstd", "-q", "-f", "-c"], input=raw, stdout=path.open("wb"), check=True)
    return path


def test_constants_point_at_the_pinned_sources() -> None:
    """The export and the committed types are the paths the module documents."""
    assert EXPERIMENTAL_EXPORTS.name == "app-server-exports-experimental.json.zst"
    assert EXPERIMENTAL_EXPORTS.parent.name == "codex-patches"
    assert PROTOCOL_DIR.name == "protocol"
    assert PROTOCOL_DIR.parent.name == "src"


def test_trailing_whitespace_trims_spaces_and_tabs() -> None:
    """The pattern trims runs of spaces and tabs before a newline or the end of text."""
    assert TRAILING_WHITESPACE.sub("", "a  \nb\t\t") == "a\nb"
    assert TRAILING_WHITESPACE.sub("", "a b\n") == "a b\n"


def test_has_source_reports_both_prerequisites(tmp_path: Path, monkeypatch) -> None:
    """`has_source` is true only when the export and `zstd` are both present."""
    source = tmp_path / "export.json.zst"
    monkeypatch.setattr(shutil, "which", lambda name: "/usr/bin/zstd")
    monkeypatch.setattr(Path, "is_file", lambda self: self == source)
    monkeypatch.setattr("dreamference.chat.desktop_protocol_types.EXPERIMENTAL_EXPORTS", source)
    assert DesktopProtocolTypes.has_source()
    monkeypatch.setattr(Path, "is_file", lambda self: False)
    assert not DesktopProtocolTypes.has_source()
    monkeypatch.setattr(Path, "is_file", lambda self: self == source)
    monkeypatch.setattr(shutil, "which", lambda name: None)
    assert not DesktopProtocolTypes.has_source()


def test_exports_reads_and_trims(tmp_path: Path, monkeypatch) -> None:
    """`exports` decodes the program's output and trims trailing whitespace line by line."""
    calls = []

    def fake_run(command, **kwargs):
        calls.append(command)
        return subprocess.CompletedProcess(command, 0, stdout=_stand_in_raw())

    monkeypatch.setattr(subprocess, "run", fake_run)
    source = tmp_path / "export.json.zst"
    assert DesktopProtocolTypes.exports(source) == EXPECTED_STAND_IN
    assert calls == [["zstd", "-dc", str(source)]]


@needs_zstd
def test_exports_round_trips_through_the_real_program(tmp_path: Path) -> None:
    """With `zstd` on PATH, `exports` reads a really compressed stand-in."""
    assert DesktopProtocolTypes.exports(_stand_in_export(tmp_path)) == EXPECTED_STAND_IN


def test_write_replaces_the_folder(tmp_path: Path, monkeypatch) -> None:
    """`write` drops stale files and writes the stand-in's generated ones under their paths."""
    expected = {"a/one.ts": "export const A = 1;\n", "two.ts": "x\n"}
    monkeypatch.setattr(
        DesktopProtocolTypes, "exports", classmethod(lambda cls, _source=None: expected)
    )
    out_dir = tmp_path / "protocol"
    stale = out_dir / "stale.ts"
    stale.parent.mkdir(parents=True)
    stale.write_text("old", encoding="utf-8")
    written = DesktopProtocolTypes.write(out_dir)
    assert written == 2
    assert not stale.exists()
    assert out_dir.joinpath("a", "one.ts").read_text(encoding="utf-8") == "export const A = 1;\n"
    assert out_dir.joinpath("two.ts").read_text(encoding="utf-8") == "x\n"


def test_drift_names_missing_extra_and_differing(tmp_path: Path, monkeypatch) -> None:
    """`drift` reports each missing, extra and differing file, or is empty when in step."""
    expected = {"a/one.ts": "export const A = 1;\n", "two.ts": "x\n"}
    monkeypatch.setattr(
        DesktopProtocolTypes, "exports", classmethod(lambda cls, _source=None: expected)
    )
    out_dir = tmp_path / "protocol"
    (out_dir / "a").mkdir(parents=True)
    (out_dir / "a" / "one.ts").write_bytes(b"wrong")
    (out_dir / "extra.ts").write_bytes(b"x")
    lines = DesktopProtocolTypes.drift(out_dir)
    assert lines == [
        "missing: two.ts",
        "not generated by the pinned Codex: extra.ts",
        "differs: a/one.ts",
    ]
    (out_dir / "a" / "one.ts").write_bytes(b"export const A = 1;\n")
    assert DesktopProtocolTypes.drift(out_dir) == [
        "missing: two.ts",
        "not generated by the pinned Codex: extra.ts",
    ]
    (out_dir / "extra.ts").unlink()
    (out_dir / "two.ts").write_bytes(b"x\n")
    assert DesktopProtocolTypes.drift(out_dir) == []
