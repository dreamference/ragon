"""The cases name controls symbolically; each name must mean one control of the reference."""

import json
from pathlib import Path

from ask_conformance import CASES_PATH, control_bindings, load_cases

LIVE = Path(__file__).resolve().parent.parent / "ragon-rs" / "web" / "admin-reference.json"
BOUND = control_bindings()


def reference():
    """The reference's ids: the generated file where it is in the tree, else the copied ids."""
    if LIVE.exists():
        found = json.loads(LIVE.read_text(encoding="utf-8"))
        return {
            kind: [item["id"] for item in found[kind]] for kind in ("pages", "controls", "actions")
        }
    return json.loads(CASES_PATH.with_name("reference_ids.json").read_text(encoding="utf-8"))


def test_every_name_a_case_uses_is_bound_and_no_binding_is_left_over():
    cases = json.loads(CASES_PATH.read_text(encoding="utf-8"))["cases"]
    used = set()
    for case in cases:
        expect = case["expect"]
        used.update(expect.get("evidence", []))
        used.update([expect["target"]] if expect.get("target") else [])
        advisor = case.get("advisor", {})
        used.update([advisor["target"]] if advisor.get("target") else [])
    assert used == set(BOUND)


def test_every_binding_names_its_control_or_the_disabled_models_action():
    ids = reference()
    for name, bound in BOUND.items():
        if name == "models.model-name":
            field = "main-model.set.modelName"
            if field not in ids["controls"]:
                assert bound == "main-model.set"
                assert ids["actions"].count(bound) == 1
                assert bound not in ids["controls"]
                continue
            assert bound == field
        assert ids["controls"].count(bound) == 1, f"{name}: {bound} is not one of the controls"
    assert len(set(BOUND.values())) == len(BOUND)


def test_the_loaded_cases_carry_reference_ids():
    named = {case["id"]: case["expect"] for case in load_cases()}
    assert named["33"]["target"] == BOUND["models.model-name"]
    assert named["17"]["target"] == "node.user.invite.role"
    assert named["05"]["evidence"] == ["fact.dashboard.memory"]


def test_every_action_a_case_proposes_is_in_the_reference():
    ids = reference()
    for case in load_cases():
        for call in [case["expect"], *case["expect"].get("also", [])]:
            assert call.get("action", ids["actions"][0]) in ids["actions"], case["id"]
