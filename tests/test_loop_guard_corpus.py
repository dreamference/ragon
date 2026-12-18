"""Tests for `scripts/loop_guard_corpus.py` (record loading, filtering, deduplication, summary)."""

import hashlib
import importlib.util
import io
import json
import sys
from pathlib import Path
from types import ModuleType

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "loop_guard_corpus.py"


def load_module() -> ModuleType:
    """Load `scripts/loop_guard_corpus.py` as a module from its path."""
    spec = importlib.util.spec_from_file_location("loop_guard_corpus", SCRIPT)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


CORPUS = load_module()


def sha1_hex(text: str) -> str:
    """Return the UTF-8 SHA-1 digest used by `write_corpus`."""
    return hashlib.sha1(text.encode("utf-8", "replace")).hexdigest()


def test_joined_concatenates_dict_text_entries_and_ignores_other_values() -> None:
    parts = [
        {"text": "alpha "},
        {"other": "ignored"},
        "raw-string",
        None,
        42,
        {"text": "beta"},
    ]
    assert CORPUS.joined(parts) == "alpha beta"
    assert CORPUS.joined([]) == ""
    assert CORPUS.joined(None) == ""
    assert CORPUS.joined("not-a-list") == ""
    assert CORPUS.joined({"text": "mapping"}) == ""


def test_rollout_texts_parses_response_items_and_skips_noise(tmp_path: Path) -> None:
    rollout = tmp_path / "rollout.jsonl"
    lines = [
        "plain log line without marker",
        json.dumps(
            {
                "type": "session_meta",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{"text": "skipped"}],
                },
            }
        ),
        '{"type": "response_item", "payload": broken-json}',
        json.dumps({"type": "response_item", "payload": None}),
        json.dumps({"type": "response_item"}),
        json.dumps(
            {
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"text": "user message skipped"}],
                },
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{"text": "assistant "}, {"note": "x"}, {"text": "reply"}],
                },
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {"type": "message", "role": "assistant"},
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {
                    "type": "reasoning",
                    "content": [{"text": "chain "}, {"text": "of thought"}],
                },
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {"type": "function_call", "arguments": '{"cmd":"pytest -q"}'},
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {"type": "function_call", "arguments": None},
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {"type": "custom_tool_call", "input": "*** Begin Patch"},
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {"type": "custom_tool_call"},
            }
        ),
        json.dumps(
            {
                "type": "response_item",
                "payload": {"type": "function_call_output", "output": "ignored"},
            }
        ),
    ]
    rollout.write_text("\n".join(lines) + "\n", encoding="utf-8")

    assert list(CORPUS.rollout_texts(rollout)) == [
        ("message", "assistant reply"),
        ("message", ""),
        ("reasoning", "chain of thought"),
        ("tool_input", '{"cmd":"pytest -q"}'),
        ("tool_input", ""),
        ("tool_input", "*** Begin Patch"),
        ("tool_input", ""),
    ]


def test_exec_log_texts_parses_completed_items_and_skips_invalid_lines(tmp_path: Path) -> None:
    exec_log = tmp_path / "exec.jsonl"
    lines = [
        "",
        "non-json banner line",
        '  {"type": "item.completed", "item": {"type": "agent_message", "text": "indented"}}',
        '{"type": "item.completed", "item": broken-json}',
        json.dumps({"type": "item.started", "item": {"type": "agent_message", "text": "early"}}),
        json.dumps({"type": "item.completed", "item": None}),
        json.dumps({"type": "item.completed"}),
        json.dumps({"type": "item.completed", "item": {"type": "file_change", "text": "skip"}}),
        json.dumps(
            {
                "type": "item.completed",
                "item": {"type": "agent_message", "text": "final summary"},
            }
        ),
        json.dumps(
            {
                "type": "item.completed",
                "item": {"type": "command_execution", "command": "pytest -q tests/"},
            }
        ),
        json.dumps(
            {
                "type": "item.completed",
                "item": {"type": "command_execution", "command": None},
            }
        ),
        json.dumps(
            {
                "type": "item.completed",
                "item": {"type": "reasoning", "text": "checking edge cases"},
            }
        ),
        json.dumps(
            {
                "type": "item.completed",
                "item": {"type": "reasoning"},
            }
        ),
    ]
    exec_log.write_text("\n".join(lines) + "\n", encoding="utf-8")

    assert list(CORPUS.exec_log_texts(exec_log)) == [
        ("message", "final summary"),
        ("command", "pytest -q tests/"),
        ("command", ""),
        ("reasoning", "checking edge cases"),
        ("reasoning", ""),
    ]


def test_readers_replace_invalid_utf8_bytes(tmp_path: Path) -> None:
    rollout = tmp_path / "bad_utf8_rollout.jsonl"
    rollout.write_bytes(
        b'{"type": "response_item", "payload": {"type": "reasoning", '
        b'"content": [{"text": "prefix-\xff-suffix"}]}}\n'
    )
    exec_log = tmp_path / "bad_utf8_exec.jsonl"
    exec_log.write_bytes(
        b'{"type": "item.completed", "item": {"type": "agent_message", "text": "msg-\xfe-end"}}\n'
    )

    assert list(CORPUS.rollout_texts(rollout)) == [("reasoning", "prefix-\ufffd-suffix")]
    assert list(CORPUS.exec_log_texts(exec_log)) == [("message", "msg-\ufffd-end")]


