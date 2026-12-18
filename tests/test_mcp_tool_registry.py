"""Unit tests for MCPToolRegistry schema definitions, listing, dispatch and unknown-tool errors."""

import json
from typing import Any
from unittest.mock import MagicMock

import pytest

from dreamference.mcp_server import MCPServer
from dreamference.mcp_server import MCPToolRegistry as ExportedMCPToolRegistry
from dreamference.mcp_server import mcp_server as mcp_module
from dreamference.mcp_server.code_index_search import CodeIndexSearch
from dreamference.mcp_server.ide_state import IDEState
from dreamference.mcp_server.mcp_tool_registry import MCPToolRegistry
from dreamference.mcp_server.web_tools import WebTools

EXPECTED_TOOL_NAMES: tuple[str, ...] = (
    "ide_get_active_editor",
    "ide_get_diagnostics",
    "ide_get_open_files",
    "ide_open_file",
    "ide_apply_diff",
    "web_search",
    "web_fetch",
    "workspace_search_code",
)


def _call_tool(server: MCPServer, name: str, arguments: dict[str, Any], req_id: int = 1) -> Any:
    """Invoke `tools/call` through JSON-RPC and decode the returned text payload."""
    response = server.handle_request(
        {
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        }
    )
    assert response["jsonrpc"] == "2.0"
    assert response["id"] == req_id
    content = response["result"]["content"]
    assert len(content) == 1
    assert content[0]["type"] == "text"
    return json.loads(content[0]["text"])


def test_registry_exports_fresh_ordered_tool_definitions() -> None:
    assert ExportedMCPToolRegistry is MCPToolRegistry
    tools = MCPToolRegistry.get_tool_definitions()
    assert MCPToolRegistry().get_tool_definitions() == tools
    assert tuple(tool["name"] for tool in tools) == EXPECTED_TOOL_NAMES

    for tool in tools:
        assert set(tool) == {"name", "description", "inputSchema"}
        assert isinstance(tool["description"], str) and tool["description"].strip()
        schema = tool["inputSchema"]
        assert schema["type"] == "object"
        assert isinstance(schema["properties"], dict)
        if "required" in schema:
            assert schema["required"]
            assert set(schema["required"]) <= set(schema["properties"])

    tools[0]["inputSchema"]["properties"]["injected"] = {"type": "string"}
    tools.clear()
    fresh = MCPToolRegistry.get_tool_definitions()
    assert len(fresh) == len(EXPECTED_TOOL_NAMES)
    assert "injected" not in fresh[0]["inputSchema"]["properties"]


def test_ide_tool_schemas_define_exact_properties_and_required_fields() -> None:
    by_name = {tool["name"]: tool for tool in MCPToolRegistry.get_tool_definitions()}

    assert by_name["ide_get_active_editor"]["inputSchema"] == {
        "type": "object",
        "properties": {},
    }
    assert "cursor" in by_name["ide_get_active_editor"]["description"]

    assert by_name["ide_get_diagnostics"]["inputSchema"] == {
        "type": "object",
        "properties": {
            "file_path": {"type": "string", "description": "Optional target file path"},
        },
    }
    assert "diagnostics" in by_name["ide_get_diagnostics"]["description"]

    assert by_name["ide_get_open_files"]["inputSchema"] == {
        "type": "object",
        "properties": {},
    }
    assert "open" in by_name["ide_get_open_files"]["description"]

    assert by_name["ide_open_file"]["inputSchema"] == {
        "type": "object",
        "properties": {
            "file_path": {"type": "string"},
            "line": {"type": "integer"},
            "column": {"type": "integer"},
        },
        "required": ["file_path"],
    }

    assert by_name["ide_apply_diff"]["inputSchema"] == {
        "type": "object",
        "properties": {
            "file_path": {"type": "string"},
            "diff_content": {"type": "string"},
        },
        "required": ["file_path", "diff_content"],
    }


def test_web_and_workspace_schemas_define_exact_properties_enums_and_required_fields() -> None:
    by_name = {tool["name"]: tool for tool in MCPToolRegistry.get_tool_definitions()}

    assert by_name["web_search"]["inputSchema"] == {
        "type": "object",
        "properties": {
            "query": {"type": "string"},
            "max_results": {"type": "integer"},
            "category": {"type": "string"},
            "time_range": {"type": "string", "enum": ["day", "week", "month", "year"]},
        },
        "required": ["query"],
    }
    assert "web_fetch" in by_name["web_search"]["description"]

    assert by_name["web_fetch"]["inputSchema"] == {
        "type": "object",
        "properties": {
            "url": {"type": "string"},
            "max_chars": {"type": "integer"},
        },
        "required": ["url"],
    }
    assert "error" in by_name["web_fetch"]["description"]

    assert by_name["workspace_search_code"]["inputSchema"] == {
        "type": "object",
        "properties": {
            "query": {"type": "string"},
            "top_k": {"type": "integer"},
        },
        "required": ["query"],
    }
    assert "ragon-code" in by_name["workspace_search_code"]["description"]


