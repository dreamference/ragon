"""The Ask Ragon box's installed reference (Admin spec §18.2) is generated and covers the CLI, catalogue and pages."""

import importlib.util
import json
import pathlib
import re
import sys
from types import ModuleType
from typing import Any, Final

import pytest

ROOT: Final[pathlib.Path] = pathlib.Path(__file__).resolve().parent.parent
REFERENCE: Final[pathlib.Path] = ROOT / "ragon-rs" / "web" / "admin-reference.json"
POLICY: Final[pathlib.Path] = ROOT / "ragon-rs" / "web" / "policy.json"
SECRET_SHAPES: Final[tuple[str, ...]] = (
    r"BEGIN [A-Z ]*PRIVATE KEY",
    r"\bghp_[A-Za-z0-9]{20,}",
    r"\bsk-[A-Za-z0-9]{20,}",
    r"\bxox[bp]-[A-Za-z0-9-]{10,}",
    r"\bAKIA[0-9A-Z]{16}\b",
)
PAGES: Final[pathlib.Path] = (
    ROOT / "desktop" / "ui" / "src" / "admin" / "ask" / "pages.generated.json"
)


def _generator() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "gen_admin_ask_reference", ROOT / "scripts" / "gen_admin_ask_reference.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def generator() -> ModuleType:
    return _generator()


@pytest.fixture(scope="module")
def reference() -> dict[str, Any]:
    return json.loads(REFERENCE.read_text(encoding="utf-8"))


@pytest.fixture(scope="module")
def catalogue() -> dict[str, Any]:
    return json.loads(POLICY.read_text(encoding="utf-8"))["adminActions"]


def test_the_committed_reference_is_the_generated_one(generator, monkeypatch):
    monkeypatch.setattr(sys, "platform", "linux")  # the reference describes a Linux node
    assert generator.generate() == REFERENCE.read_text(encoding="utf-8"), (
        "ragon-rs/web/admin-reference.json is out of date: run "
        "`.venv/bin/python scripts/gen_admin_ask_reference.py`"
    )


def test_the_published_reference_ids_are_the_reference_s_own(generator):
    published = generator.IDS.read_text(encoding="utf-8")
    assert published == generator.reference_ids(REFERENCE.read_text(encoding="utf-8")), (
        "tests/data/ask_conformance/reference_ids.json is out of date: run "
        "`.venv/bin/python scripts/gen_admin_ask_reference.py`"
    )
    ids = json.loads(published)
    for kind in ("pages", "actions"):
        assert len(set(ids[kind])) == len(ids[kind]), f"duplicate {kind} ids"
    # A control id repeats only when one action is presented on several pages (a binding to it is ambiguous).
    repeated = {control for control in ids["controls"] if ids["controls"].count(control) > 1}
    assert repeated <= set(ids["actions"]), repeated - set(ids["actions"])


def test_every_cli_command_path_is_in_the_reference(generator, reference, monkeypatch):
    monkeypatch.setattr(sys, "platform", "linux")  # the reference describes a Linux node
    paths = [entry["path"] for entry in generator.command_paths()]
    assert paths, "the parser walk found no command"
    assert [entry["path"] for entry in reference["cli"]] == paths


def test_every_catalogue_action_is_in_the_reference_once(reference, catalogue):
    ids = [action["id"] for action in reference["actions"]]
    assert sorted(ids) == sorted(catalogue["actions"])
    assert len(ids) == len(set(ids))


def test_every_no_page_command_is_explain_only(reference, catalogue):
    by_path = {entry["path"]: entry for entry in reference["cli"]}
    for path, reason in catalogue["noPage"].items():
        if path in by_path:
            assert by_path[path]["noPage"] == reason
            assert by_path[path]["action"] is None


def test_every_page_control_is_in_the_reference(reference):
    assert reference["controls"] == json.loads(PAGES.read_text(encoding="utf-8"))
    pages = {page["id"] for page in reference["pages"]}
    seen: set[tuple[str, str]] = set()
    for control in reference["controls"]:
        assert control["page"] in pages, control
        key = (control["page"], control["id"])
        assert key not in seen, key
        seen.add(key)


def test_controls_name_real_actions_and_inputs(reference, catalogue):
    actions = catalogue["actions"]
    for control in reference["controls"]:
        if control["kind"] == "action":
            assert control["action"] == control["id"] in actions
        elif control["kind"] == "field":
            assert control["field"] in actions[control["action"]]["inputs"], control
        elif control["kind"] == "fact":
            assert control["id"].startswith(f"fact.{control['page']}."), control
        else:
            assert control["id"] not in actions, control


