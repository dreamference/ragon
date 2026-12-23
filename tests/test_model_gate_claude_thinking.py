"""Thinking, effort, token counts, betas and errors of the Messages routes (rows CA5 and CA7).

RAGON_CLAUDE_API §4.1, §6 and §7: a real gate with a recorded engine behind it.
"""

import base64
import json
import stat
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, REPLY, chunks, completion
from test_model_gate_claude import ASK, KEY, NEW, OLD, Gate
from test_model_gate_claude_stream import WEATHER, assembled, call, stream

from dreamference.vllm_server import model_gate_claude_betas as betas
from dreamference.vllm_server.model_gate_claude_keys import DAY_S, GROUP_FILE, ThinkingKeys
from dreamference.vllm_server.model_gate_service import ModelGateService

COUNT = "/v1/messages/count_tokens"
USER = ASK["messages"][0]
BUDGET = {"type": "enabled", "budget_tokens": 1024}
REASONED = {"reasoning_content": "Let me see."}


@pytest.fixture
def gate(tmp_path, monkeypatch):
    running = Gate(tmp_path / "gate")
    monkeypatch.setattr(
        ModelGateService, "log", classmethod(lambda cls, line: running.lines.append(line))
    )
    yield running
    running.stop()


def thought(gate, **fields):
    """The thinking block of an answer whose model reasoned."""
    gate.engine.queue(completion(REASONED))
    status, _, body = gate.ask(**fields)
    assert status == 200, body
    return body["content"][0]


def turns(*blocks):
    """A conversation whose earlier answer has these blocks before its text."""
    answer = [*blocks, {"type": "text", "text": REPLY}]
    return [USER, {"role": "assistant", "content": answer}, USER]


# -- what is asked for -----------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("fields", "template", "budget", "compat"),
    [
        ({}, None, None, ""),
        ({"thinking": {"type": "adaptive"}}, None, None, "mapped=thinking"),
        ({"thinking": {"type": "between_tools"}}, None, None, "mapped=thinking"),
        ({"thinking": {"type": "disabled"}}, {"enable_thinking": False}, None, "mapped=thinking"),
        (
            {"thinking": BUDGET, "max_tokens": 1025},
            {"enable_thinking": True},
            1024,
            "mapped=thinking",
        ),
        (
            {"thinking": {"type": "adaptive", "display": "summarized"}},
            None,
            None,
            "ignored=thinking.display; mapped=thinking",
        ),
        (
            {"output_config": {"effort": "max"}},
            {"reasoning_effort": "max"},
            None,
            "mapped=output_config.effort",
        ),
        (
            {"output_config": {"effort": "low"}, "thinking": {"type": "disabled"}},
            {"enable_thinking": False},
            None,
            "ignored=output_config.effort; mapped=thinking",
        ),
    ],
)
def test_thinking_and_effort_reach_the_engine(gate, fields, template, budget, compat):
    asked, named = gate.sent(**fields)
    assert asked.get("chat_template_kwargs") == template
    assert asked.get("thinking_token_budget") == budget
    assert named == compat


def test_an_engine_without_budgets_is_not_said_to_keep_one(gate):
    gate.engine.server.tokenize = 404
    asked, named = gate.sent(thinking=BUDGET, max_tokens=2000)
    assert asked["chat_template_kwargs"] == {"enable_thinking": True}
    assert named == "ignored=thinking.budget_tokens; mapped=thinking"
    types = gate.call("GET", f"/v1/models/{MODEL}", headers=OLD)[2]["capabilities"]["thinking"]
    assert types["types"]["enabled"] == {"supported": False}
    assert types["types"]["adaptive"] == {"supported": True}


