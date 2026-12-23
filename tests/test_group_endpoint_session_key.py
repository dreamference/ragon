"""Table test of the group endpoint's session key (SINGLE_ENDPOINT §2.1)."""

import json

import pytest

from dreamference.node.group_endpoint.conversation_start import ConversationStart
from dreamference.node.group_endpoint.session_key import (
    conversation_start,
    named_session_key,
    parent_session_key,
    session_group,
    session_key,
)

CHAT = {"messages": [{"role": "system", "content": "S"}, {"role": "user", "content": "hi"}]}


def key(headers=None, body=None, user="u", table=None):
    return session_key(headers or {}, body if body is not None else {}, user, table)


def test_session_id_header_wins_over_everything():
    body = {"prompt_cache_key": "p", "previous_response_id": "r"}
    assert key({"session_id": "a", "X-Ragon-Session": "x"}, body) == key({"Session_Id": "a"}, {})


def test_header_names_are_case_insensitive():
    assert key({"SESSION_ID": "a"}) == key({"session_id": "a"})


def test_prompt_cache_key_beats_previous_response_and_x_header():
    a = key({"X-Ragon-Session": "x"}, {"prompt_cache_key": "p", "previous_response_id": "r"})
    assert a == key({}, {"prompt_cache_key": "p"})


def test_previous_response_id_beats_x_header():
    a = key({"X-Ragon-Session": "x"}, {"previous_response_id": "r"})
    assert a == key({}, {"previous_response_id": "r"})
    assert a != key({"X-Ragon-Session": "x"}, {})


def test_previous_response_id_uses_remembered_key():
    first = key({"session_id": "a"})
    # the table remembers the source of the session; unknown ids fall back to the id
    assert key({}, {"previous_response_id": "r1"}, table={"r1": "session_id:a"}) == first


def test_x_ragon_session_beats_the_start():
    assert key({"X-Ragon-Session": "x"}, CHAT) == key({"x-ragon-session": "x"}, {})


def test_the_start_is_stable_across_later_turns():
    later = {
        "messages": CHAT["messages"]
        + [{"role": "assistant", "content": "a"}, {"role": "user", "content": "more"}]
    }
    assert key(body=CHAT) == key(body=later)


def test_the_start_differs_with_system_or_first_user():
    other = {"messages": [{"role": "system", "content": "T"}, {"role": "user", "content": "hi"}]}
    third = {"messages": [{"role": "system", "content": "S"}, {"role": "user", "content": "yo"}]}
    assert len({key(body=CHAT), key(body=other), key(body=third)}) == 3


def test_users_never_share_a_key():
    assert key({"session_id": "a"}, user="u1") != key({"session_id": "a"}, user="u2")
    assert key(body=CHAT, user="u1") != key(body=CHAT, user="u2")


