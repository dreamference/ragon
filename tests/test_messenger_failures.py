"""A question that gets no answer is told in the chat once, and why stands in the bridge's log.

Through the built `ragon`, with faults between its parts (`messenger_faults`); each case ends with a
question the model answers. The reason of tracker #5397 was written nowhere for a week. Run with
RAGON_MESSENGER_BIN pointing to a built release executable. Tracker #6864.
"""

import json
import re
import time

import messenger_node
import pytest
from messenger_faults import FailingModel, FaultTap, FaultyTelegram, VanishingModel
from messenger_node import FINISHED, NodeEndpoint, TelegramApi, rendered, until
from test_messenger_no_accounts import NUMBER, NoteToSelf, node_without_accounts

from dreamference.accounts.accounts_bindings import AccountsBindings

pytestmark = pytest.mark.installed_binary

PHONE = 7007007007
SECRET = FaultyTelegram.SECRET
REASON = "the app-server is draining"
FILE = "divorce papers.pdf"  # a refusal may name what the person works on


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


def tried(telegram, text):
    """The refused messages that held `text`."""
    messages = [body for method, body in list(telegram.refused) if method in FINISHED]
    return [body for body in messages if text in rendered(body)]


def words(telegram):
    """All that the chat shows."""
    return "\n".join(each.words for each in telegram.transcript(PHONE))


def check_log(node, line, question):
    """The bridge's log has `line` once, and nothing of the chat, its question or a credential."""
    log = node.bridge_log()
    keys = re.findall(r'"key":\s*"([^"]+)"', (node.chat / "bindings.json").read_text())
    assert keys, "no binding key to look for"
    private = [question, "capital of France", str(PHONE), TelegramApi.TOKEN, SECRET, *keys]
    private += [FILE, FaultyTelegram.REASON, FailingModel.REASON, node.reply_to(question)]
    assert not [each for each in private if each in log], "the log has private words"
    assert log.count(line) == 1, f"the log does not have {line!r} once"
    (whole,) = [each for each in log.splitlines() if line in each]
    assert len(whole) < 450, "the line has all that the other side said"


