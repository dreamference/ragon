"""The session key against requests recorded from the real clients (ragon-tracker #1095).

The fixture holds what `ragon app-server` (desktop app, web page, IDE plug-ins, bridges) and
`ragon exec` (terminal) sent to a stand-in model server: header and body field names as sent,
ids replaced by made-up ones, every other value blanked. Steps: two turns (`a1`, `a2`), a
compaction and the turn after it, a fork, a second session (`b1`), a review sub-agent of the
first session, the first session resumed by a new process, and the background memory agent.
"""

import json
from pathlib import Path

import pytest

from dreamference.node.group_endpoint.session_key import session_key

RECORDED = json.loads((Path(__file__).parent / "data/frontdoor/client_requests.json").read_text())
SAME_SESSION = ("a1", "a2", "compact", "after-compact", "resume")


def keys(client: str, *, cache_key: bool = True) -> dict[str, str]:
    out = {}
    for request in RECORDED[client]:
        body = dict(request["body"])
        if not cache_key:
            del body["prompt_cache_key"]
        out[request["step"]] = session_key(request["headers"], body, "u")
    return out


@pytest.mark.parametrize("client", sorted(RECORDED))
@pytest.mark.parametrize("cache_key", [True, False], ids=["as-sent", "headers-alone"])
def test_one_session_one_key(client: str, cache_key: bool):
    by_step = keys(client, cache_key=cache_key)
    same = [by_step[step] for step in SAME_SESSION if step in by_step]
    assert len(same) >= 2 and len(set(same)) == 1
    assert by_step["b1"] != by_step["a1"]
    if "fork" in by_step:
        assert by_step["fork"] not in (by_step["a1"], by_step["b1"])


@pytest.mark.parametrize("client", sorted(c for c in RECORDED if c != "terminal"))
def test_a_sub_agent_has_its_own_key(client: str):
    """A sub-agent sends the parent's `session-id` and `prompt_cache_key`, but has its own history."""
    requests = {r["step"]: r for r in RECORDED[client]}
    parent, child = requests["a1"], requests["review"]
    assert child["headers"]["session-id"] == parent["headers"]["session-id"]
    assert child["body"]["prompt_cache_key"] == parent["body"]["prompt_cache_key"]
    by_step = keys(client)
    assert by_step["review"] != by_step["a1"]


def test_no_two_clients_share_a_key():
    first = [keys(client)["a1"] for client in RECORDED]
    assert len(set(first)) == len(RECORDED)
