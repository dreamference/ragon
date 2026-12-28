"""The Claude conformance suite against a stub engine (RAGON_CLAUDE_API §10, row CA10).

Every Claude row of the case table is put to the real gate as `claude_api/cases.toml` says, and the
suite is red when the table, the rules and the node disagree. The vendor's SDKs have their own files
(`test_gate_vendor_sdks.py`), the OpenAI rows theirs (`test_model_gate_openai.py`).
"""

import hashlib
import json
import math
import sys
from dataclasses import replace
from pathlib import Path

import pytest

sys.path[:0] = [str(Path(__file__).parent / name) for name in ("fixtures", "claude_api")]
import public_table  # noqa: E402
from picture_web import PictureWeb, level_off  # noqa: E402
from test_model_gate_claude import Gate  # noqa: E402

import conformance  # noqa: E402
from dreamference.vllm_server import model_gate_claude  # noqa: E402
from dreamference.vllm_server import model_gate_claude_route as route  # noqa: E402
from dreamference.vllm_server.model_gate_service import ModelGateService  # noqa: E402

Plan = list[tuple[conformance.Row, conformance.Rule | None]]


def plan_for(rows, rules):
    """Each row with the first rule that matches it; None for a row no rule knows."""
    known = {}
    for row in rows:
        key = (row.place, row.kind, row.plain, row.target)
        if key not in known:
            known[key] = next((rule for rule in rules if rule.match(row)), None)
    return [(row, known[row.place, row.kind, row.plain, row.target]) for row in rows]


def problems_of(suite, plan):
    """Every disagreement, a row without a rule among them."""
    found = [
        rule.problem(row, suite.verdict(rule, row)) if rule else f"{row}: no rule in cases.toml"
        for row, rule in plan
    ]
    return sorted(set(filter(None, found)))


@pytest.fixture(scope="module")
def plan() -> Plan:
    return plan_for(conformance.load_rows(), conformance.load_rules())


@pytest.fixture
def suite(tmp_path, monkeypatch):
    monkeypatch.setattr(route, "PING_S", 0.05)
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: None))
    gate = Gate(tmp_path / "gate")
    wrong = hashlib.sha256(conformance.WRONG_KEY.encode()).hexdigest()
    gate.service.auth.cache[wrong] = (math.inf, None)  # the accounts service refused it
    gate.service.auth.fetch = level_off
    web = PictureWeb().start(monkeypatch)  # the images given by URL; nothing leaves this machine
    yield conformance.Conformance(gate)
    web.stop()
    gate.stop()


def picked(plan, place, *cases):
    """The rows of these cases in one scope."""
    rows = [(row, rule) for row, rule in plan if row.place == place and row.plain in cases]
    assert {row.plain for row, _ in rows} == set(cases)
    return rows


def test_the_node_does_what_the_table_says(suite, plan):
    problems = problems_of(suite, plan)
    assert not problems, f"{len(problems)} disagreements:\n" + "\n".join(problems[:40])


def test_every_rule_has_a_row(plan):
    used = {rule for _, rule in plan}
    assert not [rule for rule in conformance.load_rules() if rule not in used]


def test_every_type_the_node_sends_is_one_of_the_table(suite, plan):
    """Else a type written otherwise in the table would count as absent."""
    known = {
        conformance.type_value(name[1:-1])
        for row, _ in plan
        if row.place == "messages" and row.kind in ("response", "body")
        for name in row.plain.split(".")
        if name.startswith("<")
    }
    said = suite.answers
    parts = [
        *said.events,
        *(
            event[key]
            for event in said.events
            for key in ("delta", "content_block")
            if key in event
        ),
    ]
    parts += [block for message in said.messages for block in message["content"]]
    sent = {part["type"] for part in parts if "type" in part}
    assert {"text", "thinking", "tool_use", "text_delta", "message_start"} <= sent
    assert sent - known == {"ping", "error"}  # events of the stream's own table


# -- the suite is red when something disagrees -----------------------------------------------------


@pytest.mark.parametrize(
    ("place", "case", "target"),
    [
        ("messages", "stop_sequences", "not supported"),
        ("messages", "speed", "works"),
        ("messages", "tool_choice", "not supported"),
        ("messages", "tools.<CodeExecutionTool20260521>", "works"),
        ("messages", "messages.<UserMessageParam>.content.<TextBlockParam>.text", "not supported"),
        ("messages", "<Message>.stop_reason.=end_turn", "not supported"),
        ("messages", "<Message>.usage.inference_geo", "works"),
        ("models", "data.id", "not supported"),
        ("messages", "message_stop", "not supported"),
        ("HTTP", "401:authentication_error", "not supported"),
        ("HTTP", "409:conflict_error", "works"),
        ("anthropic-version", "2023-01-01", "works"),
    ],
)
def test_a_row_changed_in_the_table_is_red(suite, plan, place, case, target):
    rows = [replace(row, target=target) for row, _ in picked(plan, place, case)]
    assert len(problems_of(suite, plan_for(rows, conformance.load_rules()))) == len(set(rows))


def test_a_new_row_without_a_rule_is_red(suite):
    row = conformance.Row("POST /v1/messages", "body", "brand_new_field", "partly")
    (problem,) = problems_of(suite, plan_for([row], conformance.load_rules()))
    assert "no rule" in problem