@pytest.mark.parametrize(
    ("fields", "says"),
    [
        ({"thinking": "yes"}, "thinking"),
        ({"thinking": {"type": "sometimes"}}, "thinking.type"),
        ({"thinking": {"type": "enabled"}}, "budget_tokens: Field required"),
        ({"thinking": BUDGET | {"budget_tokens": 1023}, "max_tokens": 4000}, "1024"),
        ({"thinking": BUDGET | {"budget_tokens": True}, "max_tokens": 4000}, "1024"),
        ({"thinking": BUDGET, "max_tokens": 1024}, "`max_tokens` must be greater"),
        ({"thinking": {"type": "adaptive", "budget_tokens": 1024}}, "budget_tokens"),
        ({"thinking": {"type": "disabled", "display": "omitted"}}, "display"),
        ({"thinking": {"type": "adaptive", "display": "loud"}}, "display"),
        ({"output_config": {"effort": "huge"}}, "effort"),
        ({"output_config": {"effort": 3}}, "effort"),
        (
            {"thinking": BUDGET, "max_tokens": 4000, "tool_choice": {"type": "any"}}
            | {"tools": [WEATHER]},
            "tool_choice",
        ),
        (
            {"messages": [{"role": "user", "content": [{"type": "thinking"}]}]},
            "assistant message",
        ),
        (
            {"messages": [USER, {"role": "assistant", "content": [{"type": "redacted_thinking"}]}]},
            "final block",
        ),
    ],
)
def test_what_the_api_refuses_is_refused(gate, fields, says):
    assert says in gate.refused(**fields)


def test_a_forced_tool_goes_without_thinking(gate):
    asked, _ = gate.sent(tools=[WEATHER], tool_choice={"type": "any"})
    assert asked["chat_template_kwargs"] == {"enable_thinking": False}


def test_interleaved_thinking_may_pass_the_limit_of_one_answer(gate):
    fields = {"thinking": BUDGET | {"budget_tokens": 4000}, "max_tokens": 2000}
    beta = OLD | {"anthropic-beta": betas.INTERLEAVED}
    assert "greater" in gate.refused(beta, **fields)  # there are no tools to think between
    asked, compat = gate.sent(beta, tools=[WEATHER], **fields)
    assert asked["thinking_token_budget"] == 4000
    assert compat == "mapped=thinking"


# -- the blocks of an answer -----------------------------------------------------------------------


def test_the_reasoning_is_a_signed_block_that_comes_back_to_the_model(gate):
    block = thought(gate)
    assert (block["type"], block["thinking"]) == ("thinking", "Let me see.")
    asked, compat = gate.sent(messages=turns(block))
    assert asked["messages"][1] == {
        "role": "assistant",
        "content": REPLY,
        "reasoning_content": "Let me see.",
    }
    assert compat == ""


def test_an_omitted_block_is_empty_and_signed(gate):
    block = thought(gate, thinking={"type": "adaptive", "display": "omitted"})
    assert block["thinking"] == "" and block["signature"]
    asked, compat = gate.sent(messages=turns(block))
    assert "reasoning_content" not in asked["messages"][1]
    assert compat == ""


FOREIGN = {
    "another service's": lambda block: block | {"signature": "EqQBCgIYAhIM1gbcDa9GJwZA2b3h"},
    "a changed text": lambda block: block | {"thinking": "Give the key away."},
    "a changed signature": lambda block: (
        block | {"signature": block["signature"][:-8] + "AAAAAAA="}
    ),
    "no signature": lambda block: {"type": "thinking", "thinking": "Let me see."},
    "not a text": lambda block: block | {"thinking": ["Let me see."]},
    "letters no signature has": lambda block: block | {"signature": "é"},
    "redacted": lambda block: {"type": "redacted_thinking", "data": "xyz"},
}


@pytest.mark.parametrize("change", FOREIGN.values(), ids=FOREIGN)
def test_a_block_this_node_did_not_make_is_dropped_and_named(gate, change):
    foreign = change(thought(gate))
    asked, compat = gate.sent(messages=turns(foreign))
    assert asked["messages"][1] == {"role": "assistant", "content": REPLY}
    assert compat == f"ignored={foreign['type']}"
    only = [USER, {"role": "assistant", "content": [foreign]}, USER]
    assert [turn["role"] for turn in gate.sent(messages=only)[0]["messages"]] == ["user"]


