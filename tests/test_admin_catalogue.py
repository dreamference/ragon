"""Admin mode's action catalogue: the wheel copy (T2), the shared vectors (T3) and the §7.17 actions."""

import copy
import json
from pathlib import Path

import pytest

from dreamference.admin import catalogue
from dreamference.config.admin_settings import AdminSettings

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
    "backup.destination",
    "backup.destinations",
    "node.user.channels",
    "second-step.status",
    "second-step.enrol",
    "second-step.confirm",
    "second-step.remove",
    "node.user.second-step.reset",
    "airgap.status",
    "airgap.set",
)

# Actions that grant access or let a box or device in: never in an admin API key's set.
NO_KEY = (
    "fleet.run",
    "node.user.invite",
    "node.user.key",
    "remote.code",
    "signal.pair-code",
    "chat.pair-code",
    "chat.telegram.pair",
    "admin.key.mint",
    "admin.key.list",
    "admin.key.revoke",
    "backup.destination",
    "host.root-helper.install",
    "host.root-helper.remove",
    "second-step.enrol",
    "second-step.confirm",
    "second-step.remove",
    "node.user.second-step.reset",
    "airgap.set",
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
        for key in ("risk", "root", "long", "network", "cuts"):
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


def test_action_safe_offers_no_action_that_grants_access_or_can_reach_danger():
    actions = SECTION["actions"]
    for name in NO_KEY:
        assert name == "fleet.run" or actions[name].get("noKey") is True, name
        with pytest.raises(catalogue.AdminRefusalError):
            catalogue.vet_action_inputs(
                "admin.key.mint",
                {"name": "monitor", "actions": [name], "expires": "1d"},
                None,
                SECTION,
            )
    for name, action in actions.items():
        rules = action.get("when", [])
        # Such a rule refuses the call that it raises to every key, so the others may stay in a key.
        raised = [rule for rule in rules if not rule.get("keyRefused")]
        assert all(rule["risk"] == "danger" for rule in rules if rule.get("keyRefused")), name
        refused = action["risk"] == "danger" or action.get("noKey") or raised
        refused = refused or action.get("inherit")
        inputs = {"name": "monitor", "actions": [name], "expires": "1d"}
        if refused:
            with pytest.raises(catalogue.AdminRefusalError):
                catalogue.vet_action_inputs("admin.key.mint", inputs, None, SECTION)
        else:
            catalogue.vet_action_inputs("admin.key.mint", inputs, None, SECTION)


def test_the_code_that_lets_a_device_in_is_danger_and_never_in_a_key():
    assert SECTION["actions"]["remote.code"]["risk"] == "danger"
    assert SECTION["actions"]["remote.code"]["noKey"] is True


def test_text_refuses_a_leading_dash_and_text_n_still_works():
    refuse = pytest.raises(catalogue.AdminRefusalError)
    with refuse:
        catalogue.vet_action_inputs("gmail.search", {"query": "--help"}, None, SECTION)
    with refuse:
        catalogue.vet_action_inputs("night.every.add", {"daily": True, "task": "-x"}, None, SECTION)
    catalogue.vet_action_inputs("gmail.search", {"query": "a-b"}, None, SECTION)
    catalogue.vet_action_inputs(
        "night.every.add", {"daily": True, "task": "x" * 4000}, None, SECTION
    )


def test_inherit_carries_risk_and_root_of_the_wrapped_action():
    section = copy.deepcopy(SECTION)
    section["actions"]["host.setup"]["risk"] = "danger"
    inputs = {"action": "host.setup", "inputs": {}, "tag": "lab"}
    got = catalogue.effective("fleet.run", inputs, section)
    assert (got["risk"], got["root"]) == ("danger", "helper")
    section["actions"]["host.setup"]["root"] = "manual"
    assert catalogue.effective("fleet.run", inputs, section)["root"] == "manual"
    assert catalogue.effective("fleet.run", inputs, SECTION)["risk"] == "risky"


def test_fleet_export_cannot_be_granted_to_an_admin_key():
    with pytest.raises(catalogue.AdminRefusalError):
        catalogue.vet_action_inputs(
            "admin.key.mint",
            {"name": "monitor", "actions": ["fleet.export"], "expires": "1d"},
            None,
            SECTION,
        )


def test_the_backup_destination_is_its_own_danger_action():
    actions = SECTION["actions"]
    assert actions["backup.destination"]["risk"] == "danger"
    assert set(actions["backup.destination"]["inputs"]) == {"destination", "passphrase"}
    assert set(actions["backup.set"]["inputs"]) == {"every", "at"}
    assert actions["backup.restore"]["inputs"]["passphrase"] == "secret?"
    assert actions["backup.destinations"]["risk"] == "read"


def test_a_reset_names_a_chat_or_a_hand_over_and_never_neither():
    inputs = {"name": "user-one"}
    refuse = pytest.raises(catalogue.AdminRefusalError)
    with refuse:
        catalogue.vet_action_inputs("node.user.reset", inputs, None, SECTION)
    with refuse:
        catalogue.vet_action_inputs(
            "node.user.reset", {**inputs, "channel": "x", "handOver": True}, None, SECTION
        )
    catalogue.vet_action_inputs("node.user.reset", {**inputs, "channel": "x"}, None, SECTION)
    catalogue.vet_action_inputs("node.user.reset", {**inputs, "handOver": True}, None, SECTION)
    assert SECTION["actions"]["node.user.channels"]["risk"] == "read"
    assert "node.user.channels" in SECTION["pickLists"]


def test_the_settings_writer_accepts_only_listed_fields():
    assert "planned" not in SECTION["actions"]["settings.set"]
    refuse = pytest.raises(catalogue.AdminRefusalError)
    with refuse:
        catalogue.vet_action_inputs(
            "settings.set", {"section": "server", "values": {"maxSessions": 8}}, None, SECTION
        )
    listed = {**SECTION, "settingsFields": {"server": {"maxSessions": "int:1..64", "gate": "bool"}}}
    catalogue.vet_action_inputs(
        "settings.set",
        {"section": "server", "values": {"maxSessions": 8, "gate": True}},
        None,
        listed,
    )
    for values in ({"maxSessions": 65}, {"gate": 1}, {"other": True}):
        with refuse:
            catalogue.vet_action_inputs(
                "settings.set", {"section": "server", "values": values}, None, listed
            )
    with refuse:
        catalogue.vet_action_inputs(
            "settings.set", {"section": "web", "values": {"gate": True}}, None, listed
        )
    assert SECTION["actions"]["cert.revoke"]["cuts"] is True


def test_settings_fields_equal_the_admin_settings_table():
    """Drift guard: policy.json's settingsFields is AdminSettings.settings_fields(), nothing else."""
    assert SECTION["settingsFields"] == AdminSettings.settings_fields()
    for fields in SECTION["settingsFields"].values():
        for kind in fields.values():
            assert kind == "bool" or kind.startswith("int:")


def test_every_listed_setting_is_accepted_and_one_past_its_range_refused():
    for section, fields in SECTION["settingsFields"].items():
        for name, kind in fields.items():
            good = True if kind == "bool" else int(kind.removeprefix("int:").split("..")[1])
            catalogue.vet_action_inputs(
                "settings.set", {"section": section, "values": {name: good}}, None, SECTION
            )
            bad = 1 if kind == "bool" else good + 1
            with pytest.raises(catalogue.AdminRefusalError):
                catalogue.vet_action_inputs(
                    "settings.set", {"section": section, "values": {name: bad}}, None, SECTION
                )