CHANGES = {
    "a field is no longer read": (
        "system",
        lambda patch: patch.setattr(
            model_gate_claude, "READ_FIELDS", model_gate_claude.READ_FIELDS - {"system"}
        ),
    ),
    "an ignored field is no longer named": (
        "speed",
        lambda patch: patch.setattr(
            model_gate_claude.ClaudeNotes, "ignore", lambda self, name: None
        ),
    ),
    "a tool's ignored field is no longer known": (
        "tools.<Tool>.cache_control",
        lambda patch: patch.setattr(model_gate_claude, "IDLE_TOOL_FIELDS", ()),
    ),
    "a tool is no longer known": (
        "tools.<ToolBash20250124>",
        lambda patch: patch.delitem(model_gate_claude.client_tools.NAMES, "bash_20250124"),
    ),
}


@pytest.mark.parametrize(("case", "change"), CHANGES.values(), ids=CHANGES)
def test_a_change_of_the_node_is_red(suite, plan, monkeypatch, case, change):
    rows = picked(plan, "messages", case)
    assert not problems_of(suite, rows)
    suite.replies.clear()
    change(monkeypatch)
    assert problems_of(suite, rows)


def test_a_gap_taken_from_the_list_is_red(suite, plan):
    gaps = {rule: row for row, rule in plan if rule.today}
    assert gaps
    for rule, row in gaps.items():
        seen = suite.verdict(rule, row)
        assert seen in (rule.today, *rule.expect)
        if seen == rule.today:
            assert replace(rule, today="", why="").problem(row, seen)


# -- every row of a GIF ----------------------------------------------------------------------------

GIF = "image/gif"


def gif_problems(suite, rows, rules):
    """Every GIF row whose word, public word, question or answer is not that of the others."""
    public = public_table.statuses(rows, rules)
    found = [f"{key}: {word}" for key, word in public.items() if word != public_table.UNSUPPORTED]
    for row, rule in plan_for(rows, rules):
        at = f"{row.scope} | {row.case}"
        if rule is None:
            found.append(f"{at}: no rule")
            continue
        if row.place != "route" and row.kind == "body" and GIF not in rule.send + rule.block:
            found.append(f"{at}: its rule sends no GIF")
        if row.target != "not supported" or rule.today:
            found.append(f"{at}: {row.target}, today {rule.today or 'the same'}")
        found.append(rule.problem(row, suite.verdict(rule, row)))
    return sorted(set(filter(None, found)))


def gif_rows():
    return [row for row in conformance.load_rows() if row.case.endswith(GIF)]


def test_every_gif_row_says_what_the_gate_does(suite):
    """Each place is asked with a GIF in it, and each is "Not supported" for the public."""
    rows = gif_rows()
    places = {row.plain for row in rows if row.place == "messages" and row.kind == "body"}
    assert {"<UserMessageParam>", "<AssistantMessageParam>"} == {
        place.split(".")[1] for place in places if "<WebFetchToolResultBlockParam>" in place
    }
    problems = gif_problems(suite, rows, conformance.load_rules())
    assert not problems, "\n".join(problems)


def test_a_gif_row_that_disagrees_is_red(suite):
    """Each row with another word, and a row for a place that no GIF rule knows."""
    rules = conformance.load_rules()
    rows = [row for row in gif_rows() if row.place == "messages" and row.kind == "body"]
    for row in rows:
        assert gif_problems(suite, [replace(row, target="partly")], rules), row
    case = f"messages.<UserMessageParam>.content.<WebSearchToolResultBlockParam>.media_type.={GIF}"
    assert gif_problems(suite, [replace(rows[0], case=case)], rules)


# -- every row of a picture in a fetched page ----------------------------------------------------

PAGE_PICTURE = (
    "<WebFetchToolResultBlockParam>.content.<WebFetchBlockParam>.content.source"
    ".<ContentBlockSource>.content.<ImageBlockParam>"
)


def test_a_picture_in_a_fetched_page_sent_back_is_not_supported(suite):
    """The node leaves every picture there out: the public word, and the answer to a real one."""
    rows = [row for row in conformance.load_rows() if PAGE_PICTURE in row.plain]
    rules = conformance.load_rules()
    public = public_table.statuses(rows, rules)
    assert set(public.values()) == {public_table.UNSUPPORTED}
    for row, rule in plan_for(rows, rules):
        assert '"type": "image"' in rule.send + rule.block, row
        assert not rule.problem(row, suite.verdict(rule, row)), row


# -- the switch ------------------------------------------------------------------------------------


def test_with_the_switch_off_no_route_of_the_suite_is_claudes(tmp_path, monkeypatch, plan):
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: None))
    gate = Gate(tmp_path / "gate", claude_api=False)
    try:
        suite = conformance.Conformance(gate)
        for path in ("/v1/messages", "/v1/messages/count_tokens", "/v1/messages/batches"):
            reply = suite.ask("POST", path, conformance.ASK)
            assert (reply.status, reply.body["error"]["code"]) == (404, "unknown_url")
            assert "type" not in reply.body  # which Claude's own refusal has
            assert not {"request-id", "ragon-compat"} & set(reply.headers)
        listed = suite.ask("GET", "/v1/models").body
        assert listed["object"] == "list" and "has_more" not in json.dumps(listed)
    finally:
        gate.stop()