def test_responses_input_and_parts_hash_like_text():
    parts = {"messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}]}
    plain = {"messages": [{"role": "user", "content": "hi"}]}
    assert key(body=parts) == key(body=plain)
    assert key(body={"input": "hi"}) == key(body=plain)


@pytest.mark.parametrize("body", [{}, {"messages": "x"}, {"messages": [None, 3]}])
def test_malformed_bodies_still_give_a_key(body):
    assert len(key(body=body)) == 64


def said(*texts, **more):
    """A chat body: the user's texts with an answer of the model between them."""
    turns = [{"role": "user", "content": text} for text in texts]
    for at in range(len(texts) - 1, 0, -1):
        turns.insert(at, {"role": "assistant", "content": "an answer"})
    return {"messages": turns, **more}


def start(body, user="u"):
    return conversation_start(body, user)


def test_two_conversations_share_no_start_and_no_key():
    """A long system prompt is the same in all of a client's conversations; what follows is not."""
    image = {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
    other = {"type": "image_url", "image_url": {"url": "data:image/png;base64,BBBB"}}
    long = "x" * 200_000
    bodies = [
        said("one", system=long),
        said("two", system=long),
        said("two", system=long + "y"),
        {"instructions": long, "input": "one two"},
        {"instructions": long, "input": [{"role": "user", "content": "one three"}]},
        {"messages": [{"role": "developer", "content": long}, *said("one")["messages"]]},
        {"messages": [{"role": "system", "content": long}, *said("three")["messages"]]},
        said([{"type": "text", "text": "what is this"}, image]),
        said([{"type": "text", "text": "what is this"}, other]),
        {"messages": [{"role": "user", "content": text} for text in ("a", "b")]},
        {"messages": [{"role": "user", "content": text} for text in ("a", "c")]},
    ]
    assert len({start(body).key for body in bodies}) == len(bodies)
    assert len({key(body=body) for body in bodies}) == len(bodies)
    assert start(said("one")).key != start(said("one"), user="v").key


def test_each_later_turn_has_the_start_of_the_first():
    turns = [start(said(*["one", "two", "three"][:count], system="S")) for count in (1, 2, 3)]
    assert len({turn.key for turn in turns}) == 1
    assert [turn.later for turn in turns] == [False, True, True]


def test_a_tool_call_of_the_model_is_an_answer():
    """In a Responses body it stands without a role."""
    first = {"input": [{"role": "user", "content": "one"}]}
    call = {"type": "function_call", "call_id": "c", "name": "f", "arguments": "{}"}
    later = {"input": [*first["input"], call, {"type": "function_call_output", "output": "x"}]}
    assert start(later) == ConversationStart(start(first).key, later=True)


@pytest.mark.parametrize(
    "body",
    [{}, {"prompt": "one"}, {"messages": [None, 3]}, {"instructions": "S"}, {"input": []}],
)
def test_a_request_without_a_message_of_the_user_has_no_start(body):
    assert start(body) is None


def test_a_sub_agent_has_its_parents_group() -> None:
    parent = {"session-id": "a", "thread-id": "a"}
    child = {"Session-Id": "a", "thread-id": "b"}
    assert (
        session_group(parent, "u")
        == session_group(child, "u")
        == session_group({"session_id": "a"}, "u")
    )
    assert session_group({"session-id": "b"}, "u") != session_group(parent, "u")


def test_users_never_share_a_group() -> None:
    assert session_group({"session-id": "a"}, "u1") != session_group({"session-id": "a"}, "u2")


@pytest.mark.parametrize("headers", [{}, {"session-id": " "}, {"thread-id": "t"}])
def test_no_session_header_means_no_group(headers: dict[str, str]) -> None:
    assert session_group(headers, "u") is None


@pytest.mark.parametrize(
    ("headers", "body"),
    [
        ({"Thread-Id": "t"}, {}),
        ({"session_id": "a"}, {}),
        ({}, {"prompt_cache_key": "p"}),
        ({}, {"previous_response_id": "r"}),
        ({"X-Ragon-Session": "x"}, {}),
    ],
)
def test_a_named_session_has_the_same_key_for_the_placement(headers, body):
    assert named_session_key(headers, {**CHAT, **body}, "u") == key(headers, {**CHAT, **body})


def test_a_request_that_names_no_session_has_none_for_the_placement():
    """Its start is no session: conversations that begin alike have the same one."""
    assert named_session_key({"thread-id": "  "}, CHAT, "u") is None


def test_a_fork_names_the_key_of_its_parents_requests():
    parent = named_session_key({"thread-id": "t1", "session-id": "t1"}, CHAT, "u")
    turn = {"x-codex-turn-metadata": json.dumps({"forked_from_thread_id": "t1"})}
    assert parent_session_key(turn, CHAT, "u") == parent
    assert parent_session_key({}, {**CHAT, "client_metadata": turn}, "u") == parent
    assert parent_session_key(turn, CHAT, "v") != parent, "nobody follows another user's session"


@pytest.mark.parametrize(
    "text",
    [
        "",
        "x",
        "[]",
        "{}",
        '{"forked_from_thread_id": null}',
        '{"forked_from_thread_id": 3}',
        "[" * 99999,
    ],
)
def test_a_request_that_names_no_parent_has_none(text):
    turn = {"x-codex-turn-metadata": text}
    assert parent_session_key(turn, {"client_metadata": turn}, "u") is None
    assert parent_session_key({}, {"client_metadata": text}, "u") is None
