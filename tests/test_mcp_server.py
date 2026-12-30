import json
import os
import shutil
from pathlib import Path

import pytest

from dreamference.mcp_server import MCPServer


def test_mcp_initialize():
    server = MCPServer()
    req = {"jsonrpc": "2.0", "id": 1, "method": "initialize"}
    resp = server.handle_request(req)
    assert resp["id"] == 1
    assert resp["result"]["serverInfo"]["name"] == "dreamference-mcp-server"


def test_mcp_list_tools():
    server = MCPServer()
    req = {"jsonrpc": "2.0", "id": 2, "method": "tools/list"}
    resp = server.handle_request(req)
    tools = resp["result"]["tools"]
    tool_names = [t["name"] for t in tools]
    assert "ide_get_active_editor" in tool_names
    assert "ide_get_diagnostics" in tool_names
    assert "workspace_search_code" in tool_names


def test_mcp_call_tool():
    server = MCPServer()
    req = {
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "ide_open_file",
            "arguments": {"file_path": "main.py", "line": 10, "column": 5},
        },
    }
    resp = server.handle_request(req)
    assert "result" in resp
    content = json.loads(resp["result"]["content"][0]["text"])
    assert content["status"] == "success"


@pytest.mark.xfail(strict=True, reason="bug #6230: ide_open_file claims a file was opened")
def test_open_file_without_a_companion_is_not_reported_as_opened():
    server = MCPServer()
    outcome = server.execute_tool("ide_open_file", {"file_path": "nowhere_6230.py"})
    assert outcome["status"] == "not_opened" and "nowhere_6230.py" in outcome["message"]
    opened = server.execute_tool("ide_get_open_files", {})["open_files"]
    assert "nowhere_6230.py" not in opened
    assert server.execute_tool("ide_get_active_editor", {}).get("file_path") != "nowhere_6230.py"


def test_stdio_loop_follows_json_rpc(tmp_path):
    # Drives the real loop. Notifications used to be answered with -32601, and a failing tool was
    # reported as a parse error with no id, which left the client waiting forever.
    lines = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "ping"},
        {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "workspace_search_code",
                "arguments": {"query": "x", "top_k": "many"},
            },
        },
        {
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "ide_apply_diff",
                "arguments": {"file_path": "a.py", "diff_content": "-x\n+y"},
            },
        },
    ]
    stdin = "\n".join(json.dumps(line) for line in lines) + "\n{not json\n"
    replies = _stdio_replies(tmp_path, stdin.encode())

    assert [r.get("id") for r in replies] == [1, 2, 3, 4, None]  # nothing for the notification
    assert replies[1]["result"] == {}
    assert replies[2]["error"]["code"] == -32603
    assert json.loads(replies[3]["result"]["content"][0]["text"])["status"] == "not_applied"
    assert replies[4]["error"]["code"] == -32700


def _find_win_sh() -> str | None:
    if os.name != "nt":
        return None
    found = shutil.which("sh")
    if found:
        return found
    git_exe = shutil.which("git")
    if not git_exe:
        return None
    cand = Path(git_exe).resolve().parents[1] / "bin" / "sh.exe"
    return str(cand) if cand.is_file() else None


def _fake_ragon_code(tmp_path, monkeypatch, script: str):
    """Installs a stand-in `ragon-code` where CodeIndexSearch looks for the real one."""
    from dreamference.mcp_server import code_index_search

    install = tmp_path / "install"
    (install / "bin").mkdir(parents=True)
    monkeypatch.setattr(code_index_search, "INSTALL_DIR", str(install))
    if os.name == "nt":
        sh_exe = _find_win_sh()
        assert sh_exe is not None, "Git for Windows sh.exe is required for stand-ins"
        sh_path = install / "bin" / "ragon-code.sh"
        sh_path.write_text("#!/bin/sh\n" + script)
        cmd_path = install / "bin" / "ragon-code.cmd"
        cmd_path.write_text(f'@"{sh_exe}" "{sh_path}" %*\r\n')
        return cmd_path
    binary = install / "bin" / "ragon-code"
    binary.write_text("#!/bin/sh\n" + script, encoding="utf-8")
    binary.chmod(0o755)
    return binary