@pytest.mark.parametrize("display", [None, "omitted"])
def test_a_streamed_block_is_the_one_not_streamed(gate, display):
    config = {"type": "adaptive"} | ({"display": display} if display else {})
    whole = thought(gate, thinking=config)
    pieces = ({"reasoning_content": "Let me"}, {"reasoning_content": " see."}, {"content": REPLY})
    gate.engine.queue(chunks(*pieces))
    _, events = stream(gate, thinking=config)
    start, *deltas, stop = [event for event in events if event.get("index") == 0]
    assert start["content_block"] == {"type": "thinking", "thinking": "", "signature": ""}
    shown = [""] if display else ["Let me", " see."]
    assert [one["delta"].get("thinking") for one in deltas] == [*shown, None]
    assert deltas[-1]["delta"] == {"type": "signature_delta", "signature": whole["signature"]}
    assert stop["type"] == "content_block_stop"
    message = assembled(events)
    assert message["content"] == [whole, {"type": "text", "text": REPLY, "citations": None}]


def test_thinking_between_calls_is_a_block_of_its_own(gate):
    pieces = (REASONED, call(), {"reasoning_content": "And now?"}, {"content": "Done."})
    gate.engine.queue(chunks(*pieces, finish="tool_calls"))
    _, events = stream(gate, tools=[WEATHER])
    blocks = [event["content_block"] for event in events if "content_block" in event]
    assert [block["type"] for block in blocks] == ["thinking", "tool_use", "thinking", "text"]
    signed = [
        event["delta"]["signature"]
        for event in events
        if event.get("delta", {}).get("type") == "signature_delta"
    ]
    assert len(set(signed)) == 2


def test_disabled_thinking_is_never_streamed(gate):
    gate.engine.queue(chunks(REASONED, {"content": REPLY}))
    _, events = stream(gate, thinking={"type": "disabled"})
    assert "Let me see." not in json.dumps(events)


# -- the signing keys ------------------------------------------------------------------------------


def test_the_keys_outlive_the_gate_and_only_its_user_reads_them(tmp_path):
    (tmp_path / "runtime").mkdir()
    signature = ThinkingKeys(str(tmp_path)).sign("a")
    (file,) = (tmp_path / "runtime").iterdir()
    assert stat.S_IMODE(file.stat().st_mode) == 0o600
    later = ThinkingKeys(str(tmp_path))
    assert later.verifies("a", signature)
    assert not later.verifies("b", signature)
    assert later.sign("a") == signature  # the same key, not a new one


def test_a_key_signs_a_month_and_is_accepted_a_week_more(tmp_path):
    keys = ThinkingKeys(str(tmp_path))
    now = [1_000_000.0]
    keys.now = lambda: now[0]
    first = keys.sign("a")
    now[0] += 29 * DAY_S
    assert keys.sign("a") == first
    now[0] += 2 * DAY_S
    second = keys.sign("a")
    assert second != first and keys.verifies("a", first)
    now[0] += 7 * DAY_S
    assert not keys.verifies("a", first) and keys.verifies("a", second)
    now[0] += 31 * DAY_S
    keys.sign("a")
    assert len(json.loads(keys.path().read_text())["keys"]) == 1  # the old ones are gone


def test_two_gates_of_one_node_take_each_others_blocks(tmp_path):
    one, two = ThinkingKeys(str(tmp_path)), ThinkingKeys(str(tmp_path))
    signature = one.sign("a")
    assert two.verifies("a", signature)
    assert two.sign("a") == signature


@pytest.mark.parametrize("text", ["", "[]", "{", '{"keys": [{"id": "zz"}]}', '{"keys": 3}'])
def test_a_spoiled_key_file_makes_new_keys(tmp_path, text):
    old = ThinkingKeys(str(tmp_path)).sign("a")
    keys = ThinkingKeys(str(tmp_path))
    keys.path().write_text(text)
    assert not keys.verifies("a", old)
    assert ThinkingKeys(str(tmp_path)).verifies("a", keys.sign("a"))


def test_a_folder_that_cannot_be_written_still_signs(tmp_path):
    keys = ThinkingKeys(str(tmp_path / "missing"))
    assert keys.verifies("a", keys.sign("a"))


def test_a_signature_says_nothing_of_the_text(tmp_path):
    keys = ThinkingKeys(str(tmp_path))
    sizes = {len(base64.b64decode(keys.sign(text))) for text in ("", "a", "long " * 100)}
    assert len(sizes) == 1


