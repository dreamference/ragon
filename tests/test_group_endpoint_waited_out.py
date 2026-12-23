"""Which repetition of a request does not wait again (`node/group_endpoint/waited_out.py`)."""

import json

from dreamference.node.group_endpoint.door_request import DoorRequest
from dreamference.node.group_endpoint.waited_out import KEPT_S, WaitedOut


def asked(user="u", path="/v1/responses", session="s", **fields):
    body = json.dumps({"input": "hi", **fields}).encode()
    return DoorRequest.build(path, [(b"thread-id", session.encode())], body, user, None)


def test_only_the_same_request_of_the_same_user_has_waited():
    ended = WaitedOut(lambda: 0.0)
    assert ended.waited(asked()) is None
    ended.add(asked(client_metadata={"turn": "1"}), 120.0)
    assert ended.waited(asked(client_metadata={"turn": "2"})) == 120.0
    others = (asked("v"), asked(input="other"), asked(session="t"))
    assert [ended.waited(other) for other in others] == [None] * 3


def test_it_is_forgotten_some_seconds_after_the_last_repetition():
    now = [0.0]
    ended = WaitedOut(lambda: now[0])
    ended.add(asked(), 120.0)
    now[0] = KEPT_S - 1
    ended.add(asked(), 120.0)
    now[0] = KEPT_S + 1
    assert ended.waited(asked()) == 120.0
    now[0] = 2 * KEPT_S
    assert ended.waited(asked()) is None
    assert not ended._ended
