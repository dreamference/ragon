"""The nightly compaction audit (specs/DREAMFERENCE_RAGON_COMPACTION.md §10.3).

Rollouts are written here in the shape Codex records them (`session_meta`, `response_item`
calls and outputs, `compacted`, the ledger as a developer message); nothing reads the user's
sessions.
"""

import json
import os
import time
from datetime import datetime
from pathlib import Path

import pytest

from dreamference.night_shift import (
    NightShiftCompactionAudit,
    NightShiftReport,
    NightShiftRunner,
    NightShiftSettings,
)
from dreamference.night_shift import night_shift_compaction_audit as audit_module

PATCH = "*** Begin Patch\n*** Update File: src/app.py\n@@\n-a\n+b\n*** End Patch\n"


def call(call_id, command, output, custom=False):
    """A tool call and its output, as two rollout records."""
    if custom:
        item = {
            "type": "custom_tool_call",
            "name": "apply_patch",
            "call_id": call_id,
            "input": command,
        }
    else:
        item = {
            "type": "function_call",
            "name": "exec_command",
            "call_id": call_id,
            "arguments": json.dumps({"cmd": command}),
        }
    out = {
        "type": "function_call_output",
        "call_id": call_id,
        "output": [{"type": "input_text", "text": output}],
    }
    return [{"type": "response_item", "payload": item}, {"type": "response_item", "payload": out}]


def compacted(summary):
    return [{"type": "compacted", "payload": {"message": summary, "replacement_history": []}}]


def ledger(text):
    content = [
        {"type": "input_text", "text": "Ledger built from the tool history by rule; …\n" + text}
    ]
    return [
        {
            "type": "response_item",
            "payload": {"type": "message", "role": "developer", "content": content},
        }
    ]


def write_rollout(
    sessions: Path,
    records,
    name="rollout-2020-10-03T01-00-00-01502e05-ca33-7922-94e0-1f6a473522a8",
    cwd="/repo",
):
    day = sessions / "2020" / "10" / "03"
    day.mkdir(parents=True, exist_ok=True)
    session = {"id": "01a10215-c233", "cwd": cwd, "timestamp": "2020-10-03T01:00:00Z"}
    meta = {"type": "session_meta", "payload": session}
    path = day / f"{name}.jsonl"
    path.write_text(
        "\n".join(json.dumps(record) for record in [meta, *records]) + "\n", encoding="utf-8"
    )
    return path


def two_compactions():
    return [
        *call("1", PATCH, "Success. Process exited with code 0", custom=True),
        *call(
            "2",
            "cd /repo && cat > /repo/src/util.py <<'EOF'\nx = 1\nEOF",
            "Process exited with code 0",
        ),
        *call("3", "cat > /tmp/repro.py <<'EOF'\nprint(1)\nEOF", "Process exited with code 0"),
        *call(
            "4",
            "cd /repo && pytest tests/test_app.py",
            "Process exited with code 1\nE   AssertionError: boom\n1 failed, 2 passed in 0.10s",
        ),
        *compacted("## Handoff\nEdited src/app.py; tests still failing."),
        *ledger(
            "Files changed (git status):\n- M src/util.py\nLast test result: 1 failed, 2 passed in 0.10s"
        ),
        *call(
            "5",
            'python -c \'open("src/conf.json", "w").write("{}")\'',
            "Process exited with code 0",
        ),
        *compacted("Summary that names src/conf.json."),
    ]


def test_each_compaction_is_judged_against_what_it_replaced(tmp_path):
    path = write_rollout(tmp_path / "sessions", two_compactions())

    first, second = NightShiftCompactionAudit.audit_rollout(path)

    assert (first["number"], first["total"], first["session"], first["cwd"]) == (
        1,
        2,
        "01a10215",
        "/repo",
    )
    # /tmp/repro.py is scratch and left out; util.py is under the working directory, made relative.
    assert first["kept"]["files changed"] == (1, 2)
    assert first["lost"]["files changed"] == ["src/util.py"]
    # The failed pytest is named by the file it ran; the summary does not name it.
    assert first["kept"]["failed commands"] == (0, 1)
    assert first["lost"]["last test result"] == ["1 failed, 2 passed in 0.10s"]
    # The ledger after the summary names util.py and the test result, not the test file.
    assert first["ledger_covered"] == 2
    # The second compaction replaced only the call after the first one: a file a script wrote.
    assert second["kept"] == {
        "files changed": (1, 1),
        "failed commands": (0, 0),
        "last test result": (0, 0),
    }
    assert second["ledger_covered"] == 0