def test_write_corpus_filters_short_texts_and_deduplicates_across_sources(tmp_path: Path) -> None:
    short_text = "s" * (CORPUS.MIN_LENGTH - 1)
    exact_min_text = "m" * CORPUS.MIN_LENGTH
    shared_text = "d" * (CORPUS.MIN_LENGTH + 5)
    distinct_exec_text = "e" * (CORPUS.MIN_LENGTH + 12)

    source_one = tmp_path / "source_one.jsonl"
    source_two = tmp_path / "source_two.jsonl"
    records_by_path = {
        source_one: [
            ("message", short_text),
            ("message", exact_min_text),
            ("tool_input", shared_text),
            ("tool_input", shared_text),
        ],
        source_two: [
            ("reasoning", shared_text),
            ("command", distinct_exec_text),
        ],
    }

    def fake_reader(path: Path):
        yield from records_by_path[path]

    out_file = tmp_path / "corpus.jsonl"
    with out_file.open("w", encoding="utf-8") as handle:
        seen = CORPUS.write_corpus(
            handle,
            [(source_one, fake_reader), (source_two, fake_reader)],
        )

    assert seen == {
        sha1_hex(exact_min_text),
        sha1_hex(shared_text),
        sha1_hex(distinct_exec_text),
    }
    written = [json.loads(line) for line in out_file.read_text(encoding="utf-8").splitlines()]
    assert written == [
        {"source": str(source_one), "kind": "message", "text": exact_min_text},
        {"source": str(source_one), "kind": "tool_input", "text": shared_text},
        {"source": str(source_two), "kind": "command", "text": distinct_exec_text},
    ]

    empty_buffer = io.StringIO()
    assert CORPUS.write_corpus(empty_buffer, []) == set()
    assert empty_buffer.getvalue() == ""


def test_main_discovers_all_sources_writes_corpus_and_prints_summary(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    home = tmp_path / "workspace_home"
    session_dir = home / ".ragon" / "sessions" / "2026"
    scratch_dir = (
        home
        / CORPUS.SWE_BENCH_RUNS
        / "run-01"
        / "scratch"
        / "instance-01"
        / "codex-home"
        / "sessions"
        / "sub"
    )
    logs_dir = home / CORPUS.SWE_BENCH_RUNS / "run-01" / "logs"
    session_dir.mkdir(parents=True)
    scratch_dir.mkdir(parents=True)
    logs_dir.mkdir(parents=True)

    session_msg = "assistant session message with at least forty characters"
    scratch_tool = '{"command": "pytest -q tests/test_sample_module.py"}'
    exec_cmd = "python -m pytest -q tests/test_sample_module.py --maxfail=1"

    session_a = session_dir / "a_rollout.jsonl"
    session_a.write_text(
        "\n".join(
            [
                json.dumps(
                    {
                        "type": "response_item",
                        "payload": {
                            "type": "message",
                            "role": "assistant",
                            "content": [{"text": session_msg}],
                        },
                    }
                ),
                json.dumps(
                    {
                        "type": "response_item",
                        "payload": {
                            "type": "reasoning",
                            "content": [{"text": "too short"}],
                        },
                    }
                ),
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    session_b = session_dir / "b_short_only.jsonl"
    session_b.write_text(
        json.dumps(
            {
                "type": "response_item",
                "payload": {
                    "type": "reasoning",
                    "content": [{"text": "short text under minimum"}],
                },
            }
        )
        + "\n",
        encoding="utf-8",
    )

    scratch_rollout = scratch_dir / "rollout.jsonl"
    scratch_rollout.write_text(
        "\n".join(
            [
                json.dumps(
                    {
                        "type": "response_item",
                        "payload": {"type": "function_call", "arguments": scratch_tool},
                    }
                ),
                json.dumps(
                    {
                        "type": "response_item",
                        "payload": {
                            "type": "message",
                            "role": "assistant",
                            "content": [{"text": session_msg}],
                        },
                    }
                ),
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    exec_log = logs_dir / "instance-01.jsonl"
    exec_log.write_text(
        "\n".join(
            [
                json.dumps(
                    {
                        "type": "item.completed",
                        "item": {"type": "command_execution", "command": exec_cmd},
                    }
                ),
                json.dumps(
                    {
                        "type": "item.completed",
                        "item": {"type": "agent_message", "text": scratch_tool},
                    }
                ),
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    output_path = tmp_path / "out_corpus.jsonl"
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setattr(Path, "home", lambda: home)
    monkeypatch.setattr(sys, "argv", ["loop_guard_corpus.py", str(output_path)])

    assert CORPUS.main() == 0
    assert capsys.readouterr().out == "3 texts from 4 files\n"

    records = [json.loads(line) for line in output_path.read_text(encoding="utf-8").splitlines()]
    assert records == [
        {"source": str(session_a), "kind": "message", "text": session_msg},
        {"source": str(scratch_rollout), "kind": "tool_input", "text": scratch_tool},
        {"source": str(exec_log), "kind": "command", "text": exec_cmd},
    ]


def test_main_handles_missing_source_directories_and_cli_errors(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    empty_home = tmp_path / "empty_home"
    empty_home.mkdir()
    output_path = tmp_path / "empty.jsonl"

    monkeypatch.setenv("HOME", str(empty_home))
    monkeypatch.setattr(Path, "home", lambda: empty_home)
    monkeypatch.setattr(sys, "argv", ["loop_guard_corpus.py", str(output_path)])

    assert CORPUS.main() == 0
    assert capsys.readouterr().out == "0 texts from 0 files\n"
    assert output_path.read_text(encoding="utf-8") == ""

    monkeypatch.setattr(sys, "argv", ["loop_guard_corpus.py"])
    with pytest.raises(SystemExit) as exc_info:
        CORPUS.main()
    assert exc_info.value.code == 2
    capsys.readouterr()
