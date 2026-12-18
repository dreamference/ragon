"""Tests for the MCP server's code index search: it runs `ragon-code`, here a stand-in."""

import json
import subprocess
from unittest.mock import patch

from dreamference.mcp_server import code_index_search
from dreamference.mcp_server.code_index_search import (
    NO_INDEX_EXIT,
    SEARCH_TIMEOUT_S,
    CodeIndexSearch,
)


def _rows(rows):
    return subprocess.CompletedProcess([], 0, stdout=json.dumps({"rows": rows}), stderr="")


def _install(tmp_path, monkeypatch):
    """Points INSTALL_DIR at tmp_path and drops an executable ragon-code there."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(tmp_path))
    binary = bin_dir / "ragon-code"
    binary.write_text("#!/bin/sh\n")
    binary.chmod(0o755)


def test_no_binary_means_no_answer(tmp_path, monkeypatch):
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(tmp_path / "nope"))
    assert CodeIndexSearch.executable() is None
    assert CodeIndexSearch.search("loader") is None
    assert CodeIndexSearch.search("   ") is None
    assert CodeIndexSearch.search("") is None


def test_executable_needs_the_binary_and_execute(tmp_path, monkeypatch):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(tmp_path))
    binary = bin_dir / "ragon-code"
    binary.write_text("#!/bin/sh\necho ok\n")
    binary.chmod(0o644)
    assert CodeIndexSearch.executable() is None
    binary.chmod(0o755)
    assert CodeIndexSearch.executable() == str(binary)


def test_rows_are_shaped_and_cut_to_top_k(tmp_path, monkeypatch):
    _install(tmp_path, monkeypatch)
    rows = [
        {"path": "a.py", "line": 1, "detail": "class a.C"},
        {"path": "b.py", "line": 2, "detail": "method a.C.m"},
        {"path": "c.py", "line": 3},
    ]
    with patch(
        "dreamference.mcp_server.code_index_search.subprocess.run", return_value=_rows(rows)
    ):
        got = CodeIndexSearch.search("c m", top_k=2, cwd="/w")
    assert got == [
        {
            "rel_path": "a.py",
            "line": 1,
            "kind": "class",
            "symbol": "a.C",
            "source": "ragon-code",
        },
        {
            "rel_path": "b.py",
            "line": 2,
            "kind": "method",
            "symbol": "a.C.m",
            "source": "ragon-code",
        },
    ]


def test_the_call_clamps_and_quotes_its_arguments(tmp_path, monkeypatch):
    _install(tmp_path, monkeypatch)
    with patch(
        "dreamference.mcp_server.code_index_search.subprocess.run", return_value=_rows([])
    ) as run:
        assert CodeIndexSearch.search("--x y", top_k=500) == []
    args = run.call_args.args[0]
    assert args == [
        str(tmp_path / "bin" / "ragon-code"),
        "search",
        "--json",
        "--limit",
        "200",
        "--",
        "--x",
        "y",
    ]
    assert run.call_args.kwargs["cwd"] == str(__import__("pathlib").Path.cwd())
    assert run.call_args.kwargs["timeout"] == SEARCH_TIMEOUT_S


def test_every_refusal_returns_none(tmp_path, monkeypatch):
    _install(tmp_path, monkeypatch)
    run = "dreamference.mcp_server.code_index_search.subprocess.run"
    for return_value in (
        subprocess.CompletedProcess([], NO_INDEX_EXIT, stdout="", stderr=""),
        subprocess.CompletedProcess([], 1, stdout="", stderr=""),
        subprocess.CompletedProcess([], 0, stdout="nope", stderr=""),
    ):
        with patch(run, return_value=return_value):
            assert CodeIndexSearch.search("x") is None
    for side_effect in (subprocess.TimeoutExpired("ragon-code", SEARCH_TIMEOUT_S), OSError):
        with patch(run, side_effect=side_effect):
            assert CodeIndexSearch.search("x") is None
    # A top_k of 0 asks for zero rows: the router's rows are all dropped.
    with patch(
        "dreamference.mcp_server.code_index_search.subprocess.run",
        return_value=_rows([{"path": "a.py", "line": 1}]),
    ):
        assert CodeIndexSearch.search("x", top_k=0) == []
