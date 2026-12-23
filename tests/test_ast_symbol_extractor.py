"""Branch tests for ASTSymbolExtractor: definition kinds, line ranges and malformed input.

The extractor walks the whole AST, so a method is found as deeply as a top-level definition;
and a partial file must never abort the caller, so a SyntaxError yields an empty list.
"""

from dataclasses import asdict
from pathlib import Path

from dreamference.context_engine.ast_symbol_extractor import ASTSymbolExtractor
from dreamference.context_engine.code_symbol import CodeSymbol

SOURCE = '''class Widget:
    """A widget."""

    def render(self, width):
        """Renders it."""
        return width


def compute(a, b):
    """Adds two numbers."""
    return a + b


async def load(path, retries=3):
    """Loads a file."""
    return path
'''


def test_extraction_finds_classes_functions_methods_async_and_nested_lines() -> None:
    symbols = ASTSymbolExtractor.extract_python_ast(
        Path("/workspace/widget.py"), "widget.py", SOURCE
    )
    by_name = {s.name: s for s in symbols}
    assert set(by_name) == {"Widget", "render", "compute", "load"}
    assert all(isinstance(s, CodeSymbol) for s in symbols)
    assert all(s.file_path == "widget.py" for s in symbols)
    widget = by_name["Widget"]
    assert widget.symbol_type == "class"
    assert widget.signature == "class Widget"
    assert widget.docstring == "A widget."
    assert widget.line_start == 1
    assert widget.line_end == 6
    assert by_name["render"].line_start == 4
    assert by_name["render"].line_end == 6
    compute = by_name["compute"]
    assert compute.symbol_type == "function"
    assert compute.signature == "def compute(a, b)"
    assert compute.docstring == "Adds two numbers."
    load = by_name["load"]
    assert load.symbol_type == "function"
    assert load.signature == "def load(path, retries)"
    assert load.line_start == 14
    assert asdict(compute) == {
        "name": "compute",
        "symbol_type": "function",
        "file_path": "widget.py",
        "line_start": 9,
        "line_end": 11,
        "signature": "def compute(a, b)",
        "docstring": "Adds two numbers.",
    }


def test_definitions_without_docstrings_default_to_none() -> None:
    symbols = ASTSymbolExtractor.extract_python_ast(
        Path("/workspace/plain.py"), "plain.py", "def plain(x):\n    return x\n"
    )
    assert [asdict(s) for s in symbols] == [
        {
            "name": "plain",
            "symbol_type": "function",
            "file_path": "plain.py",
            "line_start": 1,
            "line_end": 2,
            "signature": "def plain(x)",
            "docstring": None,
        }
    ]


def test_invalid_python_returns_no_symbols_and_never_raises() -> None:
    assert (
        ASTSymbolExtractor.extract_python_ast(
            Path("/workspace/broken.py"), "broken.py", "def broken(:\n"
        )
        == []
    )
