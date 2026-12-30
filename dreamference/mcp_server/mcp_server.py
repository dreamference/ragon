"""Async Stdio Model Context Protocol (MCP) Server.

This module provides the MCPServer class which runs an asynchronous JSON-RPC stdio server loop
enabling Codex, JetBrains, and VS Code companion tools.
"""

import asyncio
import json
import os
import sys
import threading
from typing import IO, TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from dreamference.context_engine import ContextEngine
from dreamference.config.setup_logging import setup_logging
from dreamference.mcp_server.ide_state import IDEState
from dreamference.mcp_server.mcp_tool_registry import MCPToolRegistry

# Global IDE State instance
global_ide_state: Final[IDEState] = IDEState()

# The longest request line read from stdin. asyncio's default is 64 KiB, and a longer line (a diff
# for `ide_apply_diff` easily is one) used to raise out of the loop and end the server.
LINE_LIMIT: Final[int] = 16 * 1024 * 1024
WINDOWS_OS_NAME: Final[str] = "nt"
STDIN_CHUNK_BYTES: Final[int] = 4096


def _pump_stdin_to_reader(
    raw_in: IO[bytes] | IO[str],
    loop: asyncio.AbstractEventLoop,
    reader: asyncio.StreamReader,
) -> None:
    """Feeds chunks from a synchronous Windows stdin pipe into `reader` until EOF."""
    read_chunk = getattr(raw_in, "read1", raw_in.read)
    try:
        while True:
            try:
                chunk = read_chunk(STDIN_CHUNK_BYTES)
            except (OSError, ValueError):
                break
            if not chunk:
                break
            data = (
                chunk.encode("utf-8", errors="surrogateescape") if isinstance(chunk, str) else chunk
            )
            loop.call_soon_threadsafe(reader.feed_data, data)
    finally:
        loop.call_soon_threadsafe(reader.feed_eof)


# The JSON-RPC methods and tool names the server dispatches on.
INITIALIZE: Final[str] = "initialize"
PING: Final[str] = "ping"
TOOLS_LIST: Final[str] = "tools/list"
TOOLS_CALL: Final[str] = "tools/call"
IDE_GET_ACTIVE_EDITOR: Final[str] = "ide_get_active_editor"
IDE_GET_DIAGNOSTICS: Final[str] = "ide_get_diagnostics"
IDE_GET_OPEN_FILES: Final[str] = "ide_get_open_files"
IDE_OPEN_FILE: Final[str] = "ide_open_file"
IDE_APPLY_DIFF: Final[str] = "ide_apply_diff"
WEB_SEARCH: Final[str] = "web_search"
WEB_FETCH: Final[str] = "web_fetch"
WORKSPACE_SEARCH_CODE: Final[str] = "workspace_search_code"

# The tools answered from the shared IDE state, without a worker thread.
IDE_TOOLS: Final[frozenset[str]] = frozenset(
    {
        IDE_GET_ACTIVE_EDITOR,
        IDE_GET_DIAGNOSTICS,
        IDE_GET_OPEN_FILES,
        IDE_OPEN_FILE,
        IDE_APPLY_DIFF,
    }
)
JSON_ID_KEY: Final[str] = "id"


