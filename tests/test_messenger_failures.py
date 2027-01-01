"""A question that gets no answer is told in the chat once, and why stands in the bridge's log.

Through the built `ragon`, with faults between its parts (`messenger_faults`); each case ends with a
question the model answers. The reason of tracker #5397 was written nowhere for a week. Run with
RAGON_MESSENGER_BIN pointing to a built release executable. Tracker #6864.
"""

import json
import re

import messenger_node
import pytest
from messenger_faults import FailingModel, FaultTap, FaultyTelegram, VanishingModel
from messenger_node import NodeEndpoint, TelegramApi

from dreamference.accounts.accounts_bindings import AccountsBindings

pytestmark = pytest.mark.installed_binary

PHONE = 7007007007
NOT_LOGGED = pytest.mark.xfail(
    strict=True, reason="bug #6864: the bridge's log has no reason for a question without an answer"
)
SECRET = "hunter2hunter2hunter2"
REASON = "the app-server is draining"


def pair(node, telegram):
    telegram.say(node.code("telegram"), user=PHONE)
    telegram.wait_for("Paired to alice", user=PHONE)


def ask(node, telegram):
    question = node.question()
    telegram.say(question, user=PHONE)
    telegram.wait_for(node.reply_to(question), user=PHONE)
    assert node.model_read(question)


def fail(node, telegram, notice, seconds=60):
    """A question that must end in one `notice` in the chat; returns the question."""
    before = len(telegram.sent)
    question = node.question()
    telegram.say(question, user=PHONE)
    telegram.wait_for(notice, user=PHONE, seconds=seconds)
    told = [body for _, body in telegram.sent[before:] if notice in json.dumps(body)]
    assert len(told) == 1, "the failure was not told exactly once"
    return question


def check_log(node, line, question):
    """The bridge's log has `line` once, and nothing of the chat, its question or a credential."""
    log = node.bridge_log()
    keys = re.findall(r'"key":\s*"([^"]+)"', (node.chat / "bindings.json").read_text())
    assert keys, "no binding key to look for"
    private = [question, "capital of France", str(PHONE), TelegramApi.TOKEN, SECRET, *keys]
    assert not [each for each in private if each in log], "the log has private words"
    assert log.count(line) == 1, f"the log does not have {line!r} once"


@pytest.mark.parametrize(
    ("method", "notice", "logged"),
    [
        ("thread/start", "Ragon is not reachable right now", "no thread was opened"),
        ("thread/resume", "Ragon is not reachable right now", "no thread was opened"),
        pytest.param(
            "turn/start", "Could not start the answer", "the answer did not start", marks=NOT_LOGGED
        ),
    ],
)
def test_a_request_the_app_server_refuses(claim, tmp_path, method, notice, logged):
    with messenger_node.running(claim, tmp_path, tap=FaultTap) as node, TelegramApi() as telegram:
        bridge = node.start_telegram(telegram, claim())
        pair(node, telegram)
        if method == "thread/resume":
            ask(node, telegram)
            bridge.close()
            telegram.forget_polls()
            node.start_telegram(telegram, claim())
        node.tap.refused[method] = f"{REASON}\nAuthorization: Bearer sk-ragon-{SECRET}"
        question = fail(node, telegram, notice)
        assert not node.model_read(question)
        node.tap.refused.clear()
        ask(node, telegram)
        check_log(node, f"ragon chat: telegram: {logged}: {REASON}", question)


@NOT_LOGGED
@pytest.mark.parametrize("model", [FailingModel, VanishingModel])
def test_an_answer_that_fails(claim, tmp_path, model):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        node.start_telegram(telegram, claim())
        pair(node, telegram)
        node.server.RequestHandlerClass = model
        question = fail(node, telegram, "The answer failed: ")
        node.server.RequestHandlerClass = NodeEndpoint
        ask(node, telegram)
        check_log(node, "ragon chat: telegram: the answer failed: ", question)


@NOT_LOGGED
def test_a_failure_telegram_does_not_deliver(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, FaultyTelegram() as telegram:
        node.start_telegram(telegram, claim())
        pair(node, telegram)
        telegram.fault = telegram.REFUSES_NOTICES
        node.server.RequestHandlerClass = FailingModel
        question = fail(node, telegram, "The answer failed: ")
        telegram.fault = None
        node.server.RequestHandlerClass = NodeEndpoint
        ask(node, telegram)
        check_log(node, f"Telegram refused a notice: {telegram.REFUSES_NOTICES}", question)


@NOT_LOGGED
def test_a_chat_of_an_account_that_does_not_run_here(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        node.code("telegram")  # the first `ragon pair` tells the bridge where the accounts are
        store = node.server.store
        bob = store.create_user("bob", messenger_node.PASSWORD)
        code = AccountsBindings(store).create_code(bob["user_id"], "telegram")["code"]
        node.start_telegram(telegram, claim())
        telegram.say(code, user=PHONE)
        telegram.wait_for("Paired to bob", user=PHONE)
        question = node.question()
        telegram.say(question, user=PHONE)
        telegram.wait_for("account", user=PHONE)
        assert not node.model_read(question)
        # The chat of an account that does run here is still answered.
        node.pair("telegram", telegram)
        other = node.question()
        telegram.say(other)
        telegram.wait_for(node.reply_to(other))
        check_log(node, "ragon chat: ragon web refused a paired chat's link", question)
