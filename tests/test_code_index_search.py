"""Unit tests for CodeIndexSearch executable discovery, query execution and fallback paths."""

import json
import os
import pathlib
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.mcp_server import CodeIndexSearch, code_index_search
from dreamference.mcp_server.code_index_search import (
    NO_INDEX_EXIT,
    SEARCH_TIMEOUT_S,
    WINDOWS_BINARIES,
    WINDOWS_OS_NAME,
)


def _install_posix_binary(tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch) -> pathlib.Path:
    install_dir = tmp_path / "install"
    bin_dir = install_dir / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    binary = bin_dir / "ragon-code"
    binary.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    binary.chmod(0o755)
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(install_dir))
    monkeypatch.setattr(
        code_index_search,
        "os",
        SimpleNamespace(
            name="posix",
            X_OK=os.X_OK,
            access=lambda path, mode: mode == os.X_OK and pathlib.Path(path) == binary,
        ),
    )
    return binary


def test_module_constants_and_package_reexport() -> None:
    assert CodeIndexSearch is code_index_search.CodeIndexSearch
    assert NO_INDEX_EXIT == 3
    assert SEARCH_TIMEOUT_S == 20
    assert WINDOWS_OS_NAME == "nt"
    assert WINDOWS_BINARIES == ("ragon-code.exe", "ragon-code.cmd")


def test_executable_posix_requires_regular_executable_file_in_install_dir(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    install_dir = tmp_path / "install"
    bin_dir = install_dir / "bin"
    bin_dir.mkdir(parents=True)
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(install_dir))

    path_dir = tmp_path / "external_path"
    path_dir.mkdir()
    stray = path_dir / "ragon-code"
    stray.write_text("#!/bin/sh\n", encoding="utf-8")
    stray.chmod(0o755)
    monkeypatch.setenv("PATH", str(path_dir))

    executable_paths: set[str] = {str(stray)}
    monkeypatch.setattr(
        code_index_search,
        "os",
        SimpleNamespace(
            name="posix",
            X_OK=os.X_OK,
            access=lambda path, mode: mode == os.X_OK and path in executable_paths,
        ),
    )
    assert CodeIndexSearch.executable() is None

    candidate = bin_dir / "ragon-code"
    candidate.mkdir()
    executable_paths.add(str(candidate))
    assert CodeIndexSearch.executable() is None
    candidate.rmdir()

    candidate.write_text("#!/bin/sh\n", encoding="utf-8")
    executable_paths.discard(str(candidate))
    assert CodeIndexSearch.executable() is None

    executable_paths.add(str(candidate))
    assert CodeIndexSearch.executable() == str(candidate)

    if os.name != WINDOWS_OS_NAME:
        monkeypatch.setattr(code_index_search, "os", os)
        candidate.chmod(0o644)
        assert CodeIndexSearch.executable() is None
        candidate.chmod(0o755)
        assert CodeIndexSearch.executable() == str(candidate)


def test_executable_windows_checks_exe_before_cmd_and_skips_directories(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    install_dir = tmp_path / "win_install"
    bin_dir = install_dir / "bin"
    bin_dir.mkdir(parents=True)
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(install_dir))
    monkeypatch.setattr(
        code_index_search,
        "os",
        SimpleNamespace(name=WINDOWS_OS_NAME, X_OK=os.X_OK, access=os.access),
    )

    (bin_dir / "ragon-code").write_text("posix", encoding="utf-8")
    assert CodeIndexSearch.executable() is None

    exe_path = bin_dir / "ragon-code.exe"
    cmd_path = bin_dir / "ragon-code.cmd"
    exe_path.mkdir()
    cmd_path.write_text("@echo off\r\n", encoding="utf-8")
    assert CodeIndexSearch.executable() == str(cmd_path)

    exe_path.rmdir()
    exe_path.write_bytes(b"MZ")
    assert CodeIndexSearch.executable() == str(exe_path)


