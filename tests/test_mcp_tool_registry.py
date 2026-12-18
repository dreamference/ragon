"""Tests for the MCP tool registry's schemas and their dispatch through the server."""

import json

from dreamference.mcp_server import MCPServer
from dreamference.mcp_server import mcp_server as mcp_module
from dreamference.mcp_server.mcp_tool_registry import MCPToolRegistry

TOOLS = MCPToolRegistry.get_tool_definitions()
NAMES = [tool["name"] for tool in TOOLS]


def test_every_tool_schema_is_complete_and_unique():
    assert len(NAMES) == len(set(NAMES)) == 8
    for tool in TOOLS:
        assert tool["description"]
        assert tool["inputSchema"]["type"] == "object"
        assert tool["inputSchema"]["properties"] is not None


def test_required_parameters_match_their_schemas():
    schemas = {tool["name"]: tool["inputSchema"] for tool in TOOLS}
    assert set(schemas["ide_open_file"]["required"]) == {"file_path"}
    assert set(schemas["ide_apply_diff"]["required"]) == {"file_path", "diff_content"}
    assert schemas["web_search"]["required"] == ["query"]
    assert schemas["web_fetch"]["required"] == ["url"]
    assert schemas["workspace_search_code"]["required"] == ["query"]
    assert schemas["web_search"]["properties"]["time_range"]["enum"] == [
        "day",
        "week",
        "month",
        "year",
    ]
    assert "required" not in schemas["ide_get_active_editor"]


def test_tools_list_serves_the_registry_schemas():
    response = MCPServer().handle_request({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    assert response["result"]["tools"] == TOOLS


def _call(name, arguments, state=None, request_id=2):
    request = {
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    }
    if state is not None:
        mcp_module.global_ide_state = state
    try:
        return MCPServer().handle_request(request)
    finally:
        mcp_module.global_ide_state = mcp_module.IDEState()


def test_ide_tools_reach_the_shared_state():
    state = mcp_module.IDEState()
    state.set_active_editor("main.py", 7, 3)
    response = _call("ide_open_file", {"file_path": "main.py", "line": 7, "column": 3}, state)
    outcome = json.loads(response["result"]["content"][0]["text"])
    assert outcome["status"] == "success" and "Opened main.py" in outcome["message"]
    assert state.active_file == "main.py" and state.cursor_line == 7

    state2 = mcp_module.IDEState()
    state2.open_files = ["a.py", "b.py"]
    response = _call("ide_get_open_files", {}, state2)
    assert json.loads(response["result"]["content"][0]["text"])["open_files"] == ["a.py", "b.py"]


def test_apply_diff_reports_that_nothing_was_applied():
    state = mcp_module.IDEState()
    response = _call("ide_apply_diff", {"file_path": "main.py", "diff_content": "x"}, state)
    text = response["result"]["content"][0]["text"]
    assert "not_applied" in text and "unchanged" in text


def test_unknown_tool_and_unknown_method_fail_cleanly():
    response = _call("no_such_tool", {})
    assert "not implemented" in response["result"]["content"][0]["text"]

    response = MCPServer().handle_request({"jsonrpc": "2.0", "id": 3, "method": "nope"})
    assert response["error"]["code"] == -32601
    assert "nope" in response["error"]["message"]
