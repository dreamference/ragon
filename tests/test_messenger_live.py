"""`scripts/messenger_live/`: the live messenger harness's own logic, with no messenger and no network.

The harness drives real Telegram (TDLib) and Signal (signal-cli) accounts; here only its pure parts
run: the privacy filters (one Telegram chat, Note to Self from the bridge's device), the checks'
judgements on TDLib and signal-cli shapes, the rollout reader, the reports and the units.
"""

from __future__ import annotations

import importlib.util
import json
import sys
import threading
import time
import traceback
from pathlib import Path
from types import SimpleNamespace

import pytest
from conftest import write_python_standin

ROOT = Path(__file__).resolve().parent.parent
SUITE = ROOT / "scripts" / "messenger_live"
sys.path.insert(0, str(SUITE))

from mlive import (  # noqa: E402
    bridge,
    checks,
    pairing,
    report,
    sessions,
    signal_device,
    tdlib,
    telegram_account,
    telegram_suite,
    voice,
)

NUMBER = "+15550000000"


def _envelope(sent: dict, number: str = NUMBER, device: int = 3) -> dict:
    return {
        "source": number,
        "sourceNumber": number,
        "sourceDevice": device,
        "timestamp": 1,
        "syncMessage": {"sentMessage": sent},
    }


# Privacy filters --------------------------------------------------------------------------------


def test_the_tdlib_client_keeps_only_the_allowed_chat_and_its_own_session():
    client = tdlib.TdClient.__new__(tdlib.TdClient)
    client.allowed_chat = None
    auth = {
        "@type": "updateAuthorizationState",
        "authorization_state": {"@type": "authorizationStateReady"},
    }
    other = {"@type": "updateNewMessage", "message": {"chat_id": 99, "content": {}}}
    user = {"@type": "updateUser", "user": {"id": 5, "first_name": "someone"}}
    assert client.keeps(auth)
    assert not client.keeps(other)
    assert not client.keeps(user)
    client.allowed_chat = 42
    assert client.keeps({"@type": "updateNewMessage", "message": {"chat_id": 42}})
    assert client.keeps(
        {"@type": "updateForumTopicInfo", "info": {"chat_id": 42, "forum_topic_id": 7}}
    )
    assert client.keeps({"@type": "updatePendingMessage", "chat_id": 42, "forum_topic_id": 7})
    assert not client.keeps(other)
    assert not client.keeps(user)
    assert not client.keeps({"@type": "updateChatLastMessage", "chat_id": 99})


def test_note_to_self_keeps_only_the_accounts_own_notes():
    kept = signal_device.note_to_self(
        _envelope(
            {
                "destinationNumber": NUMBER,
                "timestamp": 7,
                "message": "hi",
                "textStyles": [{"start": 0, "length": 2, "style": "BOLD"}],
            }
        ),
        NUMBER,
    )
    assert kept == {
        "timestamp": 7,
        "text": "hi",
        "edit_of": None,
        "styles": [{"start": 0, "length": 2, "style": "BOLD"}],
        "quote": None,
        "device": 3,
        "attachments": 0,
    }
    # A message the owner sent to someone else, one received from someone else, a plain data message.
    assert (
        signal_device.note_to_self(
            _envelope({"destinationNumber": "+15551111111", "message": "private"}), NUMBER
        )
        is None
    )
    assert (
        signal_device.note_to_self(
            _envelope({"destinationNumber": NUMBER, "message": "x"}, number="+15552222222"), NUMBER
        )
        is None
    )
    assert (
        signal_device.note_to_self(
            {"sourceNumber": NUMBER, "dataMessage": {"message": "x"}}, NUMBER
        )
        is None
    )
    assert (
        signal_device.note_to_self({"sourceNumber": NUMBER, "receiptMessage": {}}, NUMBER) is None
    )


def test_note_to_self_reads_an_edit_as_its_targets_new_text():
    sent = {
        "destinationNumber": NUMBER,
        "timestamp": 9,
        "editMessage": {"targetSentTimestamp": 7, "dataMessage": {"message": "longer"}},
    }
    kept = signal_device.note_to_self(_envelope(sent), NUMBER)
    assert kept is not None and kept["edit_of"] == 7 and kept["text"] == "longer"


def test_the_signal_reader_drops_notes_from_other_devices(tmp_path):
    from mlive import signal_suite

    rpc = signal_suite.SignalRpc.__new__(signal_suite.SignalRpc)
    rpc.number, rpc.debug, rpc.bridge_device = NUMBER, None, 4
    rpc.lock = __import__("threading").Lock()
    rpc.notes, rpc.order = {}, []
    lines = [
        {
            "method": "receive",
            "params": {
                "envelope": _envelope(
                    {"destinationNumber": NUMBER, "timestamp": 1, "message": "owner's own note"},
                    device=1,
                )
            },
        },
        {
            "method": "receive",
            "params": {
                "envelope": _envelope(
                    {"destinationNumber": NUMBER, "timestamp": 2, "message": "🐦 Working on it…"},
                    device=4,
                )
            },
        },
        {
            "method": "receive",
            "params": {
                "envelope": _envelope(
                    {
                        "destinationNumber": NUMBER,
                        "timestamp": 3,
                        "editMessage": {
                            "targetSentTimestamp": 2,
                            "dataMessage": {"message": "Paris"},
                        },
                    },
                    device=4,
                )
            },
        },
    ]

    class Out:
        stdout = iter(json.dumps(line) + "\n" for line in lines)

    rpc.process = Out()
    rpc.answers = {}
    rpc._read()
    assert [note.text for note in rpc.notes.values()] == ["Paris"]
    assert len(rpc.notes[2].edits) == 1
    assert rpc.notes[2].answered_at is not None


# Checks -------------------------------------------------------------------------------------------


def _rich(blocks: list) -> dict:
    return {
        "@type": "messageRichMessage",
        "message": {"@type": "richMessage", "blocks": blocks, "is_rtl": False, "is_full": True},
    }


def _plain(text: str) -> dict:
    return {"@type": "richTextPlain", "text": text}


def test_rich_features_find_a_table_a_nested_list_code_and_a_link():
    nested = {
        "@type": "pageBlockList",
        "items": [
            {
                "@type": "pageBlockListItem",
                "label": "•",
                "blocks": [{"@type": "pageBlockParagraph", "text": _plain("inner")}],
            }
        ],
    }
    content = _rich(
        [
            {
                "@type": "pageBlockTable",
                "cells": [[{"@type": "pageBlockTableCell", "text": _plain("ext4")}]],
            },
            {
                "@type": "pageBlockList",
                "items": [
                    {
                        "@type": "pageBlockListItem",
                        "label": "•",
                        "blocks": [
                            {"@type": "pageBlockParagraph", "text": _plain("outer")},
                            nested,
                        ],
                    }
                ],
            },
            {"@type": "pageBlockPreformatted", "text": _plain("fn main() {}"), "language": "rust"},
            {
                "@type": "pageBlockParagraph",
                "text": {
                    "@type": "richTextUrl",
                    "text": _plain("docs"),
                    "url": "https://kernel.org/doc/",
                },
            },
        ]
    )
    features = checks.rich_features(content)
    assert features["rich"] and features["table"] and features["nested_list"]
    assert features["code"] == ["rust"] and features["links"] == 1
    assert "outer" in checks.plain_text(content)
    flat = checks.rich_features(
        _rich(
            [
                {
                    "@type": "pageBlockList",
                    "items": [
                        {
                            "@type": "pageBlockListItem",
                            "blocks": [{"@type": "pageBlockParagraph", "text": _plain("x")}],
                        }
                    ],
                }
            ]
        )
    )
    assert flat["list"] and not flat["nested_list"]


