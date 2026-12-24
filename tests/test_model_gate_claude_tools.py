"""Tools on the Messages route (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §5.1 to §5.3, row CA3)."""

import csv
import re
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from test_model_gate_claude import NEW, Gate

from dreamference.vllm_server.model_gate_claude_tools import NAMES

TABLE = Path(__file__).parent / "fixtures" / "gate_ca0" / "cases.tsv"
SCHEMA = {
    "type": "object",
    "properties": {"city": {"type": "string"}},
    "required": ["city"],
    "additionalProperties": False,
}
WEATHER = {"name": "weather", "description": "The weather.", "input_schema": SCHEMA}


@pytest.fixture
def gate(tmp_path):
    running = Gate(tmp_path / "gate")
    yield running
    running.stop()


@pytest.mark.parametrize("kind", sorted(NAMES))
def test_a_client_tool_type_becomes_a_function_of_its_name(gate, kind):
    chat, compat = gate.sent(tools=[{"type": kind, "name": NAMES[kind]}])
    (tool,) = chat["tools"]
    assert tool["function"]["name"] == NAMES[kind]
    assert tool["function"]["description"]
    schema = tool["function"]["parameters"]
    assert schema["type"] == "object" and schema["additionalProperties"] is False
    assert set(schema["required"]) <= set(schema["properties"])
    assert compat == f"mapped={kind}"
    assert chat["tool_choice"] == "auto"
    wrong = gate.refused(tools=[{"type": kind, "name": "other"}])
    assert f"tools.0.{kind}.name" in wrong


def test_the_schemas_are_the_references(gate):
    def commands(kind):
        chat, _ = gate.sent(tools=[{"type": kind, "name": NAMES[kind]}])
        schema = chat["tools"][0]["function"]["parameters"]
        return schema["properties"]["command"].get("enum"), set(schema["properties"])

    edits = ["view", "create", "str_replace", "insert"]
    fields = {
        "command",
        "path",
        "file_text",
        "old_str",
        "new_str",
        "insert_line",
        "insert_text",
        "view_range",
    }
    assert commands("text_editor_20250124") == ([*edits, "undo_edit"], fields)
    assert commands("text_editor_20250429") == commands("text_editor_20250728") == (edits, fields)
    assert commands("memory_20250818") == (
        [*edits, "delete", "rename"],
        fields | {"old_path", "new_path"},
    )
    assert commands("bash_20250124") == (None, {"command", "restart"})


def test_every_client_tool_type_of_the_case_table_is_known(gate):
    with TABLE.open(encoding="utf-8", newline="") as table:
        rows = list(csv.reader(table, delimiter="\t", quoting=csv.QUOTE_NONE))
    pattern = re.compile(r"tools\.<(?:Beta)?(ToolBash|ToolTextEditor|MemoryTool|WaitTool)(\d{8})>")
    words = {
        "ToolBash": "bash",
        "ToolTextEditor": "text_editor",
        "MemoryTool": "memory",
        "WaitTool": "wait",
    }
    found = {m for row in rows if row[0] == "claude" for m in pattern.findall(row[2])}
    assert {f"{words[tool]}_{date}" for tool, date in found} == set(NAMES)


def test_the_longest_wait_is_told_to_the_model(gate):
    chat, _ = gate.sent(tools=[{"type": "wait_20261101", "name": "wait", "max_wait_seconds": 90}])
    assert "at most 90" in chat["tools"][0]["function"]["description"]


def test_a_tool_fields_without_effect_are_named(gate):
    idle = {
        "allowed_callers": ["direct"],
        "cache_control": {"type": "ephemeral"},
        "defer_loading": True,
        "eager_input_streaming": True,
    }
    chat, compat = gate.sent(tools=[{**WEATHER, "strict": True, **idle}])
    assert chat["tools"] == [
        {
            "type": "function",
            "function": {
                "name": "weather",
                "description": "The weather.",
                "parameters": SCHEMA,
                "strict": True,
            },
        }
    ]
    assert set(compat.removeprefix("ignored=").split(",")) == set(idle)


def test_input_examples_are_shown_to_the_model(gate):
    chat, compat = gate.sent(tools=[{**WEATHER, "input_examples": [{"city": "Tromsø"}]}])
    described = chat["tools"][0]["function"]["description"]
    assert described == 'The weather.\n\nExamples of its input:\n{"city": "Tromsø"}'
    assert compat == "mapped=input_examples"


@pytest.mark.parametrize(
    ("choice", "asked", "parallel"),
    [
        (None, "auto", True),
        ({"type": "auto"}, "auto", True),
        ({"type": "any"}, "required", True),
        ({"type": "any", "disable_parallel_tool_use": True}, "required", False),
        ({"type": "none"}, "none", True),
        (
            {"type": "tool", "name": "bash"},
            {"type": "function", "function": {"name": "bash"}},
            True,
        ),
    ],
)
def test_the_choice_reaches_the_engine(gate, choice, asked, parallel):
    tools = [WEATHER, {"type": "bash_20250124", "name": "bash"}]
    fields = {"tool_choice": choice} if choice else {}
    chat, _ = gate.sent(NEW, tools=tools, **fields)
    assert (chat["tool_choice"], chat["parallel_tool_calls"]) == (asked, parallel)
    assert [tool["function"]["name"] for tool in chat["tools"]] == ["weather", "bash"]


def test_a_type_the_node_lacks_is_left_out_and_named(gate):
    chat, compat = gate.sent(tools=[WEATHER, {"type": "computer_toolset_20260801"}])
    assert len(chat["tools"]) == 1 and compat == "ignored=computer_toolset_20260801"


def test_two_tools_of_one_name_are_refused(gate):
    own = {**WEATHER, "name": "bash"}
    said = gate.refused(tools=[own, {"type": "bash_20250124", "name": "bash"}])
    assert said == "tools: Tool names must be unique."