def test_tools_list_endpoint_returns_registry_definitions_verbatim() -> None:
    response = MCPServer().handle_request({"jsonrpc": "2.0", "id": 11, "method": "tools/list"})
    assert response == {
        "jsonrpc": "2.0",
        "id": 11,
        "result": {"tools": MCPToolRegistry.get_tool_definitions()},
    }
    registered_names = {tool["name"] for tool in response["result"]["tools"]}
    assert registered_names >= mcp_module.IDE_TOOLS


def test_registered_ide_tools_dispatch_to_shared_ide_state(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    state = IDEState()
    state.diagnostics = [
        {"file": "src/a.py", "message": "unused import"},
        {"file": "src/b.py", "message": "type mismatch"},
    ]
    state.open_files = ["src/a.py", "src/b.py"]
    monkeypatch.setattr(mcp_module, "global_ide_state", state)
    server = MCPServer()

    initial_editor = _call_tool(server, "ide_get_active_editor", {}, req_id=1)
    assert initial_editor["active_file"] == "No active file"

    opened = _call_tool(
        server,
        "ide_open_file",
        {"file_path": "src/a.py", "line": 14, "column": 6},
        req_id=2,
    )
    assert opened == {"status": "success", "message": "Opened src/a.py at line 14:6"}
    assert (state.active_file, state.cursor_line, state.cursor_column) == ("src/a.py", 14, 6)

    updated_editor = _call_tool(server, "ide_get_active_editor", {}, req_id=3)
    assert updated_editor["active_file"] == "src/a.py"
    assert (updated_editor["line"], updated_editor["column"]) == (14, 6)

    assert _call_tool(server, "ide_get_diagnostics", {"file_path": "src/b.py"}, req_id=4) == [
        {"file": "src/b.py", "message": "type mismatch"}
    ]
    assert len(_call_tool(server, "ide_get_diagnostics", {}, req_id=5)) == 2
    assert _call_tool(server, "ide_get_open_files", {}, req_id=6) == {
        "open_files": ["src/a.py", "src/b.py"]
    }

    diff_outcome = _call_tool(
        server,
        "ide_apply_diff",
        {"file_path": "src/a.py", "diff_content": "-old\n+new"},
        req_id=7,
    )
    assert diff_outcome["status"] == "not_applied"
    assert "src/a.py is unchanged" in diff_outcome["message"]


def test_registered_worker_tools_dispatch_with_schema_parameters(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    search_mock = MagicMock(return_value={"results": [{"title": "Doc"}]})
    fetch_mock = MagicMock(return_value={"text": "Page body"})
    code_mock = MagicMock(return_value=[{"rel_path": "pkg/mod.py", "line": 9}])
    monkeypatch.setattr(WebTools, "search", search_mock)
    monkeypatch.setattr(WebTools, "fetch", fetch_mock)
    monkeypatch.setattr(CodeIndexSearch, "search", code_mock)
    server = MCPServer()

    dispatched: set[str] = set(mcp_module.IDE_TOOLS)

    search_out = _call_tool(
        server,
        "web_search",
        {"query": "mcp spec", "max_results": 4, "category": "it", "time_range": "month"},
        req_id=8,
    )
    assert search_out == {"results": [{"title": "Doc"}]}
    search_mock.assert_called_once_with("mcp spec", 4, "it", "auto", "month")
    dispatched.add("web_search")

    fetch_out = _call_tool(
        server,
        "web_fetch",
        {"url": "https://example.invalid/doc", "max_chars": 4096},
        req_id=9,
    )
    assert fetch_out == {"text": "Page body"}
    fetch_mock.assert_called_once_with("https://example.invalid/doc", 4096)
    dispatched.add("web_fetch")

    code_out = _call_tool(
        server,
        "workspace_search_code",
        {"query": "MCPToolRegistry", "top_k": 3},
        req_id=10,
    )
    assert code_out == [{"rel_path": "pkg/mod.py", "line": 9}]
    code_mock.assert_called_once_with("MCPToolRegistry", top_k=3)
    dispatched.add("workspace_search_code")

    assert dispatched == {tool["name"] for tool in MCPToolRegistry.get_tool_definitions()}


def test_unknown_or_missing_tool_returns_unimplemented_error_payload() -> None:
    server = MCPServer()
    registered = {tool["name"] for tool in MCPToolRegistry.get_tool_definitions()}
    assert "nonexistent_tool" not in registered

    assert server.execute_tool("nonexistent_tool", {}) == {
        "error": "Tool 'nonexistent_tool' not implemented"
    }
    assert _call_tool(server, "nonexistent_tool", {"x": 1}, req_id=99) == {
        "error": "Tool 'nonexistent_tool' not implemented"
    }

    missing_name_resp = server.handle_request(
        {"jsonrpc": "2.0", "id": 100, "method": "tools/call", "params": {}}
    )
    assert missing_name_resp["id"] == 100
    assert json.loads(missing_name_resp["result"]["content"][0]["text"]) == {
        "error": "Tool '' not implemented"
    }
