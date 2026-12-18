"""Unit tests for the SWE-bench hook set registration and outcome summary."""

import hashlib
import json
from pathlib import Path
from unittest import mock

import pytest

from dreamference.swe_bench import swe_bench_hooks
from dreamference.swe_bench.swe_bench_hooks import SweBenchHooks

CONFIG_PATH = "/home/node-a/.codex/config.toml"
DIRECTORY = "/work/example.invalid/issue-gate"


def test_hook_hash_is_canonical_and_matcher_sensitive() -> None:
    identity = {
        "event_name": "stop",
        "hooks": [{"async": False, "command": "x", "timeout": 5, "type": "command"}],
    }
    text = json.dumps(identity, separators=(",", ":"), sort_keys=True)
    expected = "sha256:" + hashlib.sha256(text.encode()).hexdigest()
    assert SweBenchHooks.hook_hash("stop", "x", 5) == expected
    assert SweBenchHooks.hook_hash("stop", "x", 5, "Bash") != expected
    assert SweBenchHooks.hook_hash("stop", "x", 5, "") == expected


def test_config_text_has_a_group_and_trust_entry_per_event() -> None:
    text = SweBenchHooks.config_text(CONFIG_PATH, DIRECTORY)
    for table, label, event in swe_bench_hooks.EVENTS:
        assert f"[[hooks.{table}]]" in text
        assert f"{CONFIG_PATH}:{label}:0:0" in text
        command = swe_bench_hooks.HOOK_COMMAND.format(event=event, directory=DIRECTORY)
        assert SweBenchHooks.hook_hash(label, command, swe_bench_hooks.HOOK_TIMEOUT_S) in text
    assert text.count("trusted_hash") == len(swe_bench_hooks.EVENTS)


def test_register_creates_and_keeps_existing_config(tmp_path: Path) -> None:
    SweBenchHooks.register(tmp_path, "/c", DIRECTORY)
    assert "[[hooks.Stop]]" in (tmp_path / "config.toml").read_text()
    other = tmp_path / "other"
    other.mkdir()
    (other / "config.toml").write_text('model = "m"\n\n')
    SweBenchHooks.register(other, "/c", DIRECTORY)
    written = (other / "config.toml").read_text()
    assert written.startswith('model = "m"\n\n# The SWE-bench')
    assert "/c/config.toml:stop:0:0" in written


def test_register_refuses_existing_hooks(tmp_path: Path) -> None:
    (tmp_path / "config.toml").write_text("[hooks.state]\n")
    with pytest.raises(ValueError, match="already has hooks"):
        SweBenchHooks.register(tmp_path, "/c", DIRECTORY)


def test_gate_digest_matches_gate_file(tmp_path: Path) -> None:
    gate = tmp_path / "gate.py"
    gate.write_bytes(b"print('gate')\n")
    with mock.patch.object(SweBenchHooks, "gate_source", return_value=gate):
        assert SweBenchHooks.gate_digest() == hashlib.sha256(gate.read_bytes()).hexdigest()
    assert SweBenchHooks.gate_source().is_file()


def test_summarize_empty_records() -> None:
    out = SweBenchHooks.summarize({}, {})
    assert out["ran"] is False
    assert out["edit_hold"] is None and out["stop_hold"] is None
    assert out["first_edit"] is None and out["example_run_after_last_edit"] is None
    assert out["edits"] == 0 and out["errors"] == []


def test_summarize_full_records() -> None:
    conditions = {
        "targets": [{"id": "a", "label": "file a"}, {"id": "b", "label": "func b"}],
        "dropped": [1],
        "examples": [1, 2],
    }
    state = {
        "invocations": {"before_conditions": 3, "stop": 1},
        "edit_hold": {"unread": ["a", "z"], "kind": "file", "complied": True, "read_after": ["b"]},
        "stop_hold": {"complied": False},
        "first_edit": {"read": ["a"], "kind": "file"},
        "edits": 2,
        "stops": [{"example_run_after_last_edit": True}],
        "errors": list("abcdefg"),
    }
    out = SweBenchHooks.summarize(conditions, state)
    assert out["ran"] is True
    assert out["targets"] == ["file a", "func b"]
    assert (out["dropped"], out["examples"]) == (1, 2)
    assert out["edit_hold"]["unread"] == ["file a", "z"]
    assert out["edit_hold"]["read_after"] == ["func b"]
    assert out["stop_hold"] == {"complied": False}
    assert out["first_edit"] == {"read": 1, "of": 2, "kind": "file"}
    assert out["example_run_after_last_edit"] is True
    assert out["errors"] == list("cdefg")


def test_before_conditions_alone_is_not_a_run() -> None:
    state = {"invocations": {"before_conditions": 4}}
    assert SweBenchHooks.summarize({}, state)["ran"] is False


def test_outcome_reads_records_and_survives_malformed(tmp_path: Path) -> None:
    good = {"conditions.json": "{}", "state.json": '{"edits": 1}'}
    names = {"conditions.json": "conditions.json", "state.json": "state.json"}
    with (
        mock.patch.object(
            swe_bench_hooks.swe_bench_issue_gate, "CONDITIONS_FILE", names["conditions.json"]
        ),
        mock.patch.object(swe_bench_hooks.swe_bench_issue_gate, "STATE_FILE", names["state.json"]),
        mock.patch.object(
            swe_bench_hooks.SweBenchScratch,
            "read_text",
            side_effect=lambda _s, rel: good[rel.split("/")[-1]],
        ),
    ):
        assert SweBenchHooks.outcome(tmp_path)["edits"] == 1
    bad = {"conditions.json": "not json", "state.json": '{"invocations": 5}'}
    with mock.patch.object(
        swe_bench_hooks.SweBenchScratch,
        "read_text",
        side_effect=lambda _s, rel: bad[rel.split("/")[-1]],
    ):
        out = SweBenchHooks.outcome(tmp_path)
    assert out["errors"] == ["the gate's records are malformed"]
    assert out["ran"] is False