def test_an_action_s_controls_are_registered_page_controls(reference):
    registered = {f"{c['page']}/{c['id']}" for c in reference["controls"]}
    for action in reference["actions"]:
        assert set(action["controls"]) <= registered, action["id"]
        assert action["pages"] == sorted({c.split("/", 1)[0] for c in action["controls"]})


REGISTRY: Final[pathlib.Path] = ROOT / "ragon-rs" / "web" / "admin-rest.json"


def test_every_action_runs_through_its_named_operation_of_the_admin_rest_api(reference):
    operations = {op["id"]: op for op in json.loads(REGISTRY.read_text(encoding="utf-8"))}
    for action in reference["actions"]:
        operation = operations[action["id"]]
        assert operation["binding"] == "catalogue", action["id"]
        assert action["route"] == {
            "operationId": operation["id"],
            "method": operation["method"],
            "path": "/api/admin/v1" + operation["path"],
            "scope": operation.get("scope"),
            "authority": operation["authority"],
        }, action["id"]
        assert "/api/admin/run" not in json.dumps(action["route"])
    remove = next(a for a in reference["actions"] if a["id"] == "node.group.remove")
    assert remove["route"]["method"] == "POST"
    assert remove["route"]["path"] == "/api/admin/v1/nodes/{nodeId}/account-groups:remove"


def test_the_pending_registry_facts_agree_with_the_registry_once_it_carries_them(generator):
    operations = {op["id"]: op for op in json.loads(REGISTRY.read_text(encoding="utf-8"))}
    for action, facts in generator.REGISTRY_PENDING.items():
        assert action in operations, action
        for key, value in facts.items():
            if key in operations[action]:
                assert operations[action][key] == value, (action, key)
    for operation in operations.values():
        if operation.get("destructive"):
            assert generator.REGISTRY_PENDING.get(operation["id"], {}).get("destructive"), (
                operation["id"]
            )


def test_every_destructive_action_needs_the_typed_object(reference, generator):
    """Spec 18.2 and rows 48, 65-68, 72-76, 80: a destructive action needs the typed object.

    Danger, or flagged by the registry (the group removal is risky): the administrator types the affected
    object in the trusted page.
    """
    by_id = {action["id"]: action for action in reference["actions"]}
    flagged = {a for a, facts in generator.REGISTRY_PENDING.items() if facts.get("destructive")}
    for action in reference["actions"]:
        confirm = action["confirm"]
        destructive = action["risk"] == "danger" or action["id"] in flagged
        assert confirm.get("destructive", False) is destructive, action["id"]
        if destructive:
            assert confirm["kind"] == "typed", action["id"]
            assert (
                confirm["typed"]["object"] == "node"
                or confirm["typed"]["object"] in action["inputs"]
            ), action["id"]
    group = by_id["node.group.remove"]
    assert group["risk"] == "risky"
    assert group["confirm"]["kind"] == "typed" and group["confirm"]["typed"]["object"] == "group"
    assert by_id["node.user.purge"]["confirm"]["typed"]["object"] == "name"
    assert by_id["chat.group.member-remove"]["confirm"]["typed"]["object"] == "group"


def test_undo_is_the_page_s_own_and_never_invented(reference):
    """Spec 18.2 page-supported undo and row 72: the page's own undo, never invented.

    Group removal has none; an inverse is offered only when the catalogue has it and a page presents it,
    carrying the object over.
    """
    by_id = {action["id"]: action for action in reference["actions"]}
    assert by_id["node.group.remove"]["undo"] is None
    assert by_id["node.user.purge"]["undo"] is None
    assert by_id["node.user.remove"]["undo"]["action"] == "node.user.restore"
    assert by_id["node.user.promote"]["undo"]["action"] == "node.user.demote"
    assert by_id["forge.on"]["undo"]["action"] == "forge.off"
    for action in reference["actions"]:
        undo = action["undo"]
        if undo is None:
            continue
        inverse = by_id[undo["action"]]
        assert inverse["controls"] and undo["controls"] == inverse["controls"], action["id"]
        assert set(undo["carries"]) <= set(action["inputs"]) & set(inverse["inputs"]), action["id"]


