"""Unit tests for context engine, hardware, and night shift data models."""

from dataclasses import FrozenInstanceError

import pytest

from dreamference.context_engine.code_symbol import CodeSymbol
from dreamference.context_engine.indexed_file import IndexedFile
from dreamference.hardware.adapter_task_candidate import TaskCandidate
from dreamference.hardware.hardware_telemetry import HardwareTelemetry
from dreamference.night_shift.autofill_candidate import AutofillCandidate


def test_code_symbol_fields_and_optional_docstring() -> None:
    """Verify CodeSymbol stores all fields and defaults docstring to None."""
    sym = CodeSymbol("parse_token", "function", "pkg/parser.py", 10, 24, "def parse_token(s: str)")
    assert (sym.name, sym.symbol_type, sym.file_path) == (
        "parse_token",
        "function",
        "pkg/parser.py",
    )
    assert (sym.line_start, sym.line_end) == (10, 24)
    assert sym.signature == "def parse_token(s: str)"
    assert sym.docstring is None

    documented = CodeSymbol(
        name="TokenParser",
        symbol_type="class",
        file_path="pkg/parser.py",
        line_start=1,
        line_end=8,
        signature="class TokenParser",
        docstring="Parse source text into normalized tokens.",
    )
    assert documented.docstring == "Parse source text into normalized tokens."


def test_indexed_file_initialization() -> None:
    """Verify IndexedFile holds path metadata, symbols, and token lists."""
    symbol = CodeSymbol("build_index", "function", "src/idx.py", 4, 15, "def build_index() -> None")
    indexed = IndexedFile(
        rel_path="src/idx.py",
        abs_path="/workspace/repo/src/idx.py",
        size_bytes=512,
        symbols=[symbol],
        tokens=["build_index", "build", "index"],
    )
    assert indexed.rel_path == "src/idx.py"
    assert indexed.abs_path == "/workspace/repo/src/idx.py"
    assert indexed.size_bytes == 512
    assert indexed.symbols == [symbol]
    assert indexed.tokens == ["build_index", "build", "index"]


def test_hardware_telemetry_fields_and_optional_defaults() -> None:
    """Verify HardwareTelemetry initializes required fields and empty string defaults."""
    minimal = HardwareTelemetry(
        is_gb10=True,
        gpu_name="Test Accelerator",
        driver_version="570.00.00",
        total_unified_memory_gb=128.0,
        available_memory_gb=96.5,
        used_memory_gb=31.5,
        vram_gb=128.0,
        arch="aarch64",
    )
    assert minimal.is_gb10 is True
    assert minimal.gpu_name == "Test Accelerator"
    assert minimal.driver_version == "570.00.00"
    assert (minimal.total_unified_memory_gb, minimal.vram_gb) == (128.0, 128.0)
    assert (minimal.available_memory_gb, minimal.used_memory_gb) == (96.5, 31.5)
    assert minimal.arch == "aarch64"
    assert minimal.machine == ""
    assert minimal.os_name == ""

    detailed = HardwareTelemetry(
        is_gb10=False,
        gpu_name="Discrete GPU",
        driver_version="565.01",
        total_unified_memory_gb=64.0,
        available_memory_gb=48.0,
        used_memory_gb=16.0,
        vram_gb=24.0,
        arch="x86_64",
        machine="Generic Vendor Box",
        os_name="Generic Linux 24.04",
    )
    assert detailed.machine == "Generic Vendor Box"
    assert detailed.os_name == "Generic Linux 24.04"


def test_task_candidate_initialization_and_frozen_immutability() -> None:
    """Verify TaskCandidate fields and FrozenInstanceError on mutation."""
    candidate = TaskCandidate(
        commit="1111111111111111111111111111111111111111",
        parent="0000000000000000000000000000000000000000",
        message="fix(parser): handle empty input",
        committed_at=1_700_000_000,
        tests=("tests/test_parser.py",),
        files=("pkg/parser.py", "tests/test_parser.py"),
        changed_lines=14,
    )
    assert candidate.commit == "1111111111111111111111111111111111111111"
    assert candidate.parent == "0000000000000000000000000000000000000000"
    assert candidate.message == "fix(parser): handle empty input"
    assert candidate.committed_at == 1_700_000_000
    assert candidate.tests == ("tests/test_parser.py",)
    assert candidate.files == ("pkg/parser.py", "tests/test_parser.py")
    assert candidate.changed_lines == 14

    with pytest.raises(FrozenInstanceError):
        candidate.changed_lines = 20  # type: ignore[misc]


def test_autofill_candidate_initialization_and_frozen_immutability() -> None:
    """Verify AutofillCandidate fields, nullable test, and FrozenInstanceError on mutation."""
    candidate = AutofillCandidate(
        key="ci-test:test_parser",
        source="ci",
        title="Parser fails on blank token",
        detail="Assertion failure when token list is empty.",
        test="pytest -q tests/test_parser.py",
        acceptance="test_parser passes on empty input",
    )
    assert (candidate.key, candidate.source) == ("ci-test:test_parser", "ci")
    assert candidate.title == "Parser fails on blank token"
    assert candidate.detail == "Assertion failure when token list is empty."
    assert candidate.test == "pytest -q tests/test_parser.py"
    assert candidate.acceptance == "test_parser passes on empty input"

    untested = AutofillCandidate(
        "spec:s4", "spec", "Add schema", "Missing section.", None, "Present"
    )
    assert untested.test is None

    with pytest.raises(FrozenInstanceError):
        candidate.title = "Updated title"  # type: ignore[misc]