def test_a_javascript_link_or_an_inline_button_is_caught():
    text = {
        "@type": "messageText",
        "text": {
            "text": "link",
            "entities": [
                {
                    "offset": 0,
                    "length": 4,
                    "type": {"@type": "textEntityTypeTextUrl", "url": "javascript:alert(1)"},
                }
            ],
        },
    }
    assert checks.dangerous_links(text) == ["javascript:alert(1)"]
    safe = {"@type": "messageText", "text": {"text": "[link](javascript:alert(1))", "entities": []}}
    assert checks.dangerous_links(safe) == []
    assert (
        checks.dangerous_links(
            _rich(
                [
                    {
                        "@type": "pageBlockParagraph",
                        "text": {
                            "@type": "richTextUrl",
                            "text": _plain("x"),
                            "url": "https://example.org",
                        },
                    }
                ]
            )
        )
        == []
    )
    keyboard = {
        "reply_markup": {
            "@type": "replyMarkupInlineKeyboard",
            "rows": [
                [
                    {
                        "text": "Approve",
                        "type": {"@type": "inlineKeyboardButtonTypeCallback", "data": "YToxOjA="},
                    }
                ]
            ],
        }
    }
    assert len(checks.inline_buttons(keyboard)) == 1
    assert checks.inline_buttons({"reply_markup": None}) == []


@pytest.mark.parametrize(
    ("answer", "asks"),
    [
        ("Did you mean Unix or the University of Nottingham?", True),
        ("Which one?", True),
        ("Unix began at Bell Labs in 1969, when Ken Thompson and Dennis Ritchie…", False),
        ("Unix began in 1969. " * 40 + "Want more?", False),
    ],
)
def test_a_clarifying_question_is_told_from_an_answer(answer, asks):
    assert checks.clarifying_question(answer) is asks


def test_attachments_styles_markdown_and_commands():
    assert checks.mentions_attachment("I can't see an image or attachment in your message")
    assert not checks.mentions_attachment("Unix history")
    assert checks.mentions_attachment("The attached file is empty")
    assert not checks.mentions_attachment("Each brand attached the word to its products")
    assert checks.signal_styles([{"start": 0, "length": 3, "style": "BOLD"}, "4:2:MONOSPACE"]) == {
        "BOLD",
        "MONOSPACE",
    }
    assert checks.leftover_markdown("**bold** and\n|---|---|\n```rust") == [
        "**",
        "```",
        "table rule",
    ]
    assert checks.leftover_markdown("plain text") == []
    assert checks.uses_curl(["curl -s https://kernel.org"]) and checks.uses_curl(
        ["cd /tmp && wget x"]
    )
    assert not checks.uses_curl(["ragon-search 'kernel curling'"])
    assert checks.uses_ragon_search(["ragon-search --read 'linux kernel'"])
    assert checks.stopped("partial\n\n(stopped)") and not checks.stopped("done")
    assert (
        checks.strip_mark("🐦 Working on it…") == "Working on it…"
        and checks.strip_mark("Paris") == "Paris"
    )
    assert checks.median([3.0, 1.0, 2.0]) == 2.0 and checks.median([]) is None


def test_the_voice_fixture_is_judged_by_its_words():
    assert voice.heard_ok("Heard: What is the capital of France?")
    assert not voice.heard_ok("Heard: what is the capital")


# Telegram tracker -----------------------------------------------------------------------------------


class _Client:
    def __init__(self):
        self.listeners = []
        self.updates = []


def test_the_tracker_follows_topics_drafts_edits_and_the_bots_messages():
    tracker = telegram_suite.Tracker(_Client(), 42, bot_id=7)
    topic = {"@type": "messageTopicForum", "forum_topic_id": 11}
    tracker.on_update(
        {
            "@type": "updateNewMessage",
            "message": {
                "id": 1,
                "chat_id": 42,
                "sender_id": {"user_id": 5},
                "topic_id": topic,
                "content": {"@type": "messageText", "text": {"text": "q", "entities": []}},
            },
        }
    )
    tracker.on_update(
        {
            "@type": "updatePendingMessage",
            "chat_id": 42,
            "forum_topic_id": 11,
            "draft_id": 3,
            "can_stop": True,
            "content": {"@type": "messageText", "text": {"text": "par", "entities": []}},
        }
    )
    tracker.on_update(
        {
            "@type": "updateNewMessage",
            "message": {
                "id": 2,
                "chat_id": 42,
                "sender_id": {"user_id": 7},
                "topic_id": topic,
                "content": {"@type": "messageText", "text": {"text": "Paris", "entities": []}},
            },
        }
    )
    tracker.on_update(
        {"@type": "updateMessageEdited", "chat_id": 42, "message_id": 2, "reply_markup": None}
    )
    tracker.on_update(
        {
            "@type": "updateForumTopicInfo",
            "info": {"chat_id": 42, "forum_topic_id": 11, "name": "Capital of France"},
        }
    )
    tracker.on_update(
        {
            "@type": "updateMessageSendSucceeded",
            "old_message_id": 1,
            "message": {"id": 100, "chat_id": 42, "topic_id": topic},
        }
    )
    assert [m.text for m in tracker.bot_messages(11, 0)] == ["Paris"]
    assert tracker.messages[100].text == "q" and 1 not in tracker.messages
    assert tracker.topics[11][-1][1] == "Capital of France"
    assert tracker.first_activity(11, 0) is not None
    assert tracker.messages[2].edits


def test_topics_and_the_gate():
    assert (
        telegram_suite.topic_of({"topic_id": {"@type": "messageTopicForum", "forum_topic_id": 5}})
        == 5
    )
    assert telegram_suite.topic_of({"topic_id": None}) == 0
    assert telegram_suite.in_topic(0) is None
    assert not checks.gate_refused(["The model is busy with a SWE-bench run for 2 h"])
    assert all(
        prompt.startswith(telegram_suite.MARK)
        for prompt in (
            telegram_suite.RICH_PROMPT,
            telegram_suite.LONG_PROMPT,
            telegram_suite.TYPO_PROMPT,
            telegram_suite.HOSTILE_PROMPT,
        )
    )


def test_a_rename_without_a_service_message_is_read_back_from_the_topic():
    new = telegram_suite.NEW_TOPIC
    # The service message, when Telegram still writes one, is enough.
    assert telegram_suite.renamed_to([new, "Compare ext4"], None) == (
        "Compare ext4",
        "service message",
    )
    # Since 2026-11-01 none comes: the topic's current name decides.
    assert telegram_suite.renamed_to([], "Compare ext4") == ("Compare ext4", "lookup")
    assert telegram_suite.renamed_to([], new) is None
    assert telegram_suite.renamed_to([new], None) is None
    assert telegram_suite.renamed_to([], "") is None


def test_the_driver_reads_a_topics_name_and_none_when_telegram_refuses():
    class Answering(_Client):
        def __init__(self, answer):
            super().__init__()
            self.answer = answer
            self.asked = []

        def call(self, query):
            self.asked.append(query)
            if isinstance(self.answer, Exception):
                raise self.answer
            return self.answer

    client = Answering({"@type": "forumTopic", "info": {"name": "Compare ext4"}})
    driver = telegram_suite.Driver(client, 42, telegram_suite.Tracker(client, 42, bot_id=7))
    assert driver.topic_name(11) == "Compare ext4"
    assert client.asked == [{"@type": "getForumTopic", "chat_id": 42, "forum_topic_id": 11}]
    client.answer = tdlib.TdError(400, "Topic not found")
    assert driver.topic_name(11) is None


# Sessions -------------------------------------------------------------------------------------------


def _rollout(path: Path, first: str, calls: list[str], aborted: bool) -> None:
    records = [
        {"type": "session_meta", "payload": {}},
        {
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "<environment_context>x</environment_context>"}
                ],
            },
        },
        {
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": first}],
            },
        },
    ]
    for command in calls:
        records.append(
            {
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "name": "exec_command",
                    "arguments": json.dumps({"cmd": command}),
                },
            }
        )
    if aborted:
        records.append({"type": "event_msg", "payload": {"type": "turn_aborted"}})
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(json.dumps(r) for r in records) + "\n", encoding="utf-8")


