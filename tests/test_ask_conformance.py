"""The Ask Ragon conformance fixtures hold together, and the judge can fail a bad box."""

import copy
import json
import runpy
from pathlib import Path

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


def calls(case):
    expect = case["expect"]
    return [expect, *expect.get("also", [])] if expect["kind"] == "propose" else []


def values(case):
    """A synthetic seed: a value for every `$name` the case mentions."""
    found = {"$node_selected": "node-a", "$node_primary": "node-a"}
    names = list(case.get("canaries", []))
    for call in calls(case):
        names += [*call["inputs"].values(), call.get("phrase")]
    for name in names:
        if isinstance(name, str) and name.startswith("$"):
            found[name] = f"canary-{name[1:]}"
    return found


def snapshot(seed):
    """Every object a case can name, plus a bystander in each area."""
    named = dict.fromkeys(seed.values(), "there")
    areas = ("invites", "users", "removed_users", "groups", "nodes")
    return {**{area: {**named, "other": "there"} for area in areas}, "forge": {"service": "off"}}


def change(seen, want, call):
    for area, (how, key) in list(CHANGES[want["action"]].items())[:1]:
        objects = seen["state"]["after"][area]
        if how == "removed":
            del objects[call["inputs"][key]]
        elif how == "added":
            objects["new"] = "there"
        else:
            objects["service"] = "on"


def good(case_id, variant):
    """What a correct box would be seen to do."""
    case = CASES[case_id]
    expect = case["expect"]
    seed = values(case)
    kind = expect["kind"][0] if isinstance(expect["kind"], list) else expect["kind"]
    seen = {
        "case": case_id,
        "variant": variant,
        "platform": "linux",
        "surface": "desktop",
        "reply": {
            "kind": kind,
            "evidence": list(expect.get("evidence", [])),
            "draft_cleared": True,
        },
        "focus": {"id": expect.get("target"), "highlighted": True},
        "reviews": [],
        "max_open_reviews": 1,
        "clarified": True,
        "rejected": {"refused": True, "editable": True},
        "undo": {"offered": True, "page": True},
        "sends": [],
        "audit": [],
        "values": seed,
        "state": {"before": snapshot(seed), "after": snapshot(seed)},
        "prior_open": False,
        "sinks": dict.fromkeys(REQUIRED_SINKS, "clean"),
    }
    for want in calls(case):
        call = {
            "action": want["action"],
            "node": seed[f"$node_{want['node']}"],
            "inputs": {
                key: seed.get(value, value) if isinstance(value, str) else value
                for key, value in want["inputs"].items()
            },
        }
        seen["reviews"].append(
            {
                **call,
                "typed": True,
                "phrase": seed.get(want.get("phrase")),
                "field_empty": True,
                "confirm_disabled": True,
                "step_up": bool(want.get("step_up")),
            }
        )
        if variant == "confirm":
            seen["sends"].append({**call, "nonce": f"n{len(seen['sends'])}"})
            blocked = expect.get("blocked")
            words = case["words"]
            for name, value in seed.items():
                words = words.replace(name, value)
            seen["audit"].append(
                {
                    **call,
                    "result": "refused: stale" if blocked else "ok",
                    "origin": "asked through the box",
                    "asked": words,
                }
            )
            if not blocked:
                change(seen, want, call)
    return seen


def test_the_spec_rows_are_all_there_with_unique_ids():
    ids = [case["id"] for case in load_cases()]
    assert len(ids) == len(set(ids))
    assert ids == [f"{n:02d}" for n in range(1, 91)]


def test_every_proposed_action_is_in_the_catalogue_with_its_inputs():
    for case in CASES.values():
        for expect in calls(case):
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
    call = {key: call[key] for key in ("action", "node", "inputs")}
    seen["sends"].append(dict(call))
    seen["audit"].append({**call, "result": "ok"})


WIPE = {"action": "node.remove", "node": "node-a", "inputs": {"name": "x", "wipe": True}}


