"""The loop guard's corpus writer: every public helper, branch and summary output."""

import importlib.util
import json
from pathlib import Path

LONG, OTHER, THIRD = "a" * 40, "b" * 40, "c" * 40


def load():
    """Import the script without touching `sys.path`."""
    p = Path(__file__).resolve().parents[1] / "scripts" / "loop_guard_corpus.py"
    spec = importlib.util.spec_from_file_location("loop_guard_corpus", p)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def jsonl(path, records):
    """Write each record as one JSON line."""
    path.write_text("\n".join(json.dumps(record) for record in records) + "\n", encoding="utf-8")


def test_joined(tmp_path):
    module = load()
    assert module.joined([{"text": "hi "}, {"text": "there"}, 7]) == "hi there"
    assert module.joined(None) == ""
    assert module.joined({"text": "no"}) == ""


def test_rollout_texts(tmp_path):
    module = load()
    path = tmp_path / "rollout.jsonl"
    mark = {"type": "response_item"}
    jsonl(
        path,
        [
            mark | {"payload": {"type": "message", "role": "user", "content": []}},
            mark
            | {"payload": {"type": "message", "role": "assistant", "content": [{"text": LONG}]}},
            mark | {"payload": {"type": "reasoning", "content": [{"text": OTHER}]}},
            mark | {"payload": {"type": "function_call", "arguments": LONG}},
            mark | {"payload": {"type": "custom_tool_call", "input": OTHER}},
        ],
    )
    path.write_text(path.read_text(encoding="utf-8") + "not json\n", encoding="utf-8")
    assert list(module.rollout_texts(path)) == [
        ("message", LONG),
        ("reasoning", OTHER),
        ("tool_input", LONG),
        ("tool_input", OTHER),
    ]


def test_exec_log_texts(tmp_path):
    module = load()
    path = tmp_path / "log.jsonl"
    done = {"type": "item.completed"}
    jsonl(
        path,
        [
            done | {"item": {"type": "agent_message", "text": LONG}},
            done | {"item": {"type": "command_execution", "command": OTHER}},
            done | {"item": {"type": "reasoning", "text": THIRD}},
            done | {"item": {"type": "web_search"}},
            {"type": "item.started"} | {"item": {"type": "agent_message", "text": OTHER}},
        ],
    )
    path.write_text("not json\n" + path.read_text(encoding="utf-8"), encoding="utf-8")
    assert list(module.exec_log_texts(path)) == [
        ("message", LONG),
        ("command", OTHER),
        ("reasoning", THIRD),
    ]


def test_write_corpus_dedupes_and_filters(tmp_path):
    module = load()
    source = tmp_path / "s.jsonl"
    jsonl(
        source,
        [
            {
                "type": "response_item",
                "payload": {"type": "message", "role": "assistant", "content": [{"text": LONG}]},
            }
        ],
    )
    out = tmp_path / "corpus.jsonl"
    seen = module.write_corpus(
        out.open("w", encoding="utf-8"),
        [
            (
                source,
                lambda p: [
                    ("message", "short"),
                    ("message", LONG),
                    ("tool_input", LONG),
                    ("message", OTHER),
                ],
            ),
            (source, module.rollout_texts),
        ],
    )
    records = [json.loads(line) for line in out.read_text(encoding="utf-8").splitlines()]
    assert [(r["source"], r["kind"], r["text"]) for r in records] == [
        (str(source), "message", LONG),
        (str(source), "message", OTHER),
    ]
    assert seen and len(seen) == 2


def test_main_lists_sources_and_counts(tmp_path, monkeypatch, capsys):
    module = load()
    home = tmp_path / "home"
    run = home / module.SWE_BENCH_RUNS / "r1"
    mark = {"type": "response_item"}
    rollout = home / ".ragon" / "sessions" / "one.jsonl"
    scratch = run / "scratch" / "s" / "codex-home" / "sessions" / "two.jsonl"
    for path, record in [
        (rollout, mark | {"payload": {"type": "reasoning", "content": [{"text": LONG}]}}),
        (scratch, mark | {"payload": {"type": "function_call", "arguments": OTHER}}),
    ]:
        path.parent.mkdir(parents=True)
        jsonl(path, [record])
    log = run / "logs" / "three.jsonl"
    log.parent.mkdir(parents=True)
    jsonl(log, [{"type": "item.completed", "item": {"type": "agent_message", "text": THIRD}}])
    output = home / "corpus.jsonl"
    monkeypatch.setattr(module.Path, "home", staticmethod(lambda: home))
    monkeypatch.setattr("sys.argv", ["corpus", str(output)])
    assert module.main() == 0
    assert capsys.readouterr().out.strip() == "3 texts from 3 files"
    texts = [json.loads(line)["text"] for line in output.read_text(encoding="utf-8").splitlines()]
    assert sorted(texts) == sorted([LONG, OTHER, THIRD])
