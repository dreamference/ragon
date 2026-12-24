"""The tool types the Messages API defines for tools the client runs (RAGON_CLAUDE_API §5.2).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
with `model_gate_claude.py`. A client names such a tool by its versioned `type` and sends no
schema; here each gets a description and the input schema the public API reference gives, so the
model can call it and the client runs it as it would for the vendor's own models.
"""

from typing import Any, Final

BASH: Final[str] = "bash"
EDITOR: Final[str] = "str_replace_editor"
EDIT_TOOL: Final[str] = "str_replace_based_edit_tool"
MEMORY: Final[str] = "memory"
WAIT: Final[str] = "wait"
UNDO: Final[str] = "undo_edit"
MOST_WAIT: Final[str] = "max_wait_seconds"

# Each type's tool name, which the client must give.
NAMES: Final[dict[str, str]] = {
    "bash_20241022": BASH,
    "bash_20250124": BASH,
    "text_editor_20241022": EDITOR,
    "text_editor_20250124": EDITOR,
    "text_editor_20250429": EDIT_TOOL,
    "text_editor_20250728": EDIT_TOOL,
    "memory_20250818": MEMORY,
    "wait_20261101": WAIT,
}
EDITS: Final[tuple[str, ...]] = ("view", "create", "str_replace", "insert")
MEMORY_COMMANDS: Final[tuple[str, ...]] = (*EDITS, "delete", "rename")

BASH_TEXT: Final[str] = (
    "Run a command in a persistent bash session and read its output. The working directory and "
    "the environment last from one call to the next. Set `restart` to true, without a command, to "
    "start the session afresh."
)
FILE_TEXT: Final[str] = (
    "`view` shows a file with line numbers, or lists a directory; `view_range` limits a file to "
    "those lines, and -1 as its end means the end of the file. `create` writes `file_text` to "
    "`path`. `str_replace` replaces `old_str`, which must match exactly one place in the file, by "
    "`new_str`. `insert` puts `insert_text` after line `insert_line`; 0 is the start of the file."
)
EDITOR_TEXT: Final[str] = f"View and edit text files. {FILE_TEXT}"
UNDO_TEXT: Final[str] = " `undo_edit` takes back the last edit of the file at `path`."
MEMORY_TEXT: Final[str] = (
    "Keep notes in files under /memories, which last from one conversation to the next. View "
    f"/memories before starting a task. {FILE_TEXT} `delete` removes a file or a directory. "
    "`rename` moves `old_path` to `new_path`."
)
WAIT_TEXT: Final[str] = (
    "Wait for a tool call that is still running. Call this when there is nothing else to do until "
    "its result arrives. `timeout_seconds` is the longest to wait."
)

STRING: Final[dict[str, Any]] = {"type": "string"}
INTEGER: Final[dict[str, Any]] = {"type": "integer"}
LINE: Final[dict[str, Any]] = {"type": "integer", "minimum": 0}
RANGE: Final[dict[str, Any]] = {
    "type": "array",
    "items": INTEGER,
    "minItems": 2,
    "maxItems": 2,
}
FILE_FIELDS: Final[dict[str, Any]] = {
    "path": STRING,
    "file_text": STRING,
    "old_str": STRING,
    "new_str": STRING,
    "insert_line": LINE,
    "insert_text": STRING,
    "view_range": RANGE,
}


class ModelGateClaudeTools:
    """The vendor-defined client tools as plain function definitions."""

    @classmethod
    def name(cls, kind: object) -> str | None:
        """The name a client tool of this type has; None for a type that is none of them."""
        return NAMES.get(kind) if isinstance(kind, str) else None

    @classmethod
    def definition(cls, tool: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        """The description and the input schema of a client tool.

        Args:
            tool: The request's tool, its `type` one that `name` knows.
        """
        kind = tool["type"]
        name = NAMES[kind]
        if name == BASH:
            fields = {"command": STRING, "restart": {"type": "boolean"}}
            return BASH_TEXT, cls.schema(fields, ())
        if name == WAIT:
            most = tool.get(MOST_WAIT)
            limit = f" It may be at most {most}." if type(most) is int else ""
            fields = {"timeout_seconds": {"type": "integer", "minimum": 1}}
            return WAIT_TEXT + limit, cls.schema(fields, ())
        if name == MEMORY:
            paths = {"old_path": STRING, "new_path": STRING}
            fields = {"command": cls.commands(MEMORY_COMMANDS), **FILE_FIELDS, **paths}
            # `rename` has no `path`.
            return MEMORY_TEXT, cls.schema(fields, ("command",))
        undo = name == EDITOR
        commands = (*EDITS, UNDO) if undo else EDITS
        fields = {"command": cls.commands(commands), **FILE_FIELDS}
        text = EDITOR_TEXT + (UNDO_TEXT if undo else "")
        return text, cls.schema(fields, ("command", "path"))

    @classmethod
    def commands(cls, names: tuple[str, ...]) -> dict[str, Any]:
        """The schema of the field that says what to do."""
        return {"type": "string", "enum": list(names)}

    @classmethod
    def schema(cls, fields: dict[str, Any], required: tuple[str, ...]) -> dict[str, Any]:
        """An object of these fields, the required ones named."""
        return {
            "type": "object",
            "properties": fields,
            "required": list(required),
            "additionalProperties": False,
        }