def test_search_returns_none_without_spawning_when_binary_is_missing(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(tmp_path / "unbuilt"))
    assert CodeIndexSearch.executable() is None

    def fail_run(*_args: object, **_kwargs: object) -> subprocess.CompletedProcess[str]:
        raise AssertionError("subprocess.run must not be called when binary is missing")

    monkeypatch.setattr(code_index_search.subprocess, "run", fail_run)
    assert CodeIndexSearch.search("CodeIndexSearch") is None


def test_search_returns_none_without_spawning_for_empty_or_whitespace_query(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    binary = _install_posix_binary(tmp_path, monkeypatch)
    assert CodeIndexSearch.executable() == str(binary)

    def fail_run(*_args: object, **_kwargs: object) -> subprocess.CompletedProcess[str]:
        raise AssertionError("subprocess.run must not be called for blank queries")

    monkeypatch.setattr(code_index_search.subprocess, "run", fail_run)
    assert CodeIndexSearch.search("") is None
    assert CodeIndexSearch.search("   \t\n  ") is None


def test_search_invokes_router_and_formats_records(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    binary = _install_posix_binary(tmp_path, monkeypatch)
    workspace = tmp_path / "workspace"
    workspace.mkdir()
    captured: dict[str, Any] = {}

    payload = {
        "rows": [
            {
                "path": "dreamference/mcp_server/code_index_search.py",
                "line": 27,
                "detail": "class CodeIndexSearch",
            },
            {
                "path": "ragon-code-rs/src/lib.rs",
                "line": 91,
                "detail": "fn search(query: &str) -> Result",
            },
            {
                "path": "ragon-code-rs/src/mod.rs",
                "line": 1,
                "detail": "module",
            },
            {},
        ]
    }

    def fake_run(cmd: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        captured["cmd"] = cmd
        captured["kwargs"] = kwargs
        return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(payload), stderr="")

    monkeypatch.setattr(code_index_search.subprocess, "run", fake_run)

    records = CodeIndexSearch.search(
        "  --path   vendor/pkg  CodeIndexSearch  ",
        cwd=str(workspace),
    )

    assert captured["cmd"] == [
        str(binary),
        "search",
        "--json",
        "--limit",
        "5",
        "--",
        "--path",
        "vendor/pkg",
        "CodeIndexSearch",
    ]
    assert captured["kwargs"] == {
        "cwd": str(workspace),
        "capture_output": True,
        "text": True,
        "encoding": "utf-8",
        "errors": "replace",
        "stdin": subprocess.DEVNULL,
        "timeout": SEARCH_TIMEOUT_S,
    }
    assert records == [
        {
            "rel_path": "dreamference/mcp_server/code_index_search.py",
            "line": 27,
            "kind": "class",
            "symbol": "CodeIndexSearch",
            "source": "ragon-code",
        },
        {
            "rel_path": "ragon-code-rs/src/lib.rs",
            "line": 91,
            "kind": "fn",
            "symbol": "search(query: &str) -> Result",
            "source": "ragon-code",
        },
        {
            "rel_path": "ragon-code-rs/src/mod.rs",
            "line": 1,
            "kind": "module",
            "symbol": "",
            "source": "ragon-code",
        },
        {
            "rel_path": None,
            "line": None,
            "kind": "",
            "symbol": "",
            "source": "ragon-code",
        },
    ]


def test_search_defaults_cwd_to_current_directory_and_handles_empty_rows(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _install_posix_binary(tmp_path, monkeypatch)
    workspace = tmp_path / "default_cwd"
    workspace.mkdir()
    monkeypatch.chdir(workspace)

    cwds: list[object] = []
    outputs = iter(['{"rows": []}', "{}"])

    def fake_run(cmd: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        cwds.append(kwargs.get("cwd"))
        return subprocess.CompletedProcess(cmd, 0, stdout=next(outputs), stderr="")

    monkeypatch.setattr(code_index_search.subprocess, "run", fake_run)

    assert CodeIndexSearch.search("unmatched") == []
    assert CodeIndexSearch.search("missing_rows_key") == []
    assert cwds == [str(workspace), str(workspace)]


def test_search_clamps_router_limit_and_truncates_returned_rows(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _install_posix_binary(tmp_path, monkeypatch)
    limits: list[str] = []
    five_rows = {
        "rows": [
            {"path": f"pkg/mod_{idx}.py", "line": idx + 1, "detail": f"def fn_{idx}"}
            for idx in range(5)
        ]
    }

    def fake_run(cmd: list[str], **_kwargs: object) -> subprocess.CompletedProcess[str]:
        limits.append(cmd[cmd.index("--limit") + 1])
        return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(five_rows), stderr="")

    monkeypatch.setattr(code_index_search.subprocess, "run", fake_run)

    two = CodeIndexSearch.search("fn", top_k=2, cwd=str(tmp_path))
    assert two is not None
    assert [row["symbol"] for row in two] == ["fn_0", "fn_1"]

    over_max = CodeIndexSearch.search("fn", top_k=500, cwd=str(tmp_path))
    assert over_max is not None
    assert len(over_max) == 5

    assert CodeIndexSearch.search("fn", top_k=0, cwd=str(tmp_path)) == []
    assert CodeIndexSearch.search("fn", top_k=-3, cwd=str(tmp_path)) == []
    assert limits == ["2", "200", "1", "1"]


def test_search_returns_none_on_nonzero_exit_malformed_json_or_subprocess_errors(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _install_posix_binary(tmp_path, monkeypatch)
    valid_stdout = json.dumps({"rows": [{"path": "pkg/a.py", "line": 10, "detail": "def alpha"}]})

    for exit_code in (NO_INDEX_EXIT, 1, -1):
        monkeypatch.setattr(
            code_index_search.subprocess,
            "run",
            lambda cmd, code=exit_code, **_kw: subprocess.CompletedProcess(
                cmd, code, stdout=valid_stdout, stderr="index error"
            ),
        )
        assert CodeIndexSearch.search("alpha", cwd=str(tmp_path)) is None

    for bad_stdout in ("not-json{", ""):
        monkeypatch.setattr(
            code_index_search.subprocess,
            "run",
            lambda cmd, out=bad_stdout, **_kw: subprocess.CompletedProcess(
                cmd, 0, stdout=out, stderr=""
            ),
        )
        assert CodeIndexSearch.search("alpha", cwd=str(tmp_path)) is None

    errors: tuple[Exception, ...] = (
        FileNotFoundError("ragon-code missing"),
        subprocess.TimeoutExpired(cmd="ragon-code", timeout=SEARCH_TIMEOUT_S),
        subprocess.SubprocessError("router crashed"),
    )
    for exc in errors:

        def raise_err(*_args: object, err: Exception = exc, **_kwargs: object) -> None:
            raise err

        monkeypatch.setattr(code_index_search.subprocess, "run", raise_err)
        assert CodeIndexSearch.search("alpha", cwd=str(tmp_path)) is None


def _build_code_router(tmp_path: pathlib.Path) -> pathlib.Path:
    """Build the standalone router outside the indexed fixture."""
    crate = pathlib.Path(__file__).resolve().parents[1] / "ragon-code-rs"
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", tmp_path / "target")).resolve()
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--offline",
            "--bin",
            "ragon-code",
            "--target-dir",
            str(target),
        ],
        cwd=crate,
        check=True,
        timeout=600,
    )
    return target / "debug/ragon-code"


def indexed_code_workspace(
    tmp_path: pathlib.Path,
) -> tuple[pathlib.Path, dict[str, str]]:
    """Search a real index over MCP with the pinned writer and real router.

    The release gate provides both executables. Local opt-in runs can still
    build the router from the crate with their offline Cargo cache.
    """
    required = os.environ.get("RAGON_RELEASE_GATE") == "1"
    indexer = os.environ.get("RAGON_TEST_CODEBASE_MEMORY")
    binary = os.environ.get("RAGON_TEST_CODE_BINARY")
    if not indexer:
        if required:
            pytest.fail("the release gate requires the pinned codebase-memory-mcp")
        pytest.skip("set RAGON_TEST_CODEBASE_MEMORY to run the real code index test")
    if required and not binary:
        pytest.fail("the release gate requires the packaged ragon-code")
    router = pathlib.Path(binary) if binary else _build_code_router(tmp_path)
    for executable in (pathlib.Path(indexer), router):
        assert executable.is_file() and os.access(executable, os.X_OK), executable

    home = tmp_path / "home"
    install_bin = home / ".local/share/dreamference/ragon/bin"
    install_bin.mkdir(parents=True, exist_ok=True)
    shutil.copy2(router, install_bin / "ragon-code")
    indexer_copy = shutil.copy2(indexer, tmp_path / "codebase-memory-mcp")
    repo = tmp_path / "workspace"
    repo.mkdir()
    (repo / "palette.py").write_text(
        '"""Synthetic palette."""\n\ndef select_amethyst_palette():\n    return 17\n',
        encoding="utf-8",
    )
    env = {
        "HOME": str(home),
        "PATH": os.defpath,
        "CBM_CACHE_DIR": str(tmp_path / "graph"),
        "CBM_SEMANTIC_ENABLED": "0",
        "CBM_WORKERS": "1",
    }
    for args in (
        ["init", "--quiet", "--template="],
        ["add", "palette.py"],
        [
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "Synthetic palette",
        ],
    ):
        subprocess.run(
            ["git", *args],
            cwd=repo,
            env={**env, "GIT_CONFIG_NOSYSTEM": "1"},
            check=True,
            timeout=10,
        )

    # Run the production graph writer directly. The index supervisor requires a
    # node's systemd and model-idle probe, neither of which the router query uses.
    with TemporaryDirectory(prefix="cbm-") as runtime:
        indexed = subprocess.run(
            [
                indexer_copy,
                "cli",
                "--quiet",
                "index_repository",
                json.dumps({"repo_path": str(repo)}),
            ],
            cwd=repo,
            env={**env, "CBM_RUNTIME_DIR": runtime},
            capture_output=True,
            text=True,
            timeout=60,
        )
    assert indexed.returncode == 0, (indexed.stdout, indexed.stderr)

    return repo, env


def test_workspace_search_code_returns_a_real_index_hit(tmp_path: pathlib.Path) -> None:
    """The Python MCP entry point returns a real indexed hit without fallback."""
    repo, env = indexed_code_workspace(tmp_path)
    env["PYTHONPATH"] = str(pathlib.Path(__file__).resolve().parents[1])
    # A broken router must fail the MCP call rather than start the embedding engine.
    server = """
from dreamference.mcp_server import MCPServer

def refuse_fallback(self):
    raise AssertionError('workspace_search_code fell back instead of using ragon-code')

MCPServer.context_engine = property(refuse_fallback)
MCPServer().run_stdio()
"""
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize"},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "workspace_search_code",
                "arguments": {"query": "select_amethyst_palette", "top_k": 1},
            },
        },
    ]
    result = subprocess.run(
        [sys.executable, "-c", server],
        cwd=repo,
        env=env,
        input="".join(json.dumps(request) + "\n" for request in requests),
        capture_output=True,
        text=True,
        timeout=40,
    )
    assert result.returncode == 0, result.stderr
    initialized, listed, called = map(json.loads, result.stdout.splitlines())
    assert initialized["id"] == 1 and "result" in initialized
    assert listed["id"] == 2
    assert "workspace_search_code" in {tool["name"] for tool in listed["result"]["tools"]}
    assert called["id"] == 3 and "result" in called, called
    hits = json.loads(called["result"]["content"][0]["text"])
    assert len(hits) == 1, hits
    assert hits[0]["source"] == "ragon-code"
    assert hits[0]["rel_path"] == "palette.py"
    assert hits[0]["line"] == 3
    assert hits[0]["symbol"].rsplit(".", 1)[-1] == "select_amethyst_palette"