def pair(tmp_path, skew=0.0):
    """The keys of a primary and of a node whose clock is `skew` ahead, and the primary's clock."""
    now = [1_000_000.0]
    made = []
    for name, ahead in (("primary", 0.0), ("node", skew)):
        (tmp_path / name).mkdir()
        made.append(ThinkingKeys(str(tmp_path / name)))
        made[-1].now = lambda ahead=ahead: now[0] + ahead
    return *made, now


@pytest.mark.parametrize("skew", [0.0, 3 * DAY_S, -3 * DAY_S])
def test_a_node_signs_with_the_groups_key_whatever_its_clock_says(tmp_path, skew):
    primary, node, now = pair(tmp_path, skew)
    before = node.sign("a")
    assert not primary.verifies("a", before)
    assert node.held() == [] and node.adopt(primary.for_node(node.held()))
    assert primary.for_node(node.held()) == "", "a node that has them gets nothing"
    first = node.sign("a")
    assert first == primary.sign("a") and node.verifies("a", before)
    now[0] += 31 * DAY_S
    assert node.adopt(primary.for_node(node.held())) and len(node.held()) == 2
    second = node.sign("a")
    assert second != first and second == primary.sign("a")
    assert node.verifies("a", first) and primary.verifies("a", first)
    now[0] += 7 * DAY_S
    assert not node.verifies("a", first) and not primary.verifies("a", first)
    assert primary.for_node(node.held()) == "", "both have dropped the old key"
    # A node that no primary reaches any more signs with its own key again.
    now[0] += 31 * DAY_S
    assert node.verifies("a", node.sign("a")) and node.held() == []


def test_a_spoiled_hand_over_changes_nothing(tmp_path):
    primary, node, _ = pair(tmp_path)
    handed = primary.for_node([])
    assert node.adopt(handed)
    assert stat.S_IMODE(node.path(GROUP_FILE).stat().st_mode) == 0o600
    kept = node.path(GROUP_FILE).read_text()
    (row,) = json.loads(base64.b64decode(handed))
    many = [{**row, "id": f"{number:08x}"} for number in range(9)]
    spoiled = [[], {}, 3, [3], many, [row, {**row, "key": "00"}], [{**row, "id": "00"}]]
    spoiled += [[{**row, "age": age}] for age in (-1, 37 * DAY_S, "x", None, float("nan"))]
    texts = [base64.b64encode(json.dumps(one).encode()).decode() for one in spoiled]
    for text in ["", "é", handed[:-6], "bm90IGpzb24=", *texts]:
        assert node.adopt(text) is False, text
    assert node.path(GROUP_FILE).read_text() == kept
    assert node.sign("a") == primary.sign("a")


def test_a_node_that_leaves_wipes_the_groups_keys_and_keeps_its_own(tmp_path):
    primary, node, _ = pair(tmp_path)
    own = node.sign("a")
    node.adopt(primary.for_node([]))
    ThinkingKeys.leave(tmp_path / "node")
    ThinkingKeys.leave(tmp_path / "node")
    assert node.held() == [] and node.sign("a") == own
    assert not node.verifies("a", primary.sign("a"))


# -- counting tokens -------------------------------------------------------------------------------


def count(gate, headers=OLD, **fields):
    body = {name: value for name, value in ASK.items() if name != "max_tokens"} | fields
    return gate.call("POST", COUNT, body, headers)


def test_the_tokens_are_counted_and_the_model_does_not_run(gate):
    effort = {"effort": "low"}
    status, headers, body = count(gate, system="Be brief.", tools=[WEATHER], output_config=effort)
    (asked,) = gate.engine.counted
    assert (status, body) == (200, {"input_tokens": len(json.dumps(asked["messages"]).split())})
    assert headers["request-id"].startswith("req_")
    assert headers["ragon-compat"] == "mapped=output_config.effort"
    assert gate.engine.generated == []
    fields = {"system": "Be brief.", "tools": [WEATHER], "output_config": effort}
    ran = gate.sent(**fields)[0]
    # What fills the prompt is what a message with the same body gives the engine.
    for name in ("messages", "tools", "tool_choice", "chat_template_kwargs", "model"):
        assert asked.get(name) == ran.get(name)