class MCPServer:
    """Model Context Protocol (MCP) Async Stdio Server handling JSON-RPC requests from IDE consumers."""

    def __init__(self):
        """Initializes the server without building a ContextEngine.

        The engine is constructed on first use instead, because importing it pulls in torch: that
        cost 0.71 GB of RSS and ~2s at startup, for a tool (`workspace_search_code`) most sessions
        never call. Codex spawns one of these per session alongside its other MCP servers, and on a
        box already holding a 73 GB model that was enough to blow the MCP startup timeout —
        "MCP startup interrupted. The following servers were not initialized: ..." — taking down
        even Codex's own built-in server with it.
        """
        self._context_engine: ContextEngine | None = None

    @property
    def context_engine(self) -> "ContextEngine":
        """Builds the ContextEngine on first access.

        Returns:
            ContextEngine: The shared engine, created on demand.
        """
        if self._context_engine is None:
            from dreamference.context_engine import ContextEngine

            self._context_engine = ContextEngine()
        return self._context_engine

    async def handle_request_async(self, request: dict[str, Any]) -> dict[str, Any]:
        """Processes incoming JSON-RPC 2.0 requests asynchronously (`initialize`, `tools/list`, `tools/call`).

        Args:
            request (Dict[str, Any]): JSON-RPC request dictionary.

        Returns:
            Dict[str, Any]: JSON-RPC response dictionary.
        """
        method: str | None = request.get("method")
        msg_id: Any = request.get("id")
        params: dict[str, Any] = request.get("params") or {}

        if method == INITIALIZE:
            return {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "dreamference-mcp-server", "version": "0.9.0"},
                },
            }

        if method == PING:
            return {"jsonrpc": "2.0", "id": msg_id, "result": {}}

        if method == TOOLS_LIST:
            return {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {"tools": MCPToolRegistry.get_tool_definitions()},
            }

        if method == TOOLS_CALL:
            tool_name: str = str(params.get("name", ""))
            args: dict[str, Any] = params.get("arguments") or {}
            result_content = await self.execute_tool_async(tool_name, args)
            return {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {
                    "content": [{"type": "text", "text": json.dumps(result_content, indent=2)}]
                },
            }

        return {
            "jsonrpc": "2.0",
            "id": msg_id,
            "error": {"code": -32601, "message": f"Method '{method}' not found"},
        }

    def handle_request(self, request: dict[str, Any]) -> dict[str, Any]:
        """Synchronous wrapper around handle_request_async for backward compatibility."""
        return asyncio.run(self.handle_request_async(request))

    @staticmethod
    def _ide_tool(tool_name: str, args: dict[str, Any]) -> object:
        """Answers one of IDE_TOOLS from the shared IDE state."""
        if tool_name == IDE_GET_ACTIVE_EDITOR:
            return {
                "active_file": global_ide_state.active_file or "No active file",
                "line": global_ide_state.cursor_line,
                "column": global_ide_state.cursor_column,
                "selection": global_ide_state.selection_text,
            }

        if tool_name == IDE_GET_DIAGNOSTICS:
            target_file: str | None = args.get("file_path")
            if target_file:
                return [d for d in global_ide_state.diagnostics if d.get("file") == target_file]
            return global_ide_state.diagnostics

        if tool_name == IDE_GET_OPEN_FILES:
            return {"open_files": global_ide_state.open_files}

        if tool_name == IDE_OPEN_FILE:
            path: str = str(args.get("file_path", ""))
            # No IDE companion opens files: like the diff below, this must not claim it happened.
            return {
                "status": "not_opened",
                "message": f"No IDE companion is connected to open files; {path} was not opened.",
            }

        diff_path: str = str(args.get("file_path", ""))
        # Nothing here writes files, and no IDE companion applies the diff. This used to answer
        # "success", so an agent carried on as though an edit had landed that never did.
        return {
            "status": "not_applied",
            "message": f"No IDE companion is connected to apply diffs; {diff_path} is unchanged. "
            "Edit the file directly.",
        }

    async def execute_tool_async(self, tool_name: str, args: dict[str, Any]) -> object:
        """Executes requested MCP tool asynchronously.

        Args:
            tool_name (str): Tool identifier string.
            args (Dict[str, Any]): Tool arguments dictionary.

        Returns:
            Any: Tool response data structure.
        """
        if tool_name in IDE_TOOLS:
            return self._ide_tool(tool_name, args)

        if tool_name == WEB_SEARCH:
            # requests is blocking, so it goes to a worker thread like the code search below;
            # otherwise a slow site stalls the whole stdio loop and the IDE tools with it.
            from dreamference.mcp_server.web_tools import WebTools

            return await asyncio.to_thread(
                WebTools.search,
                str(args.get("query", "")),
                int(args.get("max_results", 8)),
                str(args.get("category") or "general"),
                "auto",
                str(args.get("time_range") or ""),
            )

        if tool_name == WEB_FETCH:
            from dreamference.mcp_server.web_tools import WebTools

            return await asyncio.to_thread(
                WebTools.fetch, str(args.get("url", "")), int(args.get("max_chars", 20000))
            )

        if tool_name == WORKSPACE_SEARCH_CODE:
            query: str = str(args.get("query", ""))
            top_k: int = int(args.get("top_k", 5))

            # The code index router answers when it is installed and this workspace is indexed
            # (milliseconds, no model); otherwise the context engine does, as before. Both block,
            # so both run in the thread pool.
            def _do_search() -> list[dict[str, Any]]:
                from dreamference.mcp_server.code_index_search import CodeIndexSearch

                indexed = CodeIndexSearch.search(query, top_k=top_k)
                if indexed is not None:
                    return indexed
                self.context_engine.index_workspace()
                return self.context_engine.search_code(query, top_k=top_k)

            try:
                return await asyncio.to_thread(_do_search)
            except PermissionError as error:
                return {"error": str(error)}

        return {"error": f"Tool '{tool_name}' not implemented"}

    def execute_tool(self, tool_name: str, args: dict[str, Any]) -> object:
        """Synchronous wrapper around execute_tool_async."""
        return asyncio.run(self.execute_tool_async(tool_name, args))

    @staticmethod
    async def _connect_stdin_reader(loop: asyncio.AbstractEventLoop) -> asyncio.StreamReader:
        """Attaches an async `StreamReader` to `sys.stdin` across POSIX and Windows pipes."""
        reader = asyncio.StreamReader(limit=LINE_LIMIT)
        if os.name == WINDOWS_OS_NAME:
            raw_in = getattr(sys.stdin, "buffer", sys.stdin)
            threading.Thread(
                target=_pump_stdin_to_reader,
                args=(raw_in, loop, reader),
                name="mcp-stdin-reader",
                daemon=True,
            ).start()
            return reader
        protocol = asyncio.StreamReaderProtocol(reader)
        await loop.connect_read_pipe(lambda: protocol, sys.stdin)
        return reader

    async def run_stdio_async(self) -> None:
        """Runs non-blocking JSON-RPC stdio event loop reading stdin and writing responses to stdout."""
        loop = asyncio.get_running_loop()
        reader = await self._connect_stdin_reader(loop)

        while True:
            try:
                line_bytes = await reader.readline()
            except ValueError:
                # Longer than LINE_LIMIT: the reader has dropped what it held of it.
                self._write(
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {"code": -32700, "message": "Parse error: line too long"},
                    }
                )
                continue
            if not line_bytes:
                break
            try:
                # Inside the `try`: a line that is not UTF-8 used to raise out of the loop and end the server.
                line = line_bytes.decode("utf-8").strip()
                if not line:
                    continue
                req: dict[str, Any] = json.loads(line)
            except ValueError as e:
                self._write(
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {"code": -32700, "message": f"Parse error: {e}"},
                    }
                )
                continue
            # A notification (no id) must never be answered: `notifications/initialized` used to
            # get a -32601 error back, which strict clients treat as a protocol violation.
            is_notification = isinstance(req, dict) and JSON_ID_KEY not in req
            try:
                resp = await self.handle_request_async(req)
            except Exception as e:  # noqa: BLE001 - any failure is answered as an internal error carrying the request's id
                # Carries the request's id: a failing tool used to be reported as a parse error
                # with no id, so the client waited for an answer that never came.
                resp = {
                    "jsonrpc": "2.0",
                    "id": req.get("id") if isinstance(req, dict) else None,
                    "error": {"code": -32603, "message": f"Internal error: {e}"},
                }
            if not is_notification:
                self._write(resp)

    @staticmethod
    def _write(message: dict[str, Any]) -> None:
        """Writes one JSON-RPC message to stdout as a single line."""
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()

    def run_stdio(self) -> None:
        """Synchronous entrypoint launching run_stdio_async."""
        asyncio.run(self.run_stdio_async())


def main() -> None:
    """Main CLI entrypoint for `ragon-admin mcp` command."""
    setup_logging("mcp")
    server = MCPServer()
    server.run_stdio()