def test_code_search_is_answered_by_the_code_index_when_the_workspace_has_one(
    tmp_path, monkeypatch
):
    # The router's rows, not the context engine: no workspace walk and no embedding model.
    answer = {
        "op": "search",
        "rows": [
            {"tag": None, "path": "pkg/a.py", "line": 15, "detail": "class pkg.a.Loader"},
            {"tag": None, "path": "pkg/a.py", "line": 40, "detail": "method pkg.a.Loader.load"},
            {"tag": None, "path": "pkg/b.py", "line": 3, "detail": "function pkg.b.helper"},
        ],
    }
    calls = tmp_path / "calls"
    _fake_ragon_code(
        tmp_path,
        monkeypatch,
        f"echo \"$@\" >> '{calls.as_posix()}'\ncat <<'JSON'\n{json.dumps(answer)}\nJSON\n",
    )
    server = MCPServer()
    monkeypatch.setattr(
        MCPServer,
        "context_engine",
        property(lambda self: (_ for _ in ()).throw(AssertionError("engine built"))),
    )
    result = server.execute_tool("workspace_search_code", {"query": "loader load", "top_k": 2})
    assert result == [
        {
            "rel_path": "pkg/a.py",
            "line": 15,
            "kind": "class",
            "symbol": "pkg.a.Loader",
            "source": "ragon-code",
        },
        {
            "rel_path": "pkg/a.py",
            "line": 40,
            "kind": "method",
            "symbol": "pkg.a.Loader.load",
            "source": "ragon-code",
        },
    ]
    # The words are separate arguments: no shell, and nothing the query says is interpreted.
    assert calls.read_text(encoding="utf-8").strip() == "search --json --limit 2 -- loader load"


def test_code_search_passes_words_that_look_like_options_as_words(tmp_path, monkeypatch):
    # The words came before `--json` with no `--`: a query word such as `--path` was read by
    # `ragon-code` as its option (and `-x` failed the call, sending the search to the slow engine).
    from dreamference.mcp_server import CodeIndexSearch

    calls = tmp_path / "calls"
    _fake_ragon_code(
        tmp_path, monkeypatch, f"echo \"$@\" >> '{calls.as_posix()}'\necho '{{\"rows\": []}}'\n"
    )
    assert CodeIndexSearch.search("--path vendor -x") == []
    assert (
        calls.read_text(encoding="utf-8").strip() == "search --json --limit 5 -- --path vendor -x"
    )


def test_code_search_falls_back_to_the_context_engine(tmp_path, monkeypatch):
    from unittest.mock import MagicMock

    from dreamference.mcp_server import CodeIndexSearch

    engine = MagicMock()
    engine.search_code.return_value = [{"rel_path": "x.py", "score": 1.0}]
    monkeypatch.setattr(MCPServer, "context_engine", property(lambda self: engine))
    # Not installed.
    monkeypatch.setattr(
        "dreamference.mcp_server.code_index_search.INSTALL_DIR", str(tmp_path / "nowhere")
    )
    assert CodeIndexSearch.executable() is None
    assert MCPServer().execute_tool("workspace_search_code", {"query": "x"}) == [
        {"rel_path": "x.py", "score": 1.0}
    ]
    # Installed, but this workspace has no index (exit 3), or the call fails, or prints no JSON.
    for script in (
        "echo 'no code index for this repository yet'\nexit 3\n",
        "exit 1\n",
        "echo not json\n",
    ):
        _fake_ragon_code(tmp_path / script[:6].strip().replace(" ", "_"), monkeypatch, script)
        assert CodeIndexSearch.search("x") is None
        assert MCPServer().execute_tool("workspace_search_code", {"query": "x"}) == [
            {"rel_path": "x.py", "score": 1.0}
        ]
    assert engine.index_workspace.call_count == 4