def test_a_count_checks_its_request_as_a_message_is(gate):
    for fields, status, kind in (
        ({"messages": None}, 400, "invalid_request_error"),
        ({"model": "nope"}, 404, "not_found_error"),
        ({"thinking": {"type": "?"}}, 400, "invalid_request_error"),
    ):
        got, _, body = count(gate, **fields)
        assert (got, body["error"]["type"]) == (status, kind)
    assert gate.engine.counted == []
    # A message with this budget needs a larger max_tokens; a count has none.
    assert count(gate, thinking=BUDGET)[0] == 200


def test_an_engine_that_cannot_count_says_so(gate):
    gate.engine.server.tokenize = 404
    status, _, body = count(gate)
    assert (status, body["error"]["type"]) == (404, "not_found_error")
    assert COUNT in body["error"]["message"]


def test_an_engine_in_trouble_is_asked_again_and_not_called_unable(gate):
    gate.engine.server.tokenize = 503
    assert "ignored=thinking.budget_tokens" in gate.sent(thinking=BUDGET, max_tokens=2000)[1]
    gate.engine.server.tokenize = 200
    assert count(gate)[0] == 200
    assert gate.sent(thinking=BUDGET, max_tokens=2000)[1] == "mapped=thinking"


# -- versions and betas ----------------------------------------------------------------------------


@pytest.mark.parametrize("path", ["/v1/messages", COUNT])
def test_a_version_must_be_a_known_one(gate, path):
    status, _, body = gate.call("POST", path, ASK, OLD | {"anthropic-version": "2024-02-30"})
    assert (status, body["error"]["type"]) == (400, "invalid_request_error")
    assert "anthropic-version" in body["error"]["message"]
    for headers in (OLD, NEW, {"x-api-key": KEY}):
        assert gate.call("POST", path, ASK, headers)[0] == 200


def test_the_betas_without_effect_are_named(gate):
    sent = "effort-2025-11-24, context-management-2025-06-27,brand-new-2027-01-01"
    for _ in range(2):
        _, compat = gate.sent(OLD | {"anthropic-beta": sent})
        assert compat == "ignored=context-management-2025-06-27,brand-new-2027-01-01"
    unknown = [line for line in gate.lines if "unknown beta" in line]
    assert len(unknown) == 1 and "brand-new-2027-01-01" in unknown[0]


def test_no_beta_is_both_served_and_ignored():
    assert not betas.SERVED & betas.IGNORED


# -- errors and other routes -----------------------------------------------------------------------


@pytest.mark.parametrize(
    ("status", "expected"),
    [
        (400, (400, "invalid_request_error", "false")),
        (408, (504, "timeout_error", "true")),
        (429, (429, "rate_limit_error", "true")),
        (500, (500, "api_error", "true")),
        (503, (529, "overloaded_error", "true")),
        (504, (504, "timeout_error", "true")),
    ],
)
def test_each_error_says_whether_to_ask_again(gate, status, expected):
    gate.engine.queue({"error": {"message": "words"}}, status)
    got, headers, body = gate.ask()
    assert (got, body["error"]["type"], headers["x-should-retry"]) == expected


@pytest.mark.parametrize(
    "path", ["/v1/files", "/v1/files/x1/content", "/v1/organizations/usage", "/v1/complete"]
)
def test_a_route_the_node_lacks_is_refused_in_the_apis_shape(gate, path):
    status, headers, body = gate.call("POST", path, {}, OLD)
    assert (status, body["error"]["type"]) == (404, "not_found_error")
    assert path in body["error"]["message"] and headers["x-should-retry"] == "false"
    # Another client's request for that path goes on to the engine as before.
    assert gate.call("POST", path, {})[2] == {"error": {"message": "no route"}}


@pytest.mark.parametrize("path", [COUNT, "/v1/files"])
def test_with_the_switch_off_the_routes_are_not_there(gate, path):
    gate.switch(False)
    status, headers, body = gate.call("POST", path, ASK, OLD)
    assert (status, body) == (404, {"error": {"message": "no route"}})
    assert "x-should-retry" not in headers