@pytest.mark.parametrize(
    ("method", "notice", "logged"),
    [
        ("thread/start", "Ragon is not reachable right now", "no thread was opened"),
        ("thread/resume", "Ragon is not reachable right now", "no thread was opened"),
        ("turn/start", "Could not start the answer", "the answer did not start"),
    ],
    ids=["thread/start", "thread/resume", "turn/start"],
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
        node.tap.refused[method] = f"{REASON}: {FILE}\nAuthorization: Bearer sk-ragon-{SECRET}"
        question = fail(node, telegram, notice)
        assert not node.model_read(question)
        node.tap.refused.clear()
        ask(node, telegram)
        check_log(node, f"ragon chat: telegram: {logged}: the server is draining", question)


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


def test_a_failure_telegram_does_not_deliver(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, FaultyTelegram() as telegram:
        node.start_telegram(telegram, claim())
        pair(node, telegram)
        ask(node, telegram)
        telegram.refuses = {"sendMessage"}
        node.server.RequestHandlerClass = FailingModel
        question = node.question()
        telegram.say(question, user=PHONE)
        notice = "The answer failed: "
        until(lambda: tried(telegram, notice), 60, "the bridge did not try to tell the failure")
        telegram.refuses = set()
        node.server.RequestHandlerClass = NodeEndpoint
        ask(node, telegram)
        assert len(tried(telegram, notice)) == 1, "the refused notice was tried again"
        assert notice not in words(telegram), "a refused notice was delivered"
        check_log(node, "Telegram refused a notice: [refused]", question)


def test_an_answer_telegram_does_not_deliver(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, FaultyTelegram() as telegram:
        node.start_telegram(telegram, claim())
        pair(node, telegram)
        ask(node, telegram)
        telegram.refuses = set(FINISHED)
        question = node.question()
        telegram.say(question, user=PHONE)
        line = "Telegram refused an answer: [refused]"
        node.wait_for_log("Telegram refused an answer: ")
        assert tried(telegram, node.reply_to(question)), "the bridge did not try the answer"
        telegram.refuses = set()
        ask(node, telegram)
        assert node.reply_to(question) not in words(telegram), "a refused answer was delivered"
        check_log(node, line, question)


def test_commands_and_menu_telegram_does_not_take(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, FaultyTelegram() as telegram:
        bridge = node.start_telegram(telegram, claim())
        pair(node, telegram)
        bridge.close()
        telegram.forget_polls()
        telegram.refuses = {"setMyCommands", "setChatMenuButton"}
        node.start_telegram(telegram, claim())
        question = node.question()
        telegram.say(question, user=PHONE)
        telegram.wait_for(node.reply_to(question), user=PHONE)
        assert {method for method, _ in telegram.refused} == telegram.refuses
        for what in ("commands", "menu button"):
            check_log(node, f"Telegram refused the {what}: [refused]", question)


def test_a_signal_status_that_cannot_be_written(claim, tmp_path):
    with node_without_accounts(claim, tmp_path) as node:
        signal = NoteToSelf(node, tmp_path / "signal")
        signal.set_up()
        status = signal.folder / "status.json"
        status.mkdir()  # no file can take the place of a folder
        signal.start()
        asked = signal.ask()

        def unwritten():
            log = (node.home / "serve.log").read_text()
            return [each for each in log.splitlines() if "could not write its status" in each]

        until(unwritten, 30, "the unwritten status was not logged")
        signal.ask([asked])
        time.sleep(11)  # the bridge writes its status every 5 s: two more that fail
        log = (node.home / "serve.log").read_text()
        told = unwritten()
        assert len(told) == 1, f"the unwritten status was not logged exactly once: {told!r}"
        assert asked not in log and str(node.home) not in told[0]
        status.rmdir()
        until(status.is_file, 30, "the status was not written once it could be")


def test_an_answer_signal_does_not_deliver(claim, tmp_path):
    with node_without_accounts(claim, tmp_path) as node:
        signal = NoteToSelf(node, tmp_path / "signal")
        signal.set_up()
        signal.start()
        signal.ask()
        refuses = signal.folder / "refuses"
        refuses.touch()  # signal-cli refuses every message from here on, and quotes it
        question = node.question()
        signal.say(question)
        answer = node.reply_to(question)
        until(lambda: any(answer in each for each in signal.sent()), 60, "no answer was tried")
        status = signal.folder / "status.json"
        told = "could not send to Signal: "
        until(lambda: status.is_file() and told in status.read_text(), 30, "no refusal in status")
        log = (node.home / "serve.log").read_text()
        assert told in log, "the refused answer is not in the log"
        for where, text in (("log", log), ("status", status.read_text())):
            private = [question, answer, NUMBER, "capital of France", SECRET]
            assert not [each for each in private if each in text], f"the {where} has private words"
        # The chat is told of it last; only then does signal-cli take messages again.
        part = "Part of the answer above could not be delivered."
        until(lambda: any(part in each for each in signal.sent()), 60, "the chat was not told")
        refuses.unlink()
        question = node.question()
        signal.say(question)
        answer = node.reply_to(question)
        until(lambda: any(answer in each for each in signal.sent()), 60, "no answer afterwards")


def test_an_old_signal_status_does_not_read_as_running(claim, tmp_path):
    with node_without_accounts(claim, tmp_path) as node:
        signal = NoteToSelf(node, tmp_path / "signal")
        signal.set_up()
        # The service runs, says systemd; what the bridge does in it only its status tells.
        systemctl = tmp_path / "bin" / "systemctl"
        systemctl.parent.mkdir()
        systemctl.write_text("#!/bin/sh\nexit 0\n")
        systemctl.chmod(0o755)
        node.env["PATH"] = f"{systemctl.parent}:{node.env['PATH']}"
        bridge = signal.start()
        status = signal.folder / "status.json"
        until(status.is_file, 30, "the bridge wrote no status")

        def shown():
            return signal.bridge.ragon("status", "--runtime", str(signal.folder)).splitlines()[0]

        assert shown() == "Ragon over Signal: running"
        bridge.close()
        old = json.loads(status.read_text())
        old |= {"running": True, "updatedMs": int(time.time() * 1000) - 10 * 60_000}
        status.write_text(json.dumps(old))
        assert "running" not in shown(), (
            "a status of ten minutes ago is shown as the bridge's own now"
        )
        assert "10 min" in shown(), "how old the status is, is not shown"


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
