"""Table test of the group endpoint's session key (SINGLE_ENDPOINT §2.1)."""

import pytest

from dreamference.node.group_endpoint.session_key import session_key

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


def claude(headers=None, body=None):
    return session_key(headers or {}, body or {}, "u", messages_api=True)


def test_a_claude_code_session_keeps_its_key_whatever_it_asks_next():
    header = {"X-Claude-Code-Session-Id": "s1"}
    first = {"metadata": {"user_id": "a"}, "messages": [{"role": "user", "content": "hi"}]}
    then = {"metadata": {"user_id": "b"}, "messages": [{"role": "user", "content": "compacted"}]}
    assert claude(header, first) == claude(header, then) != claude({}, first)
    assert claude(header) != claude({"X-Claude-Code-Session-Id": "s2"})
    assert session_key(header, {}, "u", messages_api=True) != session_key(
        header, {}, "v", messages_api=True
    )


def test_without_the_header_the_metadata_then_the_first_words_name_the_session():
    said = [{"role": "user", "content": [{"type": "text", "text": "hi"}]}]
    named = {"metadata": {"user_id": "a"}, "messages": said}
    assert claude(body=named) == claude(body={"metadata": {"user_id": "a"}})
    plain = {"system": [{"type": "text", "text": "S"}], "messages": said}
    later = {**plain, "messages": [*said, {"role": "assistant", "content": "a"}]}
    assert claude(body=plain) == claude(body=later) != claude(body={**plain, "system": "T"})


def test_the_other_routes_do_not_read_what_only_the_messages_api_has():
    extra = {"metadata": {"user_id": "a"}, "system": "S"}
    assert key({"X-Claude-Code-Session-Id": "s1"}, {**CHAT, **extra}) == key(body=CHAT)


def test_a_claude_code_session_stays_on_one_node_of_a_group():
    from dreamference.node.group_endpoint.sticky_table import StickyTable

    table = StickyTable()
    header = {"x-claude-code-session-id": "s1"}
    table.put("u", claude(header, {"messages": []}), "node-b")
    assert table.get("u", claude(header, CHAT)) == "node-b"
    assert table.get("u", claude({"x-claude-code-session-id": "s2"}, CHAT)) is None