def test_only_the_tests_own_threads_are_read(tmp_path):
    _rollout(
        tmp_path / "2015/10/27/rollout-a.jsonl",
        "[ragon test] What is new in Linux?",
        ["ragon-search --read 'linux'"],
        aborted=True,
    )
    _rollout(
        tmp_path / "2015/10/27/rollout-b.jsonl",
        "the owner's own question",
        ["curl https://example.org"],
        aborted=False,
    )
    found = sessions.recent_sessions(tmp_path, 0, "[ragon test]")
    assert len(found) == 1
    assert found[0].commands == ["ragon-search --read 'linux'"] and found[0].aborted == 1
    assert (
        sessions.read_session(
            (tmp_path / "2015/10/27/rollout-b.jsonl").read_text(encoding="utf-8").splitlines(),
            "[ragon test]",
            Path(),
        )
        is None
    )


# Reports, units, setup ------------------------------------------------------------------------------


def test_a_model_finding_never_alerts_but_a_bridge_failure_does(tmp_path):
    run = report.Run(started=0)
    run.add(report.Result("telegram", "typo", "model", "fail", 3.0, 1.0, "asked back"))
    assert run.exit_code() == 0 and not run.alerts()
    run.blocked["signal"] = "owner re-link needed"
    assert run.exit_code() == 3
    run.add(
        report.Result("telegram", "voice note", "bridge", "fail", 5.0, None, "no Heard: | line")
    )
    assert run.exit_code() == 1
    json_path, md_path = report.write(run, tmp_path)
    markdown = md_path.read_text(encoding="utf-8")
    assert (
        "FAIL" in markdown
        and "owner re-link needed" in markdown
        and "no Heard: \\| line" in markdown
    )
    assert json.loads(json_path.read_text(encoding="utf-8"))["exit_code"] == 1
    assert (tmp_path / "latest.md").resolve() == md_path.resolve()
    with pytest.raises(ValueError):
        report.Result("telegram", "x", "loud", "pass")


def test_the_nightly_units_run_the_checkout_at_six_utc():
    from pathlib import PurePosixPath

    sys.path.insert(0, str(SUITE))
    import run as runner

    units = runner.unit_files(PurePosixPath("/srv/checkout/scripts/messenger_live/run.sh"))
    assert (
        "ExecStart=/srv/checkout/scripts/messenger_live/run.sh --notify"
        in units["ragon-messenger-live.service"]
    )
    assert "OnCalendar=*-*-* 18:00:00 UTC" in units["ragon-messenger-live.timer"]
    assert (
        "ExecStart=/usr/bin/python3 -I /srv/checkout/scripts/messenger_live/run.py after-merge"
        in (units["ragon-messenger-live-after-merge.service"])
    )
    assert "OnCalendar=*:0/15" in units["ragon-messenger-live-after-merge.timer"]


def test_an_unlinked_signal_device_blocks_the_gate_instead_of_passing(tmp_path):
    """run_all with no bridge device: nothing ran, so exit 3 (the owner must re-link), never 0."""

    class _NoDevice:
        bridge_device = None

    run = report.Run(started=0)
    from mlive import signal_suite

    signal_suite.SignalSuite(_NoDevice(), tmp_path, tmp_path, run, False).run_all()
    assert run.exit_code() == 3 and "signal" in run.blocked
    assert [r.check for r in run.results] == ["bridge device found"]
    assert report.KNOWN_FAILING == {}


def test_a_run_that_only_needs_the_owner_keeps_the_release_marker(tmp_path, monkeypatch):
    from mlive import gate

    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    md = tmp_path / "r.md"
    assert gate.update_marker(1, md, ["telegram: /new"], {}) == "set"
    assert gate.update_marker(3, md, [], {}) == "kept" and gate.marker_path().exists()
    assert gate.update_marker(0, md, [], {}) == "cleared"


def test_a_known_failure_is_reported_but_never_alerts(tmp_path, monkeypatch):
    monkeypatch.setitem(report.KNOWN_FAILING, "long answer streams", "known failing, model server")
    run = report.Run(started=0)
    known = run.add(
        report.Result("telegram", "long answer streams", "bridge", "fail", 9.0, 2.0, "grew 0 times")
    )
    assert known.severity == "known" and "model server" in known.detail
    assert run.exit_code() == 0 and not run.alerts() and run.known() == [known]
    markdown = report.to_markdown(run)
    assert "PASS" in markdown and "1 known failures" in markdown
    assert "Known failing (telegram): **long answer streams**" in markdown
    run.add(report.Result("signal", "long answer streams", "bridge", "pass", 9.0, 2.0))
    assert "remove it from the list" in report.to_markdown(run)


def test_the_release_marker_is_set_by_a_bridge_failure_and_cleared_by_a_green_run(
    tmp_path, monkeypatch
):
    from mlive import gate

    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    md = tmp_path / "r.md"
    assert gate.update_marker(3, md, [], {}) == "kept" and not gate.marker_path().exists()
    assert gate.update_marker(1, md, ["signal: /new"], {"build-key": "k"}) == "set"
    text = gate.marker_path().read_text(encoding="utf-8")
    assert f"report: {md}" in text and "signal: /new" in text and "build-key: k" in text
    assert gate.update_marker(0, md, [], {}) == "cleared" and not gate.marker_path().exists()
    assert gate.update_marker(1, md, ["signal: /new"], {}) == "set"
    assert gate.update_marker(0, md, [], {}) == "cleared" and not gate.marker_path().exists()


def test_the_after_merge_check_waits_for_the_installed_build():
    from mlive import gate

    history = {("c2", "h2"), ("c1", "h2"), ("c1", "h1")}

    def ancestor(a: str, b: str) -> bool:
        return (a, b) in history

    assert gate.decide({}, [], "k", ancestor)[0] == "init"
    assert gate.decide({"last_tested": "t"}, [], "k", ancestor)[0] == "idle"
    state = {"last_tested": "t", "installed": {"key": "k", "commit": "h1"}}
    assert gate.decide(state, ["c2", "c1"], "k", ancestor)[0] == "wait"
    assert gate.decide(state, ["c2", "c1"], "other", ancestor)[0] == "wait"
    state["installed"] = {"key": "k", "commit": "h2"}
    assert gate.decide(state, ["c2", "c1"], "k", ancestor)[0] == "run"
    assert gate.decide(state, ["c2", "c1"], None, ancestor)[0] == "wait"


def test_the_scratch_bridge_is_paired_and_kept_apart(tmp_path):
    env = bridge.scratch_env(tmp_path / "home")
    assert env["HOME"] == str(tmp_path / "home") and env["CODEX_HOME"] == str(
        tmp_path / "home" / ".ragon"
    )
    assert env["XDG_CONFIG_HOME"].startswith(str(tmp_path))
    config = json.loads(bridge.telegram_config("123:abc", 55, 1000.0))
    assert config == {"token": "123:abc", "consented": 1000, "users": [55]}


def test_tdlib_is_pinned_and_signed_in_without_databases():
    assert (
        tdlib.library_member(["tdjson/__init__.py", "tdjson.libs/libtdjson-3e2110f5.so.1.8.69"])
        == "tdjson.libs/libtdjson-3e2110f5.so.1.8.69"
    )
    assert tdlib.library_member(["tdjson/tdjson_ext.so"]) is None
    assert all(len(sha) == 64 for _, sha in tdlib.WHEELS.values())
    params = telegram_account.tdlib_parameters(Path("/x"), {"api_id": "1", "api_hash": "h"})
    assert (
        params["use_message_database"] is False
        and params["use_file_database"] is False
        and params["use_test_dc"] is False
    )
    assert params["device_model"] == "ragon test"
    assert all(
        request["settings"]["is_auto_download_enabled"] is False
        for request in telegram_account.no_auto_download()
    )
    assert signal_device.associated_number("Associated with: +15550000000") == NUMBER
    assert signal_device.associated_number("sgnl://linkdevice?uuid=x") is None


