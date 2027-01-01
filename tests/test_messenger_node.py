"""The checks of the messenger release tests' stand-ins (`messenger_node`), without a built Ragon.

Each case plays a bridge that does one thing wrong, which the release tests must not pass. Tracker #6858.
"""

import json
import socket
import urllib.error
import urllib.request
from threading import Thread

import pytest
from messenger_node import MessengerNode, TelegramApi, until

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