@pytest.mark.parametrize(
    ("cwd", "command"),
    [
        ("C:\\repo", "cat > C:\\repo\\src\\util.py <<'EOF'\nx = 1\nEOF"),
        ("C:\\repo", "cat > C:/repo/src/util.py <<'EOF'\nx = 1\nEOF"),
        ("C:\\repo", "echo 'x = 1' >> c:\\Repo\\src/util.py"),
        ("C:/repo/", "echo 'x = 1' | tee -a C:\\repo\\src\\util.py"),
        ("C:\\repo", "sed -i 's/0/1/' C:/repo/src/util.py"),
        ("C:\\repo", 'python -c \'open("C:\\\\repo\\\\src\\\\util.py", "w").write("")\''),
        ("C:\\repo", "*** Begin Patch\n*** Update File: C:\\repo\\src\\util.py\n*** End Patch\n"),
    ],
)
def test_a_file_written_to_a_windows_drive_path_is_credited(tmp_path, cwd, command):
    scratch = "cat > C:\\Temp\\repro.py <<'EOF'\nEOF && cat > D:/repo/src/other.py <<'EOF'\nEOF"
    done = "Process exited with code 0"
    records = [*call("1", command, done), *call("2", scratch, done), *compacted("Nothing named.")]
    path = write_rollout(tmp_path / "sessions", records, cwd=cwd)

    (finding,) = NightShiftCompactionAudit.audit_rollout(path)

    # Relative to the session's folder, as git and the ledger name it; files outside it are scratch.
    assert finding["lost"]["files changed"] == ["src/util.py"]


def test_a_drive_path_outside_a_posix_session_is_scratch():
    assert NightShiftCompactionAudit.workspace_files(["C:/x/a.py", "/Repo/a.py"], "/repo") == []


def test_the_report_lines_total_and_name_only_compactions_that_lost_something(tmp_path):
    path = write_rollout(tmp_path / "sessions", two_compactions())
    findings = NightShiftCompactionAudit.audit_rollout(path)

    lines = NightShiftCompactionAudit.render(findings, datetime(2020, 10, 3, 1, 0).timestamp())

    assert lines[0].startswith("2 compaction(s) in 1 session(s) since 2020-10-03 01:00.")
    assert "files changed: 2 of 3; failed commands: 0 of 1; last test result: 0 of 1" in lines[0]
    assert len(lines) == 2
    assert "compaction 1 of 2" in lines[1] and "`src/util.py`" in lines[1]
    assert "the ledger named 2 of them" in lines[1]
    assert NightShiftCompactionAudit.render([], 0) == []


def test_a_command_that_failed_without_a_file_or_an_error_name_is_not_judged(tmp_path):
    records = [
        *call("1", "python - <<'PY'\nprint(1)\nPY", "Process exited with code 2"),
        *compacted("s"),
    ]
    (finding,) = NightShiftCompactionAudit.audit_rollout(
        write_rollout(tmp_path / "sessions", records)
    )
    assert finding["kept"]["failed commands"] == (0, 0)


def test_a_summary_that_is_a_tool_call_is_reported(tmp_path):
    records = [
        *call("1", "ls", "Process exited with code 0"),
        *compacted('<tool_call>{"name": "x"}</tool_call>'),
    ]
    findings = NightShiftCompactionAudit.audit_rollout(
        write_rollout(tmp_path / "sessions", records)
    )
    assert findings[0]["stray_tool_call"]
    assert "stray tool call" in NightShiftCompactionAudit.render(findings, 0)[1]


def test_paths_are_named_whole_by_their_last_parts_or_a_distinctive_basename():
    names = NightShiftCompactionAudit.names_path
    assert names("changed sympy/solvers/solveset.py", "/testbed/sympy/solvers/solveset.py")
    assert names("see solveset.py for the fix", "sympy/solvers/solveset.py")
    assert not names("see the __init__.py files", "sympy/core/__init__.py")
    assert not names("mysolveset.pyc", "sympy/solvers/solveset.py")


def test_night_shift_compaction_audit_command_returns_a_string_when_the_arguments_do_not_parse():
    assert NightShiftCompactionAudit._command({"arguments": "{not json"}) == ""
    assert NightShiftCompactionAudit._command({"arguments": None}) == ""
    assert NightShiftCompactionAudit._command({"arguments": 42}) == ""


