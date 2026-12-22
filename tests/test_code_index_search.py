"""Exercise workspace_search_code over MCP with a source-built router.

Run with RAGON_TEST_CODEBASE_MEMORY pointing to a copy of the pinned
codebase-memory-mcp binary and CARGO_HOME and RUSTUP_HOME pointing to a
prepared toolchain with cached dependencies (the build is offline).
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

import pytest


def test_workspace_search_code_returns_a_real_index_hit(tmp_path):
    indexer = os.environ.get("RAGON_TEST_CODEBASE_MEMORY")
    if not indexer:
        pytest.skip("set RAGON_TEST_CODEBASE_MEMORY to run the real code index test")

    # Build outside the fixture repository so Cargo files cannot appear in the index.
    crate = Path(__file__).resolve().parents[1] / "ragon-code-rs"
    target = Path(os.environ.get("CARGO_TARGET_DIR", tmp_path / "target")).resolve()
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

    home = tmp_path / "home"
    install_bin = home / ".local/share/dreamference/ragon/bin"
    install_bin.mkdir(parents=True)
    shutil.copy2(target / "debug/ragon-code", install_bin / "ragon-code")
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
