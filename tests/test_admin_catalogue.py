"""Admin mode's action catalogue: the wheel copy (T2), the shared vectors (T3) and the §7.17 actions."""

import copy
import json
from pathlib import Path

import pytest

from dreamference.admin import catalogue

ROOT = Path(__file__).resolve().parent.parent
POLICY = ROOT / "ragon-rs" / "web" / "policy.json"
VECTORS = json.loads(
    (ROOT / "ragon-rs" / "web" / "vectors" / "admin.json").read_text(encoding="utf-8")
)
SECTION = json.loads(POLICY.read_text(encoding="utf-8"))["adminActions"]

# §7.17: the actions of the areas added by answers 11 to 63.
AREA_ACTIONS = (
    "dashboard.summary",
    "metrics.history",
    "alerts.list",
    "alerts.set",
    "fleet.tag.set",
    "fleet.run",
    "placement.show",
    "placement.set",
    "maintenance.on",
    "maintenance.off",
    "audit.search",
    "audit.export",
    "admin.key.mint",
    "admin.key.list",
    "backup.status",
    "backup.set",
    "backup.now",
    "backup.restore",
    "storage.usage",
    "storage.clean",
    "settings.get",
    "settings.set",
    "cert.list",
    "cert.renew",
    "cert.revoke",
    "labs.list",
    "energy.show",
    "quiet-hours.set",
    "services.restart",
    "diag.bundle",
    "fleet.export",
    "fleet.import",
)


def _strings(value):
    """Every string a message carries, keys included."""
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for key, item in value.items():
            yield key
            yield from _strings(item)
    elif isinstance(value, list):
        for item in value:
            yield from _strings(item)


def test_the_wheel_copy_equals_the_policy_section_byte_for_byte():
    """T2: the runner checks against the same bytes the web server and the desktop parse."""
    wheel = catalogue.CATALOGUE_PATH.read_bytes()
    assert wheel == (json.dumps(SECTION, indent=2) + "\n").encode("utf-8")
    assert catalogue.load_catalogue() == SECTION


def test_the_catalogue_is_well_formed():
    catalogue.check_catalogue(SECTION)


@pytest.mark.parametrize("name", AREA_ACTIONS)
def test_every_area_action_is_in_the_catalogue(name):
    assert name in SECTION["actions"]


@pytest.mark.parametrize("case", VECTORS["cases"], ids=lambda case: case["name"])
def test_every_admin_vector_holds_and_no_refusal_repeats_a_value(case):
    """T3: the same file policy.rs and policy.ts run."""
    message = case["message"]
    try:
        catalogue.vet_admin_message(message, VECTORS["lists"], SECTION)
    except catalogue.AdminRefusalError as refusal:
        assert not case["accept"], f"refused: {refusal}"
        text = str(refusal)
        named = set(SECTION["actions"]) | set(SECTION["messages"])
        for value in _strings(message):
            if len(value) >= 8 and value not in named and not value.isidentifier():
                assert value not in text, f"the refusal repeats {value!r}"
        return
    assert case["accept"], "accepted"
    if message["type"] == "admin/run":
        got = catalogue.effective(message["action"], message["inputs"], SECTION)
        for key in ("risk", "long", "network", "cuts"):
            if key in case:
                assert got[key] == case[key], key


def test_the_vectors_cover_every_refusal_t3_names():
    names = " ".join(case["name"] for case in VECTORS["cases"] if not case["accept"])
    for needle in (
        "unknown action",
        "unknown input",
        "the port as text",
        "out of range",
        "too long",
        "control character",
        "typed",
        "not in the list",
    ):
        assert needle in names, needle


def test_a_pick_value_without_its_list_is_checked_for_form_only():
    inputs = {"name": "charlie", "offSeconds": 20, "waitMinutes": 10}
    catalogue.vet_action_inputs("node.power-cycle", inputs, None, SECTION)
    with pytest.raises(catalogue.AdminRefusalError):
        catalogue.vet_action_inputs("node.power-cycle", {**inputs, "name": "a/b"}, None, SECTION)


def test_a_true_rule_does_not_match_the_number_one():
    assert catalogue.effective("node.power-cycle", {"force": True}, SECTION)["risk"] == "danger"
    assert catalogue.effective("node.power-cycle", {"force": False}, SECTION)["risk"] == "risky"


@pytest.mark.parametrize("breakage", ["kind", "pick", "rule", "risk"])
def test_a_malformed_catalogue_is_refused_at_load(breakage):
    section = copy.deepcopy(SECTION)
    action = section["actions"]["server.start"]
    if breakage == "kind":
        action["inputs"]["port"] = "port:big"
    elif breakage == "pick":
        action["inputs"]["engine"] = "pick:no.such.list"
    elif breakage == "rule":
        action["when"] = [{"field": "absent", "equals": True, "risk": "danger"}]
    else:
        action["risk"] = "scary"
    with pytest.raises(ValueError):
        catalogue.check_catalogue(section)


def test_no_page_rows_are_not_actions():
    assert not set(SECTION["noPage"]) & set(SECTION["actions"])