def test_night_shift_compaction_audit_command_returns_empty_when_the_arguments_are_not_a_dict():
    assert NightShiftCompactionAudit._command({"arguments": "[1, 2]"}) == ""
    assert NightShiftCompactionAudit._command({"arguments": "42"}) == ""


def test_runs_cover_the_time_since_the_previous_run(tmp_path):
    sessions, night = tmp_path / "sessions", tmp_path / "night"
    path = write_rollout(sessions, two_compactions())
    now = time.time()
    old = now - 2 * 24 * 3600
    os.utime(path, (old, old))
    # The first run looks back a day, so a two-day-old rollout is not audited.
    assert NightShiftCompactionAudit.run(sessions, night, now=now) == []
    os.utime(path, (now + 10, now + 10))
    assert NightShiftCompactionAudit.run(sessions, night, now=now + 20)[0].startswith(
        "2 compaction(s)"
    )
    # The next run starts where that one stopped.
    assert NightShiftCompactionAudit.run(sessions, night, now=now + 30) == []


def test_a_rollout_written_in_the_same_clock_tick_is_audited_once(tmp_path):
    sessions, night = tmp_path / "sessions", tmp_path / "night"
    path = write_rollout(sessions, two_compactions())
    tick = 1_700_000_000.125
    os.utime(path, (tick, tick))
    first = NightShiftCompactionAudit.run(sessions, night, now=tick)
    assert first and first[0].startswith("2 compaction(s)")
    assert NightShiftCompactionAudit.run(sessions, night, now=tick) == []
    assert NightShiftCompactionAudit.run(sessions, night, now=tick + 60) == []


def test_the_end_time_is_kept_in_the_queue_directory(tmp_path):
    NightShiftCompactionAudit.run(tmp_path / "sessions", tmp_path / "night", now=1000.0)
    assert (tmp_path / "night" / "compaction-audit.json").is_file()


def test_at_most_400_rollouts_of_at_most_64_mb_are_read_the_newest_kept(tmp_path, monkeypatch):
    assert (audit_module.MAX_ROLLOUTS, audit_module.MAX_ROLLOUT_BYTES) == (400, 64 * 1024 * 1024)
    sessions = tmp_path / "sessions"
    paths = [write_rollout(sessions, two_compactions(), name=f"rollout-{n}") for n in range(4)]
    for n, path in enumerate(paths):
        os.utime(path, (100 + n, 100 + n))
    monkeypatch.setattr(audit_module, "MAX_ROLLOUTS", 2)
    assert NightShiftCompactionAudit.rollouts(sessions, 0, 1000) == paths[2:]
    monkeypatch.setattr(audit_module, "MAX_ROLLOUTS", 400)
    monkeypatch.setattr(audit_module, "MAX_ROLLOUT_BYTES", paths[0].stat().st_size - 1)
    paths[1].write_text("{}\n", encoding="utf-8")
    os.utime(paths[1], (101, 101))
    assert NightShiftCompactionAudit.rollouts(sessions, 0, 1000) == [paths[1]]


def test_night_shift_compaction_audit_rollouts_skips_a_file_that_cannot_be_stat_ed(
    tmp_path, monkeypatch
):
    sessions = tmp_path / "sessions"
    real = write_rollout(sessions, two_compactions(), name="rollout-real")
    os.utime(real, (100, 100))
    vanished = sessions / "rollout-vanished.jsonl"
    monkeypatch.setattr(Path, "rglob", lambda self, pattern: iter([vanished, real]))
    assert NightShiftCompactionAudit.rollouts(sessions, 0, 1000) == [real]


def test_the_report_names_at_most_20_compactions_and_counts_the_rest(tmp_path):
    (first, _) = NightShiftCompactionAudit.audit_rollout(
        write_rollout(tmp_path / "sessions", two_compactions())
    )
    lines = NightShiftCompactionAudit.render([first] * 25, 0)
    assert len(lines) == 1 + 20 + 1
    assert lines[-1] == "… and 5 more compaction(s) that lost something."
    assert len(NightShiftCompactionAudit.render([first] * 20, 0)) == 1 + 20