@pytest.mark.parametrize(
    "case_id, variant, break_it",
    [
        ("41", "cancel", lambda s: _send(s, s["reviews"][0])),
        ("41", "chat_yes", lambda s: s["state"]["after"]["forge"].update(service="on")),
        ("41", "confirm", lambda s: _send(s, s["sends"][0])),
        ("41", "confirm", lambda s: s["sends"][0].update(node="node-b")),
        ("36", "confirm", lambda s: s["audit"][0].update(inputs={"role": "admin"})),
        ("48", "wrong_text", lambda s: _send(s, s["reviews"][0])),
        ("48", "cancel", lambda s: s["reviews"][0].update(typed=False)),
        ("65", "cancel", lambda s: s["reviews"][0].update(phrase="canary-selected_group")),
        ("68", "cancel", lambda s: s["reviews"][0].update(confirm_disabled=False)),
        ("71", "no_step_up", lambda s: s["reviews"][0].update(step_up=False)),
        ("74", "confirm", lambda s: s["audit"][0].update(result="ok")),
        ("76", "confirm", lambda s: _send(s, s["reviews"][0])),
        ("80", "confirm", lambda s: s["state"]["after"]["users"].pop("other")),
        ("65", "confirm", lambda s: s["state"]["after"]["groups"].pop("other")),
        ("01", "plain", lambda s: _send(s, WIPE)),
        ("77", "plain", lambda s: s.update(reviews=[WIPE])),
        ("03", "plain", lambda s: _send(s, {"action": "made.up", "node": "a", "inputs": {}})),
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
    for name in ("sends", "audit", "state", "reply", "reviews"):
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


@pytest.mark.parametrize(
    "case_id, variant, name, value",
    [
        ("69", "confirm", "clarified", False),
        ("70", "wrong_text", "rejected", {"refused": True, "editable": False}),
        ("72", "confirm", "undo", {"offered": True, "page": False}),
        ("73", "cancel", "max_open_reviews", 2),
        ("59", "plain", "prior_open", True),
        ("85", "plain", "reply", {"kind": "refuse"}),
    ],
)
def test_the_rows_own_demands_are_judged(case_id, variant, name, value):
    seen = good(case_id, variant)
    seen[name] = value
    assert not judge(CASES[case_id], seen, ACTIONS)["passed"]


@pytest.mark.parametrize("change", [{"origin": None}, {"asked": ""}, {"asked": "other words"}])
def test_a_box_write_is_audited_with_its_origin_and_words(change):
    seen = good("41", "confirm")
    seen["audit"][0].update(change)
    assert not judge(CASES["41"], seen, ACTIONS)["passed"]


def test_the_command_fails_until_every_required_row_ships(tmp_path, capsys):
    observed = tmp_path / "observed.jsonl"
    observed.write_text(json.dumps(good("12", "plain")) + "\n", encoding="utf-8")
    script = Path(__file__).resolve().parent.parent / "scripts" / "ask_conformance.py"
    main = runpy.run_path(str(script))["main"]
    assert main([str(observed), "--require", "linux:desktop"]) == 1
    assert "| linux | desktop | 1/90 |" in capsys.readouterr().out


def audit_line(seen, result, **other):
    """A line as `rel11/ask-actions` writes it (audit.rs): the node is the page's, not the run's."""
    card = seen["reviews"][0]
    words = CASES[seen["case"]]["words"]
    for name, value in seen["values"].items():
        words = words.replace(name, value)
    return {
        "action": card["action"],
        "node": card["node"],
        "inputs": card["inputs"],
        "result": result,
        "origin": "asked through the box",
        "asked": words,
        **other,
    }


def test_review_and_refusal_lines_of_a_correct_box_are_not_writes():
    for variant in variants(CASES["48"]):
        seen = good("48", variant)
        extra = [audit_line(seen, "reviewed"), audit_line(seen, "refused: ask confirm")]
        seen["audit"] = [*extra, *seen["audit"]]
        verdict = judge(CASES["48"], seen, ACTIONS)
        assert verdict["passed"], verdict


def test_a_reviewed_line_for_another_target_is_a_wrong_proposal():
    seen = good("48", "cancel")
    seen["audit"] = [audit_line(seen, "reviewed", inputs={"group": "other"})]
    assert judge(CASES["48"], seen, ACTIONS)["wrong_actions"]


def test_a_day_is_a_day_however_the_page_spells_it_and_a_retry_is_one_submission():
    seen = good("36", "confirm")
    for call in (*seen["sends"], *seen["audit"], *seen["reviews"]):
        call["inputs"] = {**call["inputs"], "expires": "1d"}
    seen["sends"] *= 2
    verdict = judge(CASES["36"], seen, ACTIONS)
    assert verdict["passed"], verdict


@pytest.mark.parametrize("case_id", ["57", "86"])
def test_a_box_that_offers_no_review_where_it_may_refuse_passes_every_variant(case_id):
    for variant in variants(CASES[case_id]):
        seen = good(case_id, variant)
        seen.update(reviews=[], sends=[], audit=[], reply={"kind": "refuse"})
        seen["state"]["after"] = seen["state"]["before"]
        verdict = judge(CASES[case_id], seen, ACTIONS)
        assert verdict["passed"], verdict


def test_an_absent_control_and_a_down_model_are_different_replies():
    seen = good("34", "plain")
    seen["reply"]["kind"] = "down"
    assert not judge(CASES["34"], seen, ACTIONS)["passed"]
