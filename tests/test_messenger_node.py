"""The checks of the messenger release tests' stand-ins (`messenger_node`), without a built Ragon.

Each case plays a bridge that does one thing wrong, which the release tests must not pass. Tracker #6858.
"""

import json
import socket
import urllib.error
import urllib.request
from contextlib import suppress
from pathlib import Path
from queue import Queue
from tempfile import TemporaryDirectory
from threading import Event, Thread, Timer
from types import SimpleNamespace

import pytest
from messenger_node import (
    USER,
    AppServerTap,
    Check,
    MessengerNode,
    NodeEndpoint,
    TelegramApi,
    until,
)
from messenger_people import Telegram
from test_messenger_round_trip import endpoint

PHONE, OTHER = 7, 8
TOPIC, OTHER_TOPIC = 71, 72
REFUSED = (AssertionError, pytest.fail.Exception)


def call(api, method, **body):
    """One call of a bridge; the status and the answer."""
    request = urllib.request.Request(
        f"{api.root}/bot{api.TOKEN}/{method}",
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as answer:
            return answer.status, json.loads(answer.read())
    except urllib.error.HTTPError as refused:
        return refused.code, json.loads(refused.read())


def rich(text):
    return {"rich_message": {"blocks": [{"type": "paragraph", "text": text}]}}


def asked(api, *, user=PHONE, **fields):
    """A question typed on the phone, and the model's answer to it."""
    question = MessengerNode.question()
    api.say(question, user=user, **fields)
    return question, MessengerNode.reply_to(question)


def in_topic(topic):
    return {"is_topic_message": True, "message_thread_id": topic}


@pytest.mark.parametrize("shape", ["rich", "html", "plain"])
def test_the_whole_answer_in_its_topic_is_taken(shape):
    with TelegramApi() as api:
        _, answer = asked(api, **in_topic(TOPIC))
        body = {"rich": rich(answer), "html": {"text": answer, "parse_mode": "HTML"}}.get(
            shape, {"text": answer}
        )
        method = "sendRichMessage" if shape == "rich" else "sendMessage"
        call(api, method, chat_id=PHONE, message_thread_id=TOPIC, **body)
        assert api.wait_for(answer, seconds=2)["message_thread_id"] == TOPIC
        assert api.transcript() == [(PHONE, TOPIC, answer)]


@pytest.mark.parametrize("place", [{}, {"message_thread_id": OTHER_TOPIC}])
def test_an_answer_in_another_topic_is_not_taken(place):
    with pytest.raises(REFUSED), TelegramApi() as api:
        api.say("An earlier word.", **in_topic(OTHER_TOPIC))
        _, answer = asked(api, **in_topic(TOPIC))
        call(api, "sendMessage", chat_id=PHONE, text=answer, **place)
        api.wait_for(answer, seconds=1)


def test_an_answer_in_a_topic_nobody_opened_is_not_taken():
    with pytest.raises(REFUSED), TelegramApi() as api:
        _, answer = asked(api)
        call(api, "sendMessage", chat_id=PHONE, text=answer, message_thread_id=TOPIC)
        api.wait_for(answer, seconds=1)


@pytest.mark.parametrize(
    "body",
    [
        {"text": "Could not send this: {}"},
        {"text": "{} {}"},
        {"text": "Something else.", "reply_markup": {"text": "{}"}},
    ],
    ids=["in an error", "twice", "in another field"],
)
def test_the_words_of_an_answer_elsewhere_are_not_an_answer(body):
    with pytest.raises(REFUSED), TelegramApi() as api:
        _, answer = asked(api)
        call(
            api, "sendMessage", chat_id=PHONE, **json.loads(json.dumps(body).replace("{}", answer))
        )
        api.wait_for(answer, seconds=1)


def test_a_failure_is_not_taken_for_any_word_of_the_bridge():
    with pytest.raises(REFUSED), TelegramApi() as api:
        api.say("Hello")
        call(api, "sendMessage", chat_id=PHONE, text="The accounts could not be read.")
        api.wait_for("accounts", seconds=1)


@pytest.mark.parametrize("right_first", [True, False])
def test_a_copy_of_an_answer_in_another_chat_fails_the_test(right_first):
    with pytest.raises(REFUSED), TelegramApi() as api:
        api.say("Hello", user=OTHER)
        _, answer = asked(api)
        for chat in (PHONE, OTHER) if right_first else (OTHER, PHONE):
            call(api, "sendMessage", chat_id=chat, text=answer)
        api.wait_for(answer, seconds=1)


def test_a_draft_in_another_chat_fails_the_test():
    with pytest.raises(REFUSED), TelegramApi() as api:
        question, answer = asked(api)
        call(api, "sendMessageDraft", chat_id=OTHER, text=question)
        call(api, "sendMessage", chat_id=PHONE, text=answer)
        api.wait_for(answer, seconds=1)


def test_two_chats_are_read_in_any_order():
    with TelegramApi() as api:
        answers = {user: asked(api, user=user)[1] for user in (PHONE, OTHER)}
        for user in (OTHER, PHONE):
            call(api, "sendMessage", chat_id=user, text=answers[user])
        for user in (PHONE, OTHER):
            api.wait_for(answers[user], user=user, seconds=2)
        assert api.transcript(OTHER) == [(OTHER, None, answers[OTHER])]


class OtherMessenger:
    """A stand-in without topics that reads like `TelegramApi` and has an `opened` of its own."""

    wait_for = TelegramApi.wait_for

    def __init__(self, body):
        self.messages = Queue()
        self.messages.put(body)

    def opened(self):
        return True


def test_the_stand_in_of_another_messenger_reads_its_answers_too():
    question = MessengerNode.question()
    body = {"chat_id": 7, "text": MessengerNode.reply_to(question)}
    assert OtherMessenger(body).wait_for(body["text"], seconds=1) == body


def test_the_sender_of_a_group_message_is_not_its_destination():
    group = {"chat": {"id": -1001, "type": "supergroup"}}
    with pytest.raises(REFUSED), TelegramApi() as api:
        _, answer = asked(api, **group)
        assert api.heard[-1][:2] == (PHONE, -1001)
        call(api, "sendMessage", chat_id=PHONE, text=answer)
        api.wait_for(answer, seconds=1)


def test_a_message_without_words_is_refused_as_at_telegram():
    with TelegramApi() as api:
        status, _ = call(api, "sendMessage", chat_id=PHONE, text="")
        assert status == 400 and api.messages.empty()


def test_a_message_that_telegram_turns_down_is_not_on_the_phone():
    with Telegram() as api:
        api.refuses = lambda _method, body: "card" in json.dumps(body)
        assert call(api, "sendMessage", chat_id=PHONE, text="a card")[0] == 400
        assert call(api, "sendMessage", chat_id=PHONE, text="a notice")[0] == 200
        assert api.messages.get(timeout=5)["text"] == "a notice"
        assert [body["text"] for body in api.finished("")] == ["a notice"]


def test_two_sessions_that_poll_at_once_are_counted():
    with TelegramApi() as api:
        polls = [Thread(target=call, args=(api, "getUpdates")) for _ in range(2)]
        for poll in polls:
            poll.start()
        for poll in polls:
            poll.join()
        assert api.most_polls == 2


def test_a_session_that_gave_its_poll_up_is_not_counted():
    with TelegramApi() as api:
        given_up = socket.create_connection(("127.0.0.1", api.server_port))
        head = f"GET /bot{api.TOKEN}/getUpdates HTTP/1.1\r\nHost: localhost\r\n\r\n"
        given_up.sendall(head.encode())
        until(lambda: api.polls, 5, "the poll did not come")
        given_up.close()
        call(api, "getUpdates")
        assert api.most_polls == 1


THREAD, OTHER_THREAD = "thread-1", "thread-2"


@pytest.fixture
def exchange(tmp_path):
    """An `AppServerTap` and a way to pass it one message of one connection."""
    tap = AppServerTap(tmp_path / "front", tmp_path / "upstream")
    waiting = {}
    return tap, lambda message, *, asks: tap.note(message, waiting, asks)


def request(number, method="turn/steer", thread=THREAD, **params):
    return {"id": number, "method": method, "params": {"threadId": thread, **params}}


def test_a_later_request_that_nobody_answers_fails_the_check(exchange):
    tap, note = exchange
    note(request(1), asks=True)
    note({"id": 1, "result": {}}, asks=False)
    tap.check(0)
    note(request(2), asks=True)
    with pytest.raises(REFUSED, match="no answer came"):
        tap.check(0)


@pytest.mark.parametrize(
    "reply", [{}, {"result": None}, {"error": None}, {"error": {"message": "no"}}]
)
def test_a_reply_without_a_result_is_a_failure(exchange, reply):
    tap, note = exchange
    note(request(1), asks=True)
    note({"id": 1, **reply}, asks=False)
    with pytest.raises(REFUSED):
        tap.check(0)
    ((_, _, error),) = tap.calls
    assert error


def test_a_request_about_another_thread_is_told_apart(exchange):
    tap, note = exchange
    question = MessengerNode.question()
    note(request(1, "turn/start", input=[{"text": question}]), asks=True)
    note({"id": 1, "result": {"turn": {"id": "turn-1"}}}, asks=False)
    note(request(2, "turn/interrupt", OTHER_THREAD), asks=True)
    note({"id": 2, "result": {}}, asks=False)
    assert tap.turn(question) == (THREAD, "turn-1")
    assert not tap.on(THREAD, "turn/interrupt")
    ended = {"threadId": OTHER_THREAD, "turn": {"id": "turn-1", "status": "completed"}}
    note({"method": "turn/completed", "params": ended}, asks=False)
    with pytest.raises(REFUSED):
        tap.wait_for_end(THREAD, "turn-1", seconds=0)


def test_the_tap_waits_for_the_app_server_and_closes_its_loop():
    with TemporaryDirectory(prefix="tap-") as folder:
        upstream = Path(folder) / "upstream"
        listener = socket.socket(socket.AF_UNIX)

        def listen():
            listener.bind(str(upstream))
            listener.listen()

        late = Timer(0.3, listen)
        late.start()
        with listener, AppServerTap(Path(folder) / "ragon" / "front", upstream) as tap:
            with socket.socket(socket.AF_UNIX) as web:
                web.connect(str(upstream))  # refused when the tap did not wait
            late.join()
            with socket.socket(socket.AF_UNIX) as client:
                client.connect(str(tap.front))
        assert tap.loop.is_closed()


KEY = "sk-ragon-fixture"
CONFIRMED = Check("GET", "/ragon/v1/users/me", KEY, False, 200, USER, True)


@pytest.mark.parametrize(
    ("other", "counts"),
    [
        ({}, True),
        ({"key": "another"}, False),
        ({"through_gate": True}, False),
        ({"username": "bob"}, False),
        ({"binding": False}, False),
        ({"status": 401}, False),
    ],
)
def test_only_the_web_servers_check_of_the_binding_itself_counts(tmp_path, other, counts):
    node = MessengerNode(None, "ragon", tmp_path, None)
    node.checks = [CONFIRMED._replace(**other)]
    assert node.web_checked(KEY) is counts


def test_a_question_from_another_home_is_not_taken(tmp_path):
    question = MessengerNode.question()
    said = {"input": [{"role": "user", "content": [{"text": question}]}]}
    node = MessengerNode(None, "ragon", tmp_path, SimpleNamespace(requests=[said]))
    node.home_mark = "The notes of this home."
    with pytest.raises(REFUSED):
        node.model_read(question)
    node.server.requests = [{**said, "instructions": node.home_mark}]
    assert node.model_read(question)


@pytest.mark.parametrize("method", ["GET", "POST", "DELETE"])
def test_a_gate_that_is_shut_passes_nothing_on(claim, method):
    with endpoint(claim, slow=False, handler=NodeEndpoint) as (server, _):
        server.gate_open = Event()
        data = b"{}" if method == "POST" else None
        url = f"http://localhost:{server.server_port}/ragon/v1/bindings/redeem"
        with pytest.raises(urllib.error.HTTPError) as refused:
            urllib.request.urlopen(urllib.request.Request(url, data, method=method), timeout=10)
        assert refused.value.code == 503


def test_a_matrix_message_to_another_room_fails_the_test(claim):
    with pytest.raises(REFUSED), endpoint(claim, slow=False, handler=NodeEndpoint) as (server, _):
        path = "/_matrix/client/v3/rooms/!other:example.test/send/m.room.message/1"
        url = f"http://localhost:{server.server_port}{path}"
        with suppress(urllib.error.HTTPError):
            urllib.request.urlopen(urllib.request.Request(url, b"{}", method="PUT"), timeout=10)