def test_danger_needs_the_page_s_typed_confirmation(reference):
    for action in reference["actions"]:
        dangerous = action["risk"] == "danger" or any(
            r.get("risk") == "danger" for r in action["when"]
        )
        confirm = action["confirm"]
        if action["risk"] == "danger":
            assert confirm["kind"] == "typed", action["id"]
        if dangerous:
            typed = confirm["typed"]
            assert typed["accountsOn"] == "stepUpPassword" and typed["accountsOff"] == "nodeName"
            assert typed["object"] == "node" or typed["object"] in action["inputs"], action["id"]
        if action["risk"] != "read" or action["when"]:
            assert confirm["kind"] in ("click", "typed") and confirm["cancel"] is True, action["id"]


def test_an_admin_invite_resolves_to_danger(reference):
    invite = next(action for action in reference["actions"] if action["id"] == "node.user.invite")
    assert invite["confirm"]["kind"] == "click"
    assert invite["confirm"]["typedWhen"] == [
        {"field": "role", "equals": "admin", "risk": "danger"}
    ]
    assert invite["scope"] == "primary"


def test_secret_and_upload_inputs_stay_on_the_page(reference):
    for action in reference["actions"]:
        for field, spec in action["inputs"].items():
            if spec["kind"].startswith(("secret", "upload:")):
                assert spec["pageOnly"] is True, f"{action['id']}.{field}"


def test_only_presented_writes_can_be_proposed(reference):
    for action in reference["actions"]:
        if action["proposable"]:
            assert action["controls"], action["id"]
            assert action["risk"] != "read" or action["when"], action["id"]
            assert "planned" not in action, action["id"]
        else:
            assert action["notProposable"], action["id"]


def test_admin_key_mint_links_to_the_primary_keys_page_without_a_proposal(reference):
    mint = next(action for action in reference["actions"] if action["id"] == "admin.key.mint")
    assert mint["scope"] == "primary"
    assert mint["pages"] == ["keys"]
    assert mint["proposable"] is False


def test_the_reference_carries_no_secret_shaped_value(reference):
    text = REFERENCE.read_text(encoding="utf-8")
    for shape in SECRET_SHAPES:
        assert not re.search(shape, text), shape
    assert reference["version"] == 2


ASK_PAGES: Final[pathlib.Path] = ROOT / "ragon-rs" / "web" / "prompts" / "admin-ask"
ADMIN_SPEC: Final[pathlib.Path] = ROOT / "specs" / "DREAMFERENCE_RAGON_ADMIN_UI.md"


def _plain(words: str) -> str:
    return " ".join(re.findall(r"[a-z0-9]+", words.lower()))


# Words that carry no request: a row reworded with them is still the row (owner answer Q4a: never).
_FILLER = frozenset(
    [
        "please",
        "can",
        "could",
        "would",
        "will",
        "you",
        "i",
        "we",
        "me",
        "my",
        "our",
        "the",
        "a",
        "an",
        "just",
        "now",
        "kindly",
        "to",
    ]
)


def _close(example: str, row: str) -> bool:
    """An example is a row's rewording when, without filler words, three quarters of their words are shared."""
    mine = set(_plain(example).split()) - _FILLER
    theirs = set(_plain(row).split()) - _FILLER
    return bool(mine | theirs) and len(mine & theirs) >= 0.75 * len(mine | theirs)


def test_the_ask_pages_worked_examples_are_not_conformance_rows() -> None:
    """The pages teach by their own examples: none repeats the words of a §18.3 conformance row."""
    rows = {
        _plain(match.group(1))
        for match in re.finditer(
            r"^\| \d\d \| ([^|]+) \|", ADMIN_SPEC.read_text(encoding="utf-8"), re.M
        )
    }
    assert len(rows) > 60, "the §18.3 table is read"
    examples = [
        re.sub(r"^\[[^\]]*\]\s*", "", line[3:])
        for page in sorted(ASK_PAGES.glob("*.md"))
        for line in page.read_text(encoding="utf-8").splitlines()
        if line.startswith("Q: ")
    ]
    assert len(examples) >= 40, (
        "every family page has its examples, the answer and clarify pages six"
    )
    assert [(words, row) for words in examples for row in rows if _close(words, row)] == []
    assert _close(
        "Please create a user invite for one hour.", "Create a user invite for one hour"
    ), "a reworded row is caught"
