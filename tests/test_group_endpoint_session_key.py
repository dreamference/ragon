"""Table test of the group endpoint's session key (SINGLE_ENDPOINT §2.1)."""

import pytest

from dreamference.node.group_endpoint.session_key import (
    named_session_key,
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


def test_x_ragon_session_beats_leading_hash():
    assert key({"X-Ragon-Session": "x"}, CHAT) == key({"x-ragon-session": "x"}, {})


def test_leading_hash_is_stable_across_later_turns():
    later = {
        "messages": CHAT["messages"]
        + [{"role": "assistant", "content": "a"}, {"role": "user", "content": "more"}]
    }
    assert key(body=CHAT) == key(body=later)


def test_leading_hash_differs_with_system_or_first_user():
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


def test_leading_hash_ignores_bytes_past_the_window():
    a = {"messages": [{"role": "user", "content": "x" * 9000 + "a"}]}
    b = {"messages": [{"role": "user", "content": "x" * 9000 + "b"}]}
    assert key(body=a) == key(body=b)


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
    """Its hash is one for every client that starts alike, so it would tie them to one node."""
    assert named_session_key({"thread-id": "  "}, CHAT, "u") is None
