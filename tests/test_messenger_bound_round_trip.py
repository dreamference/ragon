"""A paired chat on a node with accounts, through the real bridge, web server and app-server.

The accounts service is the real one with a store of its own; the messenger and the model are
stand-ins (`messenger_node`). On such a node the bridge reaches `ragon web` with the chat's binding
key, on a link of its own, which `test_messenger_round_trip.py` does not use. In 0.9.11.1 both links
had every question refused (tracker #5397). Run with RAGON_MESSENGER_BIN pointing to a built release
executable. Tracker #6858.
"""

import json

import messenger_node
import pytest
import test_messenger_round_trip as round_trip
from messenger_node import HOLD, TelegramApi, until

pytestmark = pytest.mark.installed_binary

PHONE, OTHER_PHONE = 7, 8
# What a chat without a standing pairing reads, for a wrong code too.
NOT_PAIRED = (
    "This telegram chat is not paired to a Ragon account. On a machine where you are signed in to "
    "Ragon, run `ragon pair telegram`, then send me the code it shows."
)
GATE_ANSWERED = "the web gate answered after the bind"
PAIRED = "Paired to alice on box."
# A chat whose pairing was revoked reads this for a question (tracker #6918).
REVOKED = (
    "Ragon's web server did not say whether this thread is air-gapped, so nothing was sent. "
    "Try again in a moment."
)
# Every request of a private chat's bridge that the app-server answers.
PRIVATE_CHAT_REQUESTS = {
    "initialize",
    "thread/start",
    "thread/name/set",
    "thread/resume",
    "turn/start",
    "turn/steer",
    "turn/interrupt",
}


def ask(node, telegram, text="What is the capital of France?", *, user=PHONE):
    """One question from the phone, which must get the model's answer to that very question."""
    question = node.question(text)
    telegram.say(question, user=user)
    telegram.wait_for(node.reply_to(question), user=user)
    assert node.model_read(question.removeprefix("/desk "))
    return question


def words(telegram, user=PHONE):
    """What the chat of `user` read, in order; the help after a pairing is left out."""
    said = telegram.transcript(user)
    assert all(each.topic is None for each in said)
    return [each.words.partition(" Send a message to start.")[0] for each in said]