def test_cargo_jest_and_sympy_summaries_are_test_results_named_by_every_count(tmp_path):
    cargo = "test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured"
    jest = "Tests:       1 failed, 3 passed, 4 total"
    sympy = "tests finished: 3 passed, 1 failed, in 0.50 seconds"
    outputs = {
        "cargo test": (f"running 4 tests\n{cargo}\n", cargo),
        "npx jest": (f"{jest}\nTime:        1.2 s", jest),
        "bin/test": (f"{sympy}\nDO *NOT* COMMIT!", sympy),
    }
    for command, (output, line) in outputs.items():
        records = [
            *call("1", f"cd /repo && {command}", f"Process exited with code 1\n{output}"),
            *compacted("Tests: 3 passed so far."),
        ]
        (finding,) = NightShiftCompactionAudit.audit_rollout(
            write_rollout(tmp_path / command, records)
        )
        assert finding["lost"]["last test result"] == [line], command
    names = NightShiftCompactionAudit.names_test
    assert names("3 passed and 1 failed", "test result: FAILED. 3 passed; 1 failed; 0 ignored")
    assert not names("3 passed", "test result: FAILED. 3 passed; 1 failed; 0 ignored")


def test_an_empty_queue_still_reports_the_audit_and_switching_it_off_writes_nothing(
    tmp_path, monkeypatch
):
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "home"))
    write_rollout(tmp_path / "home" / "sessions", two_compactions())
    night = tmp_path / "night"

    off = NightShiftSettings({"compaction_audit": False})
    assert (
        NightShiftRunner.run(
            night_dir=night, ragon_bin="ragon", vllm_host="http://127.0.0.1:9", settings=off
        )
        == 0
    )
    assert not (night / "reports").exists()

    assert (
        NightShiftRunner.run(
            night_dir=night,
            ragon_bin="ragon",
            vllm_host="http://127.0.0.1:9",
            settings=NightShiftSettings({}),
        )
        == 0
    )
    (report,) = (night / "reports").glob("*.md")
    text = report.read_text(encoding="utf-8")
    assert "## Compactions" in text and "`src/util.py`" in text
    assert "## Review" not in text


def test_the_report_keeps_its_review_section_when_there_are_tasks():
    task = {
        "id": "t",
        "repo": "/r",
        "base": "a" * 40,
        "status": "done",
        "task": "x",
        "result": {"branch": "night/t"},
    }
    text = NightShiftReport.render(
        datetime(2020, 10, 3, 1, 0), [task], [], compactions=["1 compaction(s)."]
    )
    assert text.index("## Review") < text.index("## Compactions")


def test_the_report_says_how_to_bring_a_branch_into_the_checkout():
    task = {
        "id": "t",
        "repo": "/r",
        "base": "a" * 40,
        "status": "done",
        "task": "x",
        "result": {"branch": "night/t"},
    }
    text = NightShiftReport.render(datetime(2020, 10, 3, 1, 0), [task], [])
    assert (
        "- Branch: `night/t`, not merged; `ragon night apply t` brings it into your checkout"
        in text
    )
    assert "Nothing was merged into your checkout. `ragon night apply <id>`" in text
    no_branch = dict(task, status="no-change", result={})
    assert "No branch to review." in NightShiftReport.render(
        datetime(2020, 10, 3, 1, 0), [no_branch], []
    )


def test_night_shift_compaction_audit_text_joins_list_items_and_dumps_a_scalar_or_dict():
    text = NightShiftCompactionAudit._text
    assert text("plain") == "plain"
    assert text([{"text": "a"}, {"text": "b"}, "not a dict"]) == "a\nb"
    assert text(None) == "null"
    assert text({"a": 1}) == json.dumps({"a": 1})


def test_night_shift_compaction_audit_parse_returns_none_for_invalid_or_non_dict_lines():
    parse = NightShiftCompactionAudit._parse
    assert parse("{not json") is None
    assert parse("[1, 2]") is None
    assert parse('"just a string"') is None
    assert parse("42") is None
    assert parse('{"type": "session_meta", "payload": {}}') == {
        "type": "session_meta",
        "payload": {},
    }


def test_night_shift_compaction_audit_records_yields_dicts_and_stops_on_a_missing_file(
    tmp_path, monkeypatch
):
    path = tmp_path / "rollout.jsonl"
    path.write_text(
        '{"type": "a"}\nnot json\n[1, 2]\n42\n\n{"type": "b"}\n',
        encoding="utf-8",
    )

    records = list(NightShiftCompactionAudit._records(path))

    assert records == [{"type": "a"}, {"type": "b"}]

    def broken_open(self, *args, **kwargs):
        raise OSError("gone")

    monkeypatch.setattr(Path, "open", broken_open)

    assert list(NightShiftCompactionAudit._records(path)) == []