def test_streaming_and_search_order_are_judged():
    assert checks.growth([9, 9, 9, 8657]) == [8657]
    assert checks.growth([9, 120, 480, 900, 900]) == [120, 480, 900]
    assert checks.searched_first(
        ["ragon-search 'kernel'", "curl -s https://kernel.org/releases.json"]
    )
    assert not checks.searched_first(["curl -s https://kernel.org", "ragon-search x"])
    assert not checks.searched_first([])


def test_stop_is_judged_by_what_the_answer_had_written():
    assert checks.stop_kept(["partial\n\n(stopped)"], True)[0]
    assert not checks.stop_kept(["\N{BIRD} Stopped."], True)[0]
    assert checks.stop_kept(["\N{BIRD} Stopped."], False) == (
        True,
        "nothing written before Stop: the Stopped. notice",
    )
    assert checks.stop_kept(["Stopped."], False)[0]
    assert not checks.stop_kept(["Working on it…"], False)[0]


def _result(check: str, ok: bool) -> report.Result:
    return report.Result("telegram", check, "bridge", "pass" if ok else "fail", detail="d")


def test_a_failure_on_one_sample_is_retried_once_and_a_second_one_counts():
    run = report.Run()
    answers = iter([False, True])
    run.retried(lambda: run.add(_result("typo", next(answers))))
    assert [r.status for r in run.results] == ["pass"]
    assert "passed on the retry" in run.results[0].detail
    assert run.exit_code() == 0

    run = report.Run()
    run.retried(lambda: run.add(_result("typo", False)))
    assert [r.status for r in run.results] == ["fail"]
    assert "failed twice" in run.results[0].detail
    assert run.exit_code() == 1

    run = report.Run()
    calls = []
    run.retried(lambda: calls.append(run.add(_result("typo", True))))
    assert len(calls) == 1