def test_a_paired_matrix_chat_gets_the_models_answer(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node:
        server = node.server
        state = {"rooms": {round_trip.PHONE: round_trip.ROOM}, "next_batch": "initial"}
        (node.chat / "matrix-state.json").write_text(json.dumps(state))
        homeserver = f"http://127.0.0.1:{server.server_port}"
        setup = {"homeserver": homeserver, "server_name": "example.test", "user_id": round_trip.BOT}
        setup |= {"access_token": "fixture", "allowed": [round_trip.PHONE]}
        (node.chat / "matrix.json").write_text(json.dumps(setup))
        node.start_bridge()
        server.inbox.put((1, node.code("matrix")))
        assert server.outbox.get(timeout=30)["body"].startswith("Paired to alice")
        question = node.question()
        server.inbox.put((2, question))
        assert round_trip.answer_from_phone(server, 30) == node.reply_to(question)
        assert node.model_read(question)


def test_a_paired_telegram_chat_gets_the_models_answer(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        node.start_telegram(telegram, claim())
        asked = {}
        for user in (PHONE, OTHER_PHONE):
            telegram.say(node.code("telegram"), user=user)
            telegram.wait_for(PAIRED, user=user)
            asked[user] = [ask(node, telegram, user=user)]
        for user in (PHONE, OTHER_PHONE):
            asked[user].append(ask(node, telegram, "And of Spain?", user=user))
            assert node.web_checked(node.binding_key(f"telegram:{user}"))
        for user, questions in asked.items():
            assert words(telegram, user) == [PAIRED, *map(node.reply_to, questions)]
        assert "no thread was opened" not in node.bridge_log()


def bindings(node):
    """The chats that the accounts service has as the signed-in user's, with their bindings' ids."""
    bound = node.account("GET", "/ragon/v1/bindings")["bindings"]
    return {f"{each['chat_kind']}:{each['chat_identity']}": each["id"] for each in bound}


def test_a_telegram_pairing_is_used_once_revoked_and_made_again(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        node.start_telegram(telegram, claim())
        code = node.code("telegram")
        telegram.say(code)
        telegram.wait_for(PAIRED)
        first = bindings(node)
        assert list(first) == ["telegram:7"]
        telegram.say(f"/pair {code}", user=OTHER_PHONE)
        telegram.wait_for(NOT_PAIRED, user=OTHER_PHONE)
        assert bindings(node) == first, "a used code made a binding"
        answered = ask(node, telegram)
        old_key = node.binding_key("telegram:7")
        assert node.web_checked(old_key)

        node.account("DELETE", f"/ragon/v1/bindings/{first['telegram:7']}")
        assert not bindings(node)
        # `ragon web` looks every 30 s whether an open link's key still stands (tracker #3635).
        node.wait_for_log("ragon web refused the bridge: HTTP error: 401")
        refused = node.question("Am I still paired?")
        telegram.say(refused)
        telegram.wait_for(REVOKED)
        # The bridge answers a chat in order: after this nothing of the question is on its way.
        telegram.say("/whoami")
        telegram.wait_for(NOT_PAIRED)
        assert not node.model_read(refused)

        expired = node.code("telegram")
        node.expire_codes()
        telegram.say(f"/pair {expired}")
        telegram.wait_for(NOT_PAIRED)
        assert not bindings(node), "an expired code made a binding"
        telegram.say(f"/pair {node.code('telegram')}")
        telegram.wait_for(PAIRED)
        assert list(bindings(node)) == ["telegram:7"]
        again = ask(node, telegram)
        assert node.binding_key("telegram:7") != old_key
        assert node.web_checked(node.binding_key("telegram:7"))
        assert not node.model_read(refused)
        told = [PAIRED, node.reply_to(answered), REVOKED, NOT_PAIRED, NOT_PAIRED]
        assert words(telegram) == [*told, PAIRED, node.reply_to(again)]
        assert words(telegram, OTHER_PHONE) == [NOT_PAIRED]


def test_the_supervised_telegram_bridge_goes_on_once_its_late_gate_answers(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        node.server.gate_open.clear()
        with node.supervising_telegram(telegram, claim(), claim()) as bridge:
            check_late_gate(node, telegram, bridge)


def check_late_gate(node, telegram, bridge):
    # Nobody is paired yet, so the gate's answer starts the session again, in the middle of a poll.
    telegram.wait_for_steady_poll()
    assert "the web gate answered" not in bridge.log()
    node.server.gate_open.set()
    until(lambda: GATE_ANSWERED in bridge.log(), 60, "the bridge did not ask the gate again")
    telegram.wait_for_steady_poll()
    assert telegram.most_polls == 1, "two sessions asked Telegram for updates at once"
    node.pair("telegram", telegram)
    first = ask(node, telegram)
    pairing = (bridge.folder / "bindings.json").read_text()
    assert not (node.chat / "bindings.json").exists(), "the bridge left its own folder"

    # With a binding it answers before the gate does, and the gate's answer takes nothing away.
    bridge.stop()
    telegram.forget_polls()
    node.server.gate_open.clear()
    bridge.start()
    open_question = node.question(HOLD)
    telegram.say(open_question)
    assert node.server.held.wait(30), "the model was not asked"
    node.server.gate_open.set()
    until(lambda: bridge.log().count(GATE_ANSWERED) == 2, 60, "the bridge did not ask again")
    telegram.wait_for_steady_poll()
    node.server.release.set()
    telegram.wait_for(node.reply_to(open_question))
    last = ask(node, telegram)
    assert (bridge.folder / "bindings.json").read_text() == pairing
    assert node.web_checked(node.binding_key("telegram:7", bridge.folder))
    assert telegram.most_polls == 1, "two sessions asked Telegram for updates at once"
    answers = [node.reply_to(question) for question in (first, open_question, last)]
    assert words(telegram) == [PAIRED, *answers]


def check_desk_turn(tap, task, desk):
    """`task` ran in a thread in the folder `desk` that asks the user, without its command word."""
    thread, turn = tap.turn(task)
    start = tap.start_of(thread).params
    assert (start["cwd"], start["sandbox"]) == (str(desk), "workspace-write")
    assert (start["approvalPolicy"], start["approvalsReviewer"]) == ("on-request", "user")
    (asked,) = tap.on(thread, "turn/start")
    assert [part["text"] for part in asked.params["input"]] == [task.removeprefix("/desk ")]
    assert asked.params["sandboxPolicy"]["type"] == "workspaceWrite"
    assert tap.wait_for_end(thread, turn) == "completed"


def test_the_app_server_takes_every_request_of_a_private_chat(claim, tmp_path):
    with messenger_node.running(claim, tmp_path, tap=True) as node, TelegramApi() as telegram:
        server, tap = node.server, node.tap
        bridge = node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)

        # The first question starts a thread, the second goes into its running turn.
        first = node.question(HOLD)
        telegram.say(first)
        assert server.held.wait(30), "the model was not asked"
        more = node.question("And of Spain?")
        telegram.say(more)
        node.wait_for_call("turn/steer")
        server.release.set()
        telegram.wait_for(node.reply_to(more))
        thread, turn = tap.turn(first)
        (steer,) = tap.on(thread, "turn/steer")
        assert steer.params["expectedTurnId"] == turn
        assert [part["text"] for part in steer.params["input"]] == [more]
        assert not tap.start_of(thread).error
        assert tap.on(thread, "thread/name/set")
        assert tap.wait_for_end(thread, turn) == "completed"

        server.release.clear()
        server.held.clear()
        stopped = node.question(HOLD)
        telegram.say(stopped)
        assert server.held.wait(30), "the model was not asked"
        telegram.say("/stop")
        telegram.wait_for("Stopped.")
        same, turn = tap.turn(stopped)
        assert same == thread
        (interrupt,) = tap.on(thread, "turn/interrupt")
        assert interrupt.params["turnId"] == turn
        assert tap.wait_for_end(thread, turn) == "interrupted"
        held = messenger_node.QUESTION_ID.search(stopped)[0]
        until(lambda: server.broken == [held], 30, "the stopped answer went on")

        # A new bridge opens the thread it finds in its records.
        bridge.close()
        resumed = len(tap.on(thread, "thread/resume"))
        desk = tmp_path / "desk"
        node.allow_desk_work(desk)
        node.start_telegram(telegram, claim())
        after = ask(node, telegram)
        assert tap.turn(after)[0] == thread
        assert len(tap.on(thread, "thread/resume")) > resumed

        task = ask(node, telegram, "/desk List the folder.")
        assert tap.turn(task)[0] != thread
        check_desk_turn(tap, task, desk)
        tap.check()
        assert {call.method for call in tap.log} >= PRIVATE_CHAT_REQUESTS
        answers = [node.reply_to(more), "Stopped.", node.reply_to(after), node.reply_to(task)]
        assert words(telegram) == [PAIRED, *answers]