def test_web_search_hands_the_category_time_range_and_language_to_the_program():
    # The wording of a failed search (every engine refusing, an unreachable instance) is the
    # program's own, pinned by ragon-web-rs; this tool passes it on (tests/test_web_tools.py).
    from unittest.mock import patch

    from dreamference.mcp_server.web_tools import WebTools

    with (
        patch.object(WebTools, "airgapped_level", return_value="off"),
        patch.object(WebTools, "_run", return_value={}) as run,
    ):
        WebTools.search("climate summit", categories="social", time_range="week")
    name, arguments, echo, _ = run.call_args.args
    assert name == "ragon-search" and echo == {"query": "climate summit"}
    assert arguments[arguments.index("-c") + 1] == "social"
    assert arguments[arguments.index("-t") + 1] == "week" and "-l" not in arguments


def _stdio_replies(tmp_path, stdin: bytes) -> list:
    """Feeds raw bytes to the real stdio loop of this checkout and returns its replies."""
    import os
    import subprocess
    import sys
    from pathlib import Path

    # This checkout first: from `tmp_path` an editable install elsewhere would be imported instead.
    root = str(Path(__file__).resolve().parents[1])
    env = {
        **os.environ,
        "PYTHONPATH": os.pathsep.join(filter(None, [root, os.environ.get("PYTHONPATH")])),
    }
    out = subprocess.run(
        [sys.executable, "-c", "from dreamference.mcp_server import main; main()"],
        input=stdin,
        capture_output=True,
        timeout=60,
        cwd=tmp_path,
        env=env,
    ).stdout
    return [json.loads(line) for line in out.decode().splitlines()]


def test_a_line_that_is_not_utf8_is_a_parse_error_and_the_server_keeps_answering(tmp_path):
    ping = json.dumps({"jsonrpc": "2.0", "id": 7, "method": "ping"}).encode()
    replies = _stdio_replies(
        tmp_path, b'{"jsonrpc": "2.0", "id": 1, "method": "\xff\xfe"}\n' + ping + b"\n"
    )
    assert [r.get("id") for r in replies] == [None, 7]
    assert replies[0]["error"]["code"] == -32700
    assert replies[1]["result"] == {}


def test_a_request_longer_than_64_kib_is_answered_and_the_server_keeps_answering(tmp_path):
    # A diff for ide_apply_diff is easily larger than asyncio's default line limit.
    big = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "ide_apply_diff",
            "arguments": {"file_path": "a.py", "diff_content": "+x\n" * 50_000},
        },
    }
    ping = {"jsonrpc": "2.0", "id": 2, "method": "ping"}
    replies = _stdio_replies(tmp_path, (json.dumps(big) + "\n" + json.dumps(ping) + "\n").encode())
    assert [r.get("id") for r in replies] == [1, 2]
    assert "result" in replies[0]


def test_a_tool_call_whose_params_or_arguments_are_null_is_answered():
    # JSON-RPC allows `null` here; `params.get("arguments", {})` handed None on, and the tool
    # failed with an AttributeError reported as an internal error (-32603).
    for params in ({"name": "ide_get_active_editor", "arguments": None}, None):
        req = {"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": params}
        resp = MCPServer().handle_request(req)
        assert "result" in resp, resp


def test_code_search_asks_the_router_for_as_many_rows_as_top_k(tmp_path, monkeypatch):
    # Without `--limit` the router answered its default 40 rows, so a `top_k` of 60 got 40; it
    # takes at most 200.
    from dreamference.mcp_server import CodeIndexSearch

    calls = tmp_path / "calls"
    _fake_ragon_code(
        tmp_path, monkeypatch, f"echo \"$@\" >> '{calls.as_posix()}'\necho '{{\"rows\": []}}'\n"
    )
    CodeIndexSearch.search("loader", top_k=60)
    CodeIndexSearch.search("loader", top_k=500)
    assert calls.read_text(encoding="utf-8").splitlines() == [
        "search --json --limit 60 -- loader",
        "search --json --limit 200 -- loader",
    ]
