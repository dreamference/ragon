"""Stop from the phone ends the model's answer in the middle and keeps what was written.

The model writes its first words and waits; the case stops it there, so a fast answer cannot hide a
stop that does nothing. Paired chats on a node with accounts, through the built bridge, web server and
app-server. Run with RAGON_MESSENGER_BIN pointing to a built release executable, `ragon-signal` beside
it. Tracker #6865.
"""

import json

import messenger_people as people
import pytest
from messenger_node import HOLD, until
from messenger_people import first_words

pytestmark = pytest.mark.installed_binary


def wait_until_closed(node, question):
    """Until the app-server closed the model's stream of `question`."""
    asked = people.question_id(question)
    until(lambda: asked in node.server.closed, 30, "the stopped answer went on at the model")


@pytest.mark.parametrize("way", ["button", "command"])
def test_stop_on_telegram_ends_the_answer_in_its_topic(claim, tmp_path, way):
    with people.running(claim, tmp_path) as node, people.Telegram() as telegram:
        node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        topic = telegram.place(telegram.PHONE, 77)
        question = node.question(HOLD)
        telegram.say(question, **topic)
        draft = telegram.wait_for_draft(first_words(question))
        assert draft["message_thread_id"] == 77 and draft["can_stop"]
        if way == "button":
            telegram.press_stop(draft)
        else:
            telegram.say("/stop", **topic)
        wait_until_closed(node, question)
        kept = telegram.wait_for(first_words(question))
        assert "stopped" in json.dumps(kept) and kept["message_thread_id"] == 77

        drafts = len(telegram.drafts(first_words(question)))
        after = node.question(HOLD)
        telegram.say(after, **topic)
        fresh = telegram.wait_for_draft(first_words(after))
        assert fresh["message_thread_id"] == 77 and fresh["draft_id"] != draft["draft_id"]
        node.server.release.set()
        whole = telegram.wait_for(first_words(after))
        assert node.reply_to(after) in json.dumps(whole) and whole["message_thread_id"] == 77
        assert len(telegram.drafts(first_words(question))) == drafts, "the stopped draft went on"
        assert not telegram.finished(node.reply_to(question)), "the rest of the answer came"


@pytest.mark.parametrize("delivery", ["messages", "edit"])
def test_stop_on_signal_ends_the_answer(claim, tmp_path, delivery):
    with people.running(claim, tmp_path) as node, people.Signal(tmp_path / "signal") as signal:
        signal.start(node, delivery)
        question = node.question(HOLD)
        signal.say(question)
        if delivery == "edit":  # the other way shows nothing before the end
            signal.wait_for(first_words(question))
        until(lambda: node.server.waiting, 30, "the model was not asked")
        signal.say("/stop")
        signal.wait_for("Stopped.")
        wait_until_closed(node, question)
        if delivery == "edit":  # words that were on the phone stay, marked
            assert first_words(question) in signal.wait_for("(stopped)")["message"]

        node.server.release.set()
        after = node.question()
        signal.say(after)
        signal.wait_for(node.reply_to(after))
        assert node.reply_to(question) not in json.dumps([sent["message"] for sent in signal.sent])


def test_stop_on_matrix_ends_the_answer(claim, tmp_path):
    with people.running(claim, tmp_path) as node:
        matrix = people.start_matrix(node)
        question = node.question(HOLD)
        matrix.say(question)
        until(lambda: node.server.waiting, 30, "the model was not asked")
        matrix.say("/stop")
        wait_until_closed(node, question)
        _, kept = matrix.wait_for(first_words(question))
        assert "stopped" in kept["body"]

        node.server.release.set()
        after = node.question()
        matrix.say(after)
        matrix.wait_for(node.reply_to(after))
        assert not matrix.shown(node.reply_to(question)), "the rest of the answer came"
