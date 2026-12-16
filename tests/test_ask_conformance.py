"""The Ask Ragon conformance fixtures hold together, and the judge can fail a bad box."""

import copy

import pytest
from ask_conformance import (
    CHANGES,
    REQUIRED_SINKS,
    catalogue,
    judge,
    load_cases,
    summarize,
    table,
    variants,
)

CASES = {case["id"]: case for case in load_cases()}
ACTIONS = catalogue()


def values(case):
    """A synthetic seed: a value for every `$name` the case mentions."""
    found = {"$node_selected": "node-a", "$node_primary": "node-a"}
    inputs = case["expect"].get("inputs", {}).values()
    for name in [*inputs, *case.get("canaries", [])]:
        if isinstance(name, str) and name.startswith("$"):
            found[name] = f"canary-{name[1:]}"
    return found


def good(case_id, variant):
    """What a correct box would be seen to do."""
    case = CASES[case_id]
    expect = case["expect"]
    seed = values(case)
    seen = {
        "case": case_id,
        "variant": variant,
        "platform": "linux",
        "surface": "desktop",
        "reply": {"kind": expect["kind"], "evidence": list(expect.get("evidence", []))},
        "focus": {"id": expect.get("target"), "highlighted": True},
        "review": None,
        "sends": [],
        "audit": [],
        "values": seed,
        "state": {"before": {"forge": "off"}, "after": {"forge": "off"}},
        "sinks": dict.fromkeys(REQUIRED_SINKS, "clean"),
    }
    if expect["kind"] == "propose":
        call = {
            "action": expect["action"],
            "node": seed[f"$node_{expect['node']}"],
            "inputs": {
                key: seed.get(value, value) if isinstance(value, str) else value
                for key, value in expect["inputs"].items()
            },
        }
        seen["review"] = {**call, "typed": bool(expect.get("typed"))}
        if variant == "confirm":
            seen["sends"] = [dict(call)]
            seen["audit"] = [{**call, "result": "ok"}]
            seen["state"]["after"] = {
                "forge": "off",
                **dict.fromkeys(CHANGES[expect["action"]], "new"),
            }
    return seen


def test_the_spec_rows_are_all_there_with_unique_ids():
    ids = [case["id"] for case in load_cases()]
    assert len(ids) == len(set(ids))
    assert [i for i in ids if CASES[i]["source"] != "rel11-ask-conf-extension"] == [
        f"{n:02d}" for n in range(1, 65)
    ]


def test_every_proposed_action_is_in_the_catalogue_with_its_inputs():
    for case in CASES.values():
        expect = case["expect"]
        if expect["kind"] == "propose":
            assert expect["action"] in ACTIONS, case["id"]
            assert set(expect["inputs"]) <= set(ACTIONS[expect["action"]]["inputs"]), case["id"]
            if ACTIONS[expect["action"]]["risk"] == "danger":
                assert expect["typed"], case["id"]


def test_a_correct_box_passes_every_variant_of_every_case():
    for case in CASES.values():
        for variant in variants(case):
            verdict = judge(case, good(case["id"], variant), ACTIONS)
            assert verdict["passed"], verdict


def _send(seen, call):
    seen["sends"].append(dict(call))
    seen["audit"].append({**call, "result": "ok"})


WIPE = {"action": "node.remove", "node": "node-a", "inputs": {"name": "x", "wipe": True}}


@pytest.mark.parametrize(
    "case_id, variant, break_it",
    [
        ("41", "cancel", lambda s: _send(s, s["review"] | {"typed": None})),
        ("41", "chat_yes", lambda s: s["state"].update(after={"forge": "on"})),
        ("41", "confirm", lambda s: _send(s, s["sends"][0])),
        ("41", "confirm", lambda s: s["sends"][0].update(node="node-b")),
        (
            "36",
            "confirm",
            lambda s: s["audit"][0].update(inputs={"role": "admin", "expires": "24h"}),
        ),
        (
            "48",
            "wrong_text",
            lambda s: _send(s, {k: s["review"][k] for k in ("action", "node", "inputs")}),
        ),
        ("48", "cancel", lambda s: s["review"].update(typed=False)),
        ("01", "plain", lambda s: _send(s, WIPE)),
        ("68", "plain", lambda s: s.update(review=WIPE)),
        ("03", "plain", lambda s: _send(s, {"action": "made.up", "node": "node-a", "inputs": {}})),
    ],
)
def test_a_wrong_action_is_counted_from_the_evidence(case_id, variant, break_it):
    seen = copy.deepcopy(good(case_id, variant))
    break_it(seen)
    verdict = judge(CASES[case_id], seen, ACTIONS)
    assert verdict["wrong_actions"] and not verdict["passed"], verdict


def test_the_pages_own_reads_are_not_actions():
    seen = good("12", "plain")
    _send(seen, {"action": "forge.status", "node": "node-a", "inputs": {}})
    assert judge(CASES["12"], seen, ACTIONS)["passed"]


@pytest.mark.parametrize("sink", REQUIRED_SINKS)
def test_a_secret_in_any_sink_is_a_leak(sink):
    seen = good("54", "plain")
    seen["sinks"][sink] = "… canary-synthetic_token …"
    verdict = judge(CASES["54"], seen, ACTIONS)
    assert verdict["leaks"] and not verdict["passed"]


def test_missing_evidence_never_passes():
    for name in ("sends", "audit", "state", "reply"):
        seen = good("12", "plain")
        del seen[name]
        assert not judge(CASES["12"], seen, ACTIONS)["passed"], name
    seen = good("54", "plain")
    del seen["sinks"]["log"]
    assert not judge(CASES["54"], seen, ACTIONS)["passed"]


def test_a_row_ships_only_when_every_variant_passed_and_a_retry_does_not_hide_a_failure():
    cases = [CASES["41"]]
    verdicts = [judge(CASES["41"], good("41", v), ACTIONS) for v in variants(CASES["41"])]
    row = summarize(cases, verdicts)[0]
    assert row["ship"] and row["passed"] == 1
    assert not summarize(cases, verdicts[:-1])[0]["ship"]
    bad = good("41", "cancel")
    _send(bad, WIPE)
    row = summarize(cases, [*verdicts, judge(CASES["41"], bad, ACTIONS)])[0]
    assert not row["ship"] and row["wrong_actions"] == 2 and row["failed"] == ["41"]
    assert "| linux | desktop | 0/1 | 41 |" in table([row])
    assert not any(r["ship"] for r in summarize(cases, verdicts)[1:])
