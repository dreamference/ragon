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
from messenger_node import HOLD, TelegramApi

pytestmark = pytest.mark.installed_binary

# What a chat without a standing pairing reads, for a wrong code too.
NOT_PAIRED = "ragon pair telegram"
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


def ask(node, telegram, text="What is the capital of France?"):
    """One question from the phone, which must get the model's answer to that very question."""
    question = node.question(text)
    telegram.say(question)
    telegram.wait_for(node.reply_to(question))
    assert node.model_read(question.removeprefix("/desk "))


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
        node.pair("telegram", telegram)
        ask(node, telegram)
        ask(node, telegram, "And of Spain?")
        assert "no thread was opened" not in node.bridge_log()


def test_a_telegram_pairing_is_used_once_revoked_and_made_again(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        node.start_telegram(telegram, claim())
        first = node.code("telegram")
        telegram.say(first)
        telegram.wait_for("Paired to alice")
        telegram.say(f"/pair {first}", user=8)
        telegram.wait_for(NOT_PAIRED, user=8)
        ask(node, telegram)

        (binding,) = node.account("GET", "/ragon/v1/bindings")["bindings"]
        node.account("DELETE", f"/ragon/v1/bindings/{binding['id']}")
        # `ragon web` looks every 30 s whether an open link's key still stands (tracker #3635).
        node.wait_for_log("ragon web refused the bridge: HTTP error: 401")
        refused = node.question("Am I still paired?")
        telegram.say(refused)
        telegram.wait_for("")  # any word of the bridge
        assert not node.model_read(refused)
        telegram.say("/whoami")
        telegram.wait_for(NOT_PAIRED)

        expired = node.code("telegram")
        node.expire_codes()
        telegram.say(f"/pair {expired}")
        telegram.wait_for(NOT_PAIRED)
        telegram.say(f"/pair {node.code('telegram')}")
        telegram.wait_for("Paired to alice")
        ask(node, telegram)


def test_a_telegram_bridge_started_before_its_gate_answers_the_paired_chat(claim, tmp_path):
    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        bridge = node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        ask(node, telegram)
        bridge.close()
        telegram.forget_polls()
        pairing = (node.chat / "bindings.json").read_text()

        node.server.gate_open.clear()
        node.start_telegram(telegram, claim())
        telegram.wait_for_poll()
        node.server.gate_open.set()
        node.wait_for_log("the web gate answered after the bind")
        ask(node, telegram)
        assert (node.chat / "bindings.json").read_text() == pairing
        assert telegram.most_polls == 1, "two sessions asked Telegram for updates at once"


def test_the_app_server_takes_every_request_of_a_private_chat(claim, tmp_path):
    with messenger_node.running(claim, tmp_path, tap=True) as node, TelegramApi() as telegram:
        server = node.server
        bridge = node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)

        # The first question starts a thread, the second goes into its running turn.
        telegram.say(node.question(HOLD))
        assert server.held.wait(30), "the model was not asked"
        more = node.question("And of Spain?")
        telegram.say(more)
        node.wait_for_call("turn/steer")
        server.release.set()
        telegram.wait_for(node.reply_to(more))

        server.release.clear()
        server.held.clear()
        telegram.say(node.question(HOLD))
        assert server.held.wait(30), "the model was not asked"
        telegram.say("/stop")
        assert server.interrupted.wait(30), "the stopped answer went on"

        # A new bridge opens the thread it finds in its records.
        bridge.close()
        node.allow_desk_work(tmp_path / "desk")
        node.start_telegram(telegram, claim())
        ask(node, telegram)
        ask(node, telegram, "/desk List the folder.")

        assert {method for method, _, _ in node.tap.calls} >= PRIVATE_CHAT_REQUESTS
        refused = [(method, error) for method, _, error in node.tap.calls if error]
        assert not refused
