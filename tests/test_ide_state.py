"""Tests for the MCP server IDE state store and its editor selection model."""

from dreamference.mcp_server.ide_state import IDEState


def test_fresh_ide_state_defaults() -> None:
    state = IDEState()

    assert state.active_file is None
    assert state.cursor_line == 1
    assert state.cursor_column == 1
    assert state.selection_text == ""
    assert state.open_files == []
    assert state.diagnostics == []


def test_set_active_editor_updates_all_properties() -> None:
    state = IDEState()

    state.set_active_editor("/repo/app.py", line=42, col=7, selection="x = 1")

    assert state.active_file == "/repo/app.py"
    assert state.cursor_line == 42
    assert state.cursor_column == 7
    assert state.selection_text == "x = 1"
    assert state.open_files == ["/repo/app.py"]


def test_set_active_editor_appends_new_paths_once() -> None:
    state = IDEState()

    state.set_active_editor("/repo/a.py")
    state.set_active_editor("/repo/b.py", line=2)
    state.set_active_editor("/repo/a.py", line=3, col=4)

    assert state.open_files == ["/repo/a.py", "/repo/b.py"]
    assert state.active_file == "/repo/a.py"
    assert state.cursor_line == 3
    assert state.cursor_column == 4