def _load_suite_run():
    spec = importlib.util.spec_from_file_location("messenger_live_run", SUITE / "run.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_the_run_tests_the_release_in_its_own_prefix_and_names_it(tmp_path, monkeypatch):
    live_run = _load_suite_run()
    from mlive import gate, release

    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    prefix_ragon = tmp_path / "prefix" / "ragon"
    monkeypatch.setattr(
        release, "install_latest", lambda cache, installer: release.Release(prefix_ragon, "v9.9.9")
    )
    monkeypatch.setattr(bridge, "RAGON", bridge.RAGON)
    build = live_run.tested_build(tmp_path)
    assert prefix_ragon == bridge.RAGON
    assert (build["release"], build["source"]) == ("v9.9.9", "release")
    assert "build-key" not in build

    # after a merge the installed build is judged, once
    (tmp_path / "state").mkdir()
    (tmp_path / "state" / release.USE_INSTALLED).write_text("x", encoding="utf-8")
    monkeypatch.setattr(bridge, "RAGON", tmp_path / "none")
    assert live_run.tested_build(tmp_path)["source"].startswith("installed")
    assert not (tmp_path / "state" / release.USE_INSTALLED).exists()

    def broken(cache, installer):
        raise RuntimeError("offline")

    monkeypatch.setattr(release, "install_latest", broken)
    assert "release install failed" in live_run.tested_build(tmp_path)["source"]


def test_a_given_build_is_tested_and_leaves_the_release_marker_alone(tmp_path, monkeypatch):
    live_run = _load_suite_run()
    from mlive import gate, paths

    monkeypatch.setattr(gate, "state_dir", lambda: tmp_path / "state")
    monkeypatch.setattr(paths, "cache_dir", lambda: tmp_path / "cache")
    monkeypatch.setattr(bridge, "RAGON", bridge.RAGON)
    given = tmp_path / "prefix" / "bin" / "ragon"

    def failing(run, *args):
        run.add(report.Result("telegram", "/new", "bridge", "fail", 1.0, 1.0, "no answer"))

    monkeypatch.setattr(live_run, "run_telegram", failing)
    assert live_run.run_suite("telegram", False, False, False, False, given) != 0
    assert given.resolve() == bridge.RAGON
    assert not gate.marker_path().exists()


def fake_ragon(tmp_path, body):
    return write_python_standin(tmp_path, "ragon", body)


def test_a_bound_identity_is_found_in_bindings_json(tmp_path):
    (tmp_path / "chat").mkdir()
    assert not pairing.is_bound(tmp_path, "telegram", 7)
    (tmp_path / "chat" / "bindings.json").write_text(
        json.dumps({"bindings": {"telegram:7": {"username": "u", "key": "k", "chat": 1}}}),
        encoding="utf-8",
    )
    assert pairing.is_bound(tmp_path, "telegram", 7)
    assert not pairing.is_bound(tmp_path, "telegram", 8)


def test_the_login_file_must_be_private_and_hold_two_lines(tmp_path):
    from dreamference.node.service_key import set_windows_acl

    path = tmp_path / "login"
    path.write_text("user\npass\n", encoding="utf-8")
    path.chmod(0o644)
    set_windows_acl(path, private=False)
    assert pairing.credentials(path) is None
    path.chmod(0o600)
    set_windows_acl(path, private=True)
    assert pairing.credentials(path) == ("user", "pass")
    path.write_text("user\n", encoding="utf-8")
    assert pairing.credentials(path) is None


def test_an_unpaired_sender_signs_in_asks_for_a_code_sends_it_and_waits(tmp_path, monkeypatch):
    from dreamference.node.service_key import set_windows_acl

    ragon = fake_ragon(
        tmp_path,
        "import sys\n"
        "cmd = sys.argv[1] if len(sys.argv) > 1 else ''\n"
        "sub = sys.argv[2] if len(sys.argv) > 2 else ''\n"
        "if cmd == 'login':\n"
        "    if sub == 'status':\n"
        "        print('Not signed in')\n"
        "        raise SystemExit(1)\n"
        "    sys.stdin.buffer.read()\n"
        "    raise SystemExit(0)\n"
        "if cmd == 'pair':\n"
        "    print(f'Pairing code for {sub}: AB12CD')\n"
        "    raise SystemExit(0)\n",
    )
    login = tmp_path / "login"
    login.write_text("tester\nsecret\n", encoding="utf-8")
    login.chmod(0o600)
    set_windows_acl(login, private=True)
    sent: list[str] = []
    monkeypatch.setattr(pairing, "login_file", lambda: login)
    pairing.pair(
        ragon, {"RAGON_API_KEY": "sk-ragon-x"}, "telegram", sent.append, lambda seconds: bool(sent)
    )
    assert sent == ["AB12CD"]


@pytest.mark.parametrize("asks_for_the_primary", [True, False], ids=["0.9.12", "0.9.11"])
def test_a_first_sign_in_confirms_the_primary_where_ragon_asks_for_it(
    tmp_path, asks_for_the_primary
):
    """Tracker #6579: from 0.9.12 a sign-in without a terminal stops without `--fingerprint`."""
    ragon = fake_ragon(
        tmp_path,
        "import json, pathlib, sys\n"
        f"new, calls = {asks_for_the_primary}, pathlib.Path({str(tmp_path / 'calls')!r})\n"
        "args = sys.argv[1:]\n"
        "if '--look' in args:\n"
        "    if not new:\n"
        "        print('usage: ragon login')\n"
        "        raise SystemExit(2)\n"
        "    print(json.dumps({'name': 'node', 'certificate': 'BA78-16BF'}))\n"
        "    raise SystemExit(0)\n"
        "calls.write_text(json.dumps([args, sys.stdin.read()]))\n"
        "given = args[-2:] == ['--fingerprint', 'BA78-16BF']\n"
        "raise SystemExit(0 if given == new else 1)\n",
    )
    pairing.sign_in(ragon, {}, "tester", "secret")
    args, typed = json.loads((tmp_path / "calls").read_text(encoding="utf-8"))
    assert args[:4] == ["login", "--username", "tester", "--password-stdin"]
    assert typed == "secret\n"


@pytest.mark.parametrize(
    ("probe_exit", "label"),
    [(0, "fingerprint supplied"), (2, "fingerprint unavailable")],
    ids=["supplied", "unavailable"],
)
def test_a_refused_sign_in_says_whether_a_fingerprint_was_supplied_and_nothing_else(
    tmp_path, probe_exit, label
):
    """Tracker #6579: the sign-in can refuse the very fingerprint the look showed before it."""
    ragon = fake_ragon(
        tmp_path,
        "import json, sys\n"
        "args = sys.argv[1:]\n"
        "if '--look' in args:\n"
        f"    if {probe_exit} == 0:\n"
        "        print(json.dumps({'certificate': 'BA78-16BF'}))\n"
        f"    raise SystemExit({probe_exit})\n"
        "sys.stdin.read()\n"
        "print('a private text', args)\n"
        "print('a private text', args, file=sys.stderr)\n"
        "now = 'C0DE-0001'  # the certificate changed after the look\n"
        "raise SystemExit(0 if args[-2:] == ['--fingerprint', now] else 1)\n",
    )
    with pytest.raises(pairing.Unpairable) as refused:
        pairing.sign_in(ragon, {}, "tester", "secret")
    assert str(refused.value) == (
        f"the test user could not sign in to the scratch home (exit 1, {label})"
    )


def test_a_sign_in_that_does_not_end_names_nobody(tmp_path, monkeypatch):
    monkeypatch.setattr(pairing, "primary_fingerprint", lambda ragon, env: "BA78-16BF")
    monkeypatch.setattr(pairing, "COMMAND_TIMEOUT_S", 0.2)
    ragon = fake_ragon(tmp_path, "import time\ntime.sleep(60)\n")
    with pytest.raises(pairing.Unpairable, match="did not end within") as refused:
        pairing.sign_in(ragon, {}, "tester", "secret")
    assert "tester" not in str(refused.value)
    assert "BA78" not in str(refused.value)


@pytest.mark.parametrize("step", ["--look", "status"])
def test_a_command_before_the_sign_in_that_does_not_end_shows_nothing_of_itself(
    tmp_path, monkeypatch, step
):
    """Tracker #6579: a timeout's own text holds the program's path and what it printed."""
    from dreamference.node.service_key import set_windows_acl

    monkeypatch.setattr(pairing, "COMMAND_TIMEOUT_S", 3.0)
    monkeypatch.setattr(pairing, "login_file", lambda: tmp_path / "login")
    login = tmp_path / "login"
    login.write_text("tester\nsecret\n", encoding="utf-8")
    login.chmod(0o600)
    set_windows_acl(login, private=True)
    ragon = fake_ragon(
        tmp_path,
        "import sys, time\n"
        f"if {step!r} in sys.argv:\n"
        "    print('a private text', flush=True)\n"
        "    time.sleep(60)\n"
        "raise SystemExit(1)\n",
    )
    with pytest.raises(pairing.Unpairable, match="did not end within") as refused:
        pairing.prepare_home(ragon, tmp_path / "home", {}, "telegram", 42)
    shown = "".join(traceback.format_exception(refused.value))
    for private in (str(ragon), "a private text", "tester"):
        assert private not in shown


def test_pairing_without_a_service_key_or_a_login_names_the_owner_step(tmp_path, monkeypatch):
    ragon = fake_ragon(tmp_path, "print('Not signed in')\nraise SystemExit(1)\n")
    with pytest.raises(pairing.Unpairable, match="service key"):
        pairing.pair(ragon, {}, "telegram", lambda code: None, lambda seconds: True)
    monkeypatch.setattr(pairing, "login_file", lambda: tmp_path / "missing")
    with pytest.raises(pairing.Unpairable, match="messenger-live-login"):
        pairing.pair(
            ragon, {"RAGON_API_KEY": "sk-ragon-x"}, "telegram", lambda code: None, lambda s: True
        )


def test_a_bot_that_never_confirms_is_an_unpairable_sender(tmp_path):
    ragon = fake_ragon(
        tmp_path,
        "import sys\n"
        "cmd = sys.argv[1] if len(sys.argv) > 1 else ''\n"
        "sub = sys.argv[2] if len(sys.argv) > 2 else ''\n"
        "if cmd == 'login':\n"
        "    raise SystemExit(0)\n"
        "if cmd == 'pair':\n"
        "    print(f'Pairing code for {sub}: ZZ99ZZ')\n",
    )
    with pytest.raises(pairing.Unpairable, match="did not answer"):
        pairing.pair(
            ragon, {"RAGON_API_KEY": "sk-ragon-x"}, "telegram", lambda code: None, lambda s: False
        )


def test_scratch_env_strips_api_keys_and_bridge_env_isolates_service_key(tmp_path, monkeypatch):
    monkeypatch.setenv("RAGON_API_KEY", "sk-ragon-service")
    monkeypatch.setenv("OPENAI_API_KEY", "sk-openai-leak")
    env = bridge.scratch_env(tmp_path / "home")
    assert "RAGON_API_KEY" not in env
    assert "OPENAI_API_KEY" not in env

    monkeypatch.setattr(bridge, "cache_dir", lambda: tmp_path / "cache")
    cfg = tmp_path / "cfg"
    cfg.mkdir()
    (cfg / "telegram-test-bot-token").write_text("123:testtoken\n", encoding="utf-8")
    monkeypatch.setattr(bridge, "config_dir", lambda: cfg)
    monkeypatch.setattr(pairing, "service_key", lambda: "sk-ragon-node-service")

    scratch = bridge.ScratchBridge(tmp_path / "bridge.log")
    assert "RAGON_API_KEY" not in scratch.env
    assert scratch.bridge_env()["RAGON_API_KEY"] == "sk-ragon-node-service"

    spawned: list[tuple[str, dict[str, str] | None]] = []

    class DummyProc:
        pid = 99999

        @staticmethod
        def poll():
            return None

    def record_spawn(args, tag, env=None):
        spawned.append((tag, env))
        scratch.log.write_text(
            "18:00:00 bridge: ragon chat: Telegram: answering as @test_bot\n", encoding="utf-8"
        )
        return DummyProc()

    monkeypatch.setattr(bridge, "bridges_with_token", lambda token, own_home: [])
    monkeypatch.setattr(scratch, "_spawn", record_spawn)
    monkeypatch.setattr(scratch, "web_answers", lambda: True)
    assert scratch.start() == "test_bot"
    assert len(spawned) == 2
    assert spawned[0][0] == "web" and "RAGON_API_KEY" not in (spawned[0][1] or {})
    assert spawned[1][0] == "bridge" and (spawned[1][1] or {})["RAGON_API_KEY"] == (
        "sk-ragon-node-service"
    )


@pytest.mark.parametrize(
    ("record", "entry", "signed_in"),
    [
        ({"kind": "account", "primary_id": "n"}, {"tokens": {"account_id": "u"}}, True),
        (None, {"tokens": {"account_id": "u"}}, False),
        ({"kind": None, "primary_id": "n"}, {"tokens": {"account_id": "u"}}, False),
        ({"kind": "account", "primary_id": "n"}, {"OPENAI_API_KEY": "k"}, False),
        ({"kind": "account", "primary_id": "n"}, {"version": 2, "entries": {}}, False),
        ({"kind": "account", "primary_id": "n"}, [], False),
    ],
)
def test_a_home_serves_an_account_only_with_the_record_of_its_primary(
    tmp_path, record, entry, signed_in
):
    (tmp_path / "auth.json").write_text(json.dumps(entry), encoding="utf-8")
    if record is not None:
        (tmp_path / "primary.json").write_text(json.dumps(record), encoding="utf-8")
    assert pairing.has_served_account(tmp_path) is signed_in


def test_service_key_never_fools_login_status_or_skips_writing_auth_json(tmp_path, monkeypatch):
    # Reproduces the real `ragon` CLI behaviour: with RAGON_API_KEY in the environment,
    # `ragon login status` exits 0 ("Using API key as ragon-node-...") even without auth.json,
    # and `ragon pair telegram` would bind to the service account instead of the test user.
    from dreamference.node.service_key import set_windows_acl

    ragon = fake_ragon(
        tmp_path,
        "import os, pathlib, sys\n"
        "cmd = sys.argv[1] if len(sys.argv) > 1 else ''\n"
        "sub = sys.argv[2] if len(sys.argv) > 2 else ''\n"
        "if os.environ.get('RAGON_API_KEY'):\n"
        "    if cmd == 'login' and sub == 'status':\n"
        "        print('Using API key as ragon-node-deadbeef')\n"
        "        raise SystemExit(0)\n"
        "    if cmd == 'pair':\n"
        "        print(f'Pairing code for {sub}: BADKEY')\n"
        "        raise SystemExit(0)\n"
        "codex_home = pathlib.Path(os.environ['CODEX_HOME'])\n"
        "auth = codex_home / 'auth.json'\n"
        "if cmd == 'login':\n"
        "    if sub == 'status':\n"
        "        if auth.is_file():\n"
        "            print('Signed in as tester (user) at node')\n"
        "            raise SystemExit(0)\n"
        "        print('Not signed in. Run ragon login.')\n"
        "        raise SystemExit(1)\n"
        "    sys.stdin.buffer.read()\n"
        "    codex_home.mkdir(parents=True, exist_ok=True)\n"
        '    payload = \'{"tokens":{"account_id":"u-tester"}}\\n\'\n'
        '    auth.write_text(payload, encoding="utf-8")\n'
        '    record = \'{"kind":"account","primary_id":"node-one"}\'\n'
        "    (codex_home / 'primary.json').write_text(record, encoding='utf-8')\n"
        "    raise SystemExit(0)\n"
        "if cmd == 'pair':\n"
        "    print(f'Pairing code for {sub}: USR123')\n"
        "    raise SystemExit(0)\n",
    )
    login = tmp_path / "login"
    login.write_text("tester\nsecret\n", encoding="utf-8")
    login.chmod(0o600)
    set_windows_acl(login, private=True)
    monkeypatch.setattr(pairing, "login_file", lambda: login)

    codex_home = tmp_path / "scratch" / ".ragon"
    chat_dir = codex_home / "chat"
    chat_dir.mkdir(parents=True)
    # Stale Dec 4/5 state: bindings.json bound to ragon-node-deadbeef, auth.json missing.
    (chat_dir / "bindings.json").write_text(
        json.dumps(
            {
                "bindings": {
                    "telegram:42": {
                        "username": "ragon-node-deadbeef",
                        "key": "sk-ragon-stale",
                        "chat": "telegram:42",
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    assert pairing.is_bound(codex_home, "telegram", 42)
    assert not pairing.is_bound(codex_home, "telegram", 42, "tester")
    assert not pairing.has_served_account(codex_home)

    env = {"CODEX_HOME": str(codex_home), "RAGON_API_KEY": "sk-ragon-node-service"}
    user = pairing.prepare_home(ragon, codex_home, env, "telegram", 42, has_service_key=True)
    assert user == "tester"
    assert pairing.has_served_account(codex_home)
    assert not pairing.is_bound(codex_home, "telegram", 42)

    sent: list[str] = []
    pairing.pair(ragon, env, "telegram", sent.append, lambda seconds: bool(sent))
    assert sent == ["USR123"]

    # Once bound to `tester`, subsequent prepare_home runs keep the binding intact.
    (chat_dir / "bindings.json").write_text(
        json.dumps(
            {
                "bindings": {
                    "telegram:42": {
                        "username": "tester",
                        "key": "sk-ragon-good",
                        "chat": "telegram:42",
                    }
                }
            }
        ),
        encoding="utf-8",
    )
    assert (
        pairing.prepare_home(ragon, codex_home, env, "telegram", 42, has_service_key=True)
        == "tester"
    )
    assert pairing.is_bound(codex_home, "telegram", 42, "tester")


def _failing_suite(run, tmp_path, *texts):
    """A Telegram suite whose bot has sent `texts` since `began`, and that `began`."""
    began = time.monotonic()
    suite = telegram_suite.TelegramSuite(
        SimpleNamespace(listeners=[]), 1, 2, tmp_path, tmp_path, run
    )
    replies = [SimpleNamespace(text="an older answer", at=began - 1)]
    replies += [SimpleNamespace(text=text, at=began + 1) for text in texts]
    suite.tracker = SimpleNamespace(
        bot_messages=lambda topic, after: [m for m in replies if m.at >= after]
    )
    return suite, began


@pytest.mark.parametrize("ok", [False, True])
def test_a_failed_check_names_the_first_reply(tmp_path, monkeypatch, ok):
    """Bug #5397: six days of red checks, and no report said what the bridge had replied."""
    monkeypatch.setattr("mlive.paths.telegram_dir", lambda: tmp_path / "state")
    whole = "Ragon is not reachable right now:\nrequest timed out " + "x" * 600
    suite, began = _failing_suite(report.Run(), tmp_path, "Heard: the question", whole, "later")

    detail = suite.result(
        "voice note", "bridge", ok, began, "the answer does not say Paris", reply_to=(0, began)
    ).detail

    if ok:
        assert detail == "the answer does not say Paris"
        assert not (tmp_path / "state").exists()
    else:
        assert detail.startswith(
            "the answer does not say Paris; first reply: not reachable (timed out); "
        )
        assert "x" * 20 not in detail
        kept = tmp_path / "state" / "first-replies.txt"
        assert whole in kept.read_text()
        assert kept.stat().st_mode & 0o777 == 0o600


def test_a_notice_is_never_a_topics_answer(tmp_path, monkeypatch):
    monkeypatch.setattr("mlive.paths.telegram_dir", lambda: tmp_path / "state")
    run = report.Run()
    suite = telegram_suite.TelegramSuite(
        SimpleNamespace(listeners=[]), 1, 2, tmp_path, tmp_path, run
    )
    at = time.monotonic() + 1
    suite.driver = SimpleNamespace(send_text=lambda text, topic: at)
    suite.tracker.wait_answer = lambda topic, after: suite.tracker.bot_messages(topic, after)
    for ident, topic, body in (
        (1, 11, "(Ragon finished without writing an answer.)"),
        (2, 22, "The answer failed: provider error"),
    ):
        suite.tracker.messages[ident] = telegram_suite.Seen(
            ident,
            topic,
            True,
            at + ident,
            {"@type": "messageText", "text": {"text": body}},
            None,
        )
    suite.check_two_topics(11, 22)
    (result,) = run.results
    assert result.status == "fail"
    assert "topic 1 first reply: " in result.detail
    assert "topic 2 first reply: " in result.detail


@pytest.mark.parametrize("first_fails", [False, True])
def test_failure_diagnostic_is_correlated_and_body_free(tmp_path, monkeypatch, capsys, first_fails):
    live_run = _load_suite_run()
    state = tmp_path / "state"
    notices = []
    monkeypatch.setattr("mlive.paths.telegram_dir", lambda: state)
    monkeypatch.setattr(live_run.paths, "cache_dir", lambda: tmp_path / "cache")
    monkeypatch.setattr(live_run, "tested_build", lambda cache: {})
    monkeypatch.setattr(live_run.gate, "update_marker", lambda *args: live_run.MARKER_KEPT)
    monkeypatch.setattr(live_run, "NOTIFY", tmp_path)
    monkeypatch.setattr(live_run.subprocess, "run", lambda argv, **kw: notices.append(argv))

    first_reply = (
        "Ragon is not reachable right now: connection refused first-question-body"
        if first_fails
        else "bash zsh first-question-body"
    )
    second_reply = "Ragon is not reachable right now: request timed out second-question-body"

    def failing(run, *args):
        suite = telegram_suite.TelegramSuite(
            SimpleNamespace(listeners=[]), 1, 2, tmp_path, tmp_path, run
        )
        began = time.monotonic() + 1
        starts = {11: began, 22: began + 3}
        suite.driver = SimpleNamespace(send_text=lambda text, topic: starts[topic])
        suite.tracker.wait = lambda predicate, timeout: predicate()
        replies = [
            (11, 1, first_reply),
            (22, 2, "Ragon is not reachable right now: HTTP status 503 stale-reply-body"),
            (22, 4, "Heard: transcription-body"),
            (22, 5, second_reply),
            (22, 6, "later-reply-body"),
        ]
        for ident, (topic, delay, body) in enumerate(replies, 1):
            suite.tracker.messages[ident] = telegram_suite.Seen(
                ident,
                topic,
                True,
                began + delay,
                {"@type": "messageText", "text": {"text": body}},
                None,
            )
        suite.check_two_topics(11, 22)

    monkeypatch.setattr(live_run, "run_telegram", failing)
    assert live_run.run_suite("telegram", False, False, True, False) == 1

    reports = tmp_path / "cache" / "reports"
    json_report = (reports / "latest.json").read_text()
    assert "topic 2 first reply: not reachable (timed out)" in json_report
    assert ("topic 1 first reply: not reachable (refused)" in json_report) is first_fails
    assert "HTTP 503" not in json_report
    for output in (
        json_report,
        (reports / "latest.md").read_text(),
        capsys.readouterr().out,
        " ".join(notices[0][1:]),
    ):
        assert "-body" not in output
    kept = (state / "first-replies.txt").read_text()
    assert second_reply in kept
    assert (first_reply in kept) is first_fails
    assert all(
        body not in kept for body in ("stale-reply-body", "transcription-body", "later-reply-body")
    )


@pytest.mark.parametrize(
    ("reply", "label"),
    [
        ("Ragon is not reachable right now: Connection refused (os error 111)", "(refused)"),
        ("Ragon is not reachable right now: not signed in", "(not signed in)"),
        ("Ragon is not reachable right now: no model is served", "(no model)"),
        ("Ragon is not reachable right now: HTTP status 503 from x", "(HTTP 503)"),
        ("Ragon is not reachable right now: something else 4242", ""),
        (
            "Ragon is not reachable right now: thread/start.dynamicTools requires "
            "experimentalApi capability",
            "(capability not declared)",
        ),
        ("Ragon is not reachable right now: Server is draining; retry", "(draining)"),
    ],
)
def test_a_bridge_sentence_is_labelled_by_the_kind_of_its_error(reply, label):
    assert checks.reply_label(reply) == f"not reachable {label}".strip()


@pytest.mark.parametrize("check", ["rich answer", "long answer streams", "two topics", "voice"])
def test_a_red_check_names_the_refusal_that_came_instead_of_an_answer(tmp_path, monkeypatch, check):
    """Bug #5397: each check that waits for an answer says in the report why none came."""
    monkeypatch.setattr("mlive.paths.telegram_dir", lambda: tmp_path / "state")
    monkeypatch.setattr(telegram_suite.voice, "ensure_fixture", lambda cache: (tmp_path, 1))
    run = report.Run()
    suite, _ = _failing_suite(run, tmp_path)
    refusal = (
        "Ragon is not reachable right now: thread/start.dynamicTools requires experimentalApi "
        "capability for made-up-account"
    )
    content = {"@type": "messageText", "text": {"text": refusal}}
    reply = SimpleNamespace(text=refusal, kind="messageText", content=content)
    suite.tracker = SimpleNamespace(
        topics={},
        events=[],
        bot_messages=lambda topic, after: [reply],
        wait_answer=lambda topic, after: [reply],
        first_activity=lambda topic, after: 0.3,
        wait=lambda predicate, timeout: predicate(),
        pump=lambda seconds: None,
    )
    suite.driver = SimpleNamespace(
        send_text=lambda text, topic: time.monotonic(),
        send_voice=lambda path, duration, topic: time.monotonic(),
        topic_name=lambda topic: None,
    )
    {
        "rich answer": lambda: suite.check_rich(1),
        "long answer streams": lambda: suite.check_long_and_stop(1),
        "two topics": lambda: suite.check_two_topics(1, 2),
        "voice": lambda: suite.check_voice(1),
    }[check]()
    (result,) = run.results
    assert result.status == "fail"
    assert "first reply: not reachable (capability not declared); " in result.detail
    assert "made-up-account" not in result.detail


def test_any_other_reply_is_only_counted():
    other = "Your account's sessions do not run on this machine."
    assert checks.reply_label(other) == "another account"
    assert checks.reply_label("Paris, timed out") == "unknown notice of 16 characters"


# Made up: a token, a key, a pairing code and an account name, none of them real.
MARKERS = ("1234567:AAmadeUpToken", "sk-made-up-key-0001", "PAIR-7Q9Z-MADE", "made-up-account")


@pytest.mark.parametrize(
    "opening",
    ["Ragon is not reachable right now: refused for", "Hello", ""],
)
def test_no_secret_of_a_reply_leaves_in_a_report_the_console_or_the_notice(
    tmp_path, monkeypatch, capsys, opening
):
    live_run = _load_suite_run()
    state = tmp_path / "state"
    notices: list[list[str]] = []
    monkeypatch.setattr("mlive.paths.telegram_dir", lambda: state)
    monkeypatch.setattr(live_run.paths, "cache_dir", lambda: tmp_path / "cache")
    monkeypatch.setattr(live_run, "tested_build", lambda cache: {})
    monkeypatch.setattr(live_run.gate, "update_marker", lambda *args: live_run.MARKER_KEPT)
    monkeypatch.setattr(live_run, "NOTIFY", tmp_path)
    monkeypatch.setattr(live_run.subprocess, "run", lambda argv, **kw: notices.append(argv))
    whole = " ".join((opening, *MARKERS)).strip()

    def failing(run, *args):
        suite, began = _failing_suite(run, tmp_path, whole)
        suite.result("voice note", "bridge", False, began, "no answer", reply_to=(0, began))

    monkeypatch.setattr(live_run, "run_telegram", failing)

    assert live_run.run_suite("telegram", False, False, True, False) == 1

    reports = tmp_path / "cache" / "reports"
    outputs = {
        "json": (reports / "latest.json").read_text(),
        "markdown": (reports / "latest.md").read_text(),
        "console": capsys.readouterr().out,
        "notification": " ".join(notices[0][1:]),
    }
    for where, text in outputs.items():
        for marker in MARKERS:
            assert marker not in text, where
    assert whole in (state / "first-replies.txt").read_text()
    assert not any("first-replies" in p.name for p in reports.iterdir())


def test_the_kept_replies_are_of_this_run_only(tmp_path, monkeypatch):
    state = tmp_path / "state"
    monkeypatch.setattr("mlive.paths.telegram_dir", lambda: state)
    suite, began = _failing_suite(report.Run(), tmp_path, "the last run's")
    suite.result("voice note", "bridge", False, began, "no answer", reply_to=(0, began))
    (state / "first-replies.txt").chmod(0o644)

    suite, began = _failing_suite(report.Run(), tmp_path, "this run's")
    assert not (state / "first-replies.txt").exists()
    suite.result("voice note", "bridge", False, began, "no answer", reply_to=(0, began))
    suite.result("/night add", "bridge", False, began, "no answer", reply_to=(0, began))

    kept = state / "first-replies.txt"
    assert kept.read_text() == "== voice note\nthis run's\n== /night add\nthis run's\n"
    assert kept.stat().st_mode & 0o777 == 0o600


def _no_marker(*texts: str) -> None:
    for text in texts:
        for marker in MARKERS:
            assert marker not in text


SECRET = " ".join(MARKERS)


def _bot(text: str, **more: object) -> SimpleNamespace:
    return SimpleNamespace(
        text=text, at=time.monotonic() + 1, id=1, kind="messageText", content={}, **more
    )


def _buttons(*words: str) -> dict:
    return {
        "reply_markup": {
            "@type": "replyMarkupInlineKeyboard",
            "rows": [[{"text": word, "style": {}, "type": {}} for word in words]],
        }
    }


def _asking_suite(tmp_path, monkeypatch, messages):
    """A Telegram suite whose every question is answered by `messages`."""
    monkeypatch.setattr("mlive.paths.telegram_dir", lambda: tmp_path / "state")
    run = report.Run()
    suite, _ = _failing_suite(run, tmp_path)
    suite.tracker = SimpleNamespace(
        bot_messages=lambda topic, after: messages,
        wait_answer=lambda topic, at: messages,
        first_activity=lambda topic, at: None,
        wait=lambda done, timeout: done(),
        topics={},
    )
    suite.driver = SimpleNamespace(
        send_text=lambda text, topic=None: 0.0,
        send_voice=lambda path, duration, topic: 0.0,
        press=lambda message, word: None,
    )
    suite.ask = lambda prompt, topic: (messages, 0.0, None)
    return suite, run


def _rows(run: report.Run) -> str:
    """The rows without the fixed first-reply label (tested above)."""
    return report.to_json(run) + report.to_markdown(run)


def test_a_wrong_heard_line_is_not_quoted_by_telegram(tmp_path, monkeypatch):
    suite, run = _asking_suite(tmp_path, monkeypatch, [_bot(f"Heard: {SECRET}")])
    monkeypatch.setattr(voice, "ensure_fixture", lambda cache: (tmp_path / "v", 1))
    suite.check_voice(1)
    assert run.results[0].status == "fail"
    _no_marker(_rows(run))


@pytest.mark.parametrize("buttons", [(), (SECRET, "Cancel")])
def test_night_add_quotes_no_message_or_button_of_telegram(tmp_path, monkeypatch, buttons):
    said = SimpleNamespace(as_message=lambda: _buttons(*buttons))
    reply = _bot(SECRET, as_message=said.as_message)
    reply.id = 2
    suite, run = _asking_suite(tmp_path, monkeypatch, [reply, _bot(f"queued {SECRET}")])
    suite.approval = lambda topic, after: reply if buttons else None
    suite.closed = lambda message: False
    suite.check_night(1)
    assert run.results and run.results[0].status == "fail"
    _no_marker(_rows(run))


@pytest.mark.parametrize("check", ["check_typo", "check_hostile", "check_rich"])
def test_a_model_answer_is_not_quoted_by_telegram(tmp_path, monkeypatch, check):
    content = {
        "@type": "messageRichMessage",
        "message": {"blocks": [{"@type": "pageBlockPreformatted", "language": SECRET}]},
        "links": [{"@type": "richTextUrl", "url": f"javascript:{SECRET}"}],
    }
    answer = _bot(SECRET, as_message=dict)
    answer.content = content
    suite, run = _asking_suite(tmp_path, monkeypatch, [answer])
    suite.driver.topic_name = lambda topic: None
    suite.tracker.pump = lambda seconds: None
    getattr(suite, check)(1)
    assert run.results
    _no_marker(_rows(run))


class _SaidDevice:
    """A Signal device whose bridge answers every message with `notes`."""

    def __init__(self, *texts: str) -> None:
        self.notes = [SimpleNamespace(text=t, answered_at=None, edits=[], styles=[]) for t in texts]

    def send(self, text: str) -> float:
        return 0.0

    def send_voice(self, path: Path) -> float:
        return 0.0

    def since(self, after: float) -> list:
        return self.notes

    def wait(self, done, timeout: float) -> bool:
        return done()

    def wait_answer(self, after: float) -> list:
        return self.notes


@pytest.mark.parametrize(
    ("check", "said"),
    [
        ("check_voice", f"Heard: {SECRET}"),
        ("check_night", f"Night Shift? {SECRET}"),
        ("check_typo", SECRET),
    ],
)
def test_signal_quotes_no_message(tmp_path, monkeypatch, check, said):
    from mlive import signal_suite

    monkeypatch.setattr(voice, "ensure_fixture", lambda cache: (tmp_path / "v", 1))
    monkeypatch.setattr(signal_suite, "NIGHT_SHIFT", "Night Shift")
    run = report.Run()
    device = _SaidDevice(said)
    getattr(signal_suite.SignalSuite(device, tmp_path, tmp_path, run, False), check)()
    assert run.results
    _no_marker(_rows(run))


def test_the_stop_judgement_quotes_no_message():
    for wrote in (False, True):
        _no_marker(checks.stop_kept([SECRET, f"{SECRET} (stopped)"], wrote)[1])
        _no_marker(checks.stop_kept([SECRET], wrote)[1])


def test_the_debug_dumps_hold_texts_only_in_private_0600_files(tmp_path, monkeypatch):
    """`--debug` writes message texts to the private state folders, never beside the reports."""
    from mlive import signal_suite

    live_run = _load_suite_run()
    monkeypatch.setattr(live_run.paths, "telegram_dir", lambda: tmp_path / "telegram")
    monkeypatch.setattr(live_run.paths, "signal_dir", lambda: tmp_path / "signal")
    monkeypatch.setattr(live_run.paths, "cache_dir", lambda: tmp_path / "cache")
    monkeypatch.setattr(live_run, "tested_build", lambda cache: {})
    monkeypatch.setattr(live_run.gate, "update_marker", lambda *args: live_run.MARKER_KEPT)

    def telegram(run, cache, take_over, log, debug):
        suite, _ = _failing_suite(run, tmp_path)
        message = SimpleNamespace(
            id=1,
            topic=1,
            from_bot=True,
            kind="messageText",
            text=SECRET,
            edits=[],
            at=0.0,
            as_message=dict,
        )
        suite.tracker = SimpleNamespace(messages={1: message}, events=[], topics={})
        suite.dump(debug)

    def signal_half(run, cache, queue_night, debug):
        rpc = signal_suite.SignalRpc.__new__(signal_suite.SignalRpc)
        rpc.debug, rpc.lock, rpc.notes, rpc.order = debug, threading.Lock(), {}, []
        rpc._keep({"text": SECRET, "edit_of": None, "timestamp": 1, "styles": []})

    monkeypatch.setattr(live_run, "run_telegram", telegram)
    monkeypatch.setattr(live_run, "run_signal", signal_half)

    live_run.run_suite(None, False, False, False, True)

    for path in (tmp_path / "cache").rglob("*"):
        if path.is_file():
            _no_marker(path.read_text())
    for folder, pattern in (("telegram", "*-telegram.json"), ("signal", "*-signal.jsonl")):
        [kept] = (tmp_path / folder).glob(pattern)
        assert SECRET in kept.read_text()
        assert kept.stat().st_mode & 0o777 == 0o600


def test_a_run_blocked_in_set_up_keeps_no_replies_of_the_last_run(tmp_path, monkeypatch):
    live_run = _load_suite_run()
    state = tmp_path / "state"
    state.mkdir()
    old = state / "first-replies.txt"
    old.write_text(SECRET)
    monkeypatch.setattr(live_run.paths, "telegram_dir", lambda: state)
    monkeypatch.setattr(live_run.paths, "cache_dir", lambda: tmp_path / "cache")
    monkeypatch.setattr(live_run, "tested_build", lambda cache: {})
    monkeypatch.setattr(live_run.gate, "update_marker", lambda *args: live_run.MARKER_KEPT)

    def not_linked(*args):
        raise telegram_account.NeedsOwner("owner step: link the device")

    monkeypatch.setattr(telegram_account, "open_session", not_linked)

    assert live_run.run_suite("telegram", False, False, False, False) == 3
    assert not old.exists()
