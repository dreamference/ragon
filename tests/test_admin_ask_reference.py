"""The Ask Ragon box's installed reference (Admin spec §18.2) is generated and covers the CLI, catalogue and pages."""

import importlib.util
import json
import pathlib
import re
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


def test_the_committed_reference_is_the_generated_one(generator):
    assert generator.generate() == REFERENCE.read_text(encoding="utf-8"), (
        "ragon-rs/web/admin-reference.json is out of date: run "
        "`.venv/bin/python scripts/gen_admin_ask_reference.py`"
    )


def test_every_cli_command_path_is_in_the_reference(generator, reference):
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


def test_every_write_runs_through_the_ordinary_admin_route(reference):
    for action in reference["actions"]:
        assert action["route"] == {"message": "admin/run", "path": "/api/admin/run"}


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


def test_the_reference_carries_no_secret_shaped_value(reference):
    text = REFERENCE.read_text(encoding="utf-8")
    for shape in SECRET_SHAPES:
        assert not re.search(shape, text), shape
    assert reference["version"] == 1
