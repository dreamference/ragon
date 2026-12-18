"""Unit tests for the CodeSymbol dataclass."""

import dataclasses

import pytest

from dreamference.context_engine.code_symbol import CodeSymbol


def _make(**overrides):
    fields = {
        "name": "run_session",
        "symbol_type": "function",
        "file_path": "pkg/node-a.py",
        "line_start": 3,
        "line_end": 9,
        "signature": "def run_session(prompt)",
    }
    fields.update(overrides)
    return CodeSymbol(**fields)


def test_required_fields_are_stored():
    sym = _make()
    assert sym.name == "run_session"
    assert sym.symbol_type == "function"
    assert sym.file_path == "pkg/node-a.py"
    assert (sym.line_start, sym.line_end) == (3, 9)
    assert sym.signature == "def run_session(prompt)"


def test_docstring_defaults_to_none():
    assert _make().docstring is None


def test_docstring_can_be_set():
    assert _make(docstring="Run it.").docstring == "Run it."


def test_empty_docstring_is_kept_distinct_from_none():
    assert _make(docstring="").docstring == ""


def test_missing_required_field_raises():
    with pytest.raises(TypeError):
        CodeSymbol(name="x")  # type: ignore[call-arg]


def test_equality_compares_all_fields():
    assert _make() == _make()
    assert _make() != _make(line_end=10)
    assert _make() != _make(docstring="doc")


def test_fields_are_mutable():
    sym = _make()
    sym.line_end = 20
    assert sym.line_end == 20


def test_is_a_dataclass_with_expected_field_order():
    names = [f.name for f in dataclasses.fields(CodeSymbol)]
    assert names == [
        "name",
        "symbol_type",
        "file_path",
        "line_start",
        "line_end",
        "signature",
        "docstring",
    ]


def test_asdict_roundtrip():
    sym = _make(symbol_type="method", docstring="Doc.")
    assert CodeSymbol(**dataclasses.asdict(sym)) == sym


def test_symbol_from_tmp_file_lines(tmp_path):
    src = tmp_path / "example.invalid.py"
    src.write_text("class A:\n    def m(self):\n        pass\n")
    lines = src.read_text().splitlines()
    sym = _make(
        name="m",
        symbol_type="method",
        file_path=src.name,
        line_start=2,
        line_end=len(lines),
        signature=lines[1].strip(),
    )
    assert sym.signature == "def m(self):"
    assert sym.line_end == 3
