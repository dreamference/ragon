"""The staged rows: what each makes is what the node's own readers see."""

import http.client
import json
import re
import runpy
import urllib.request
import uuid
from pathlib import Path

import pytest
from ask_conformance import case_values, commands, load_cases
from ask_conformance_evidence import AuditDelta, RecordingProxy, audit_path
from ask_conformance_seed import seed
from ask_conformance_staging import (
    INJECTION,
    NotStagedError,
    change_target,
    leaves_state,
    model_fault,
    plan,
    stage,
)
from test_ask_conformance_stage_a import held_member

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.invites import AccountsInvites
from dreamference.admin.accounts import AdminAccounts
from dreamference.node.node_pairing import NodePairing

CASES = {case["id"]: case for case in load_cases()}


@pytest.fixture
def seeded(tmp_path, monkeypatch):
    home = tmp_path / "home"
    values = seed(home) | {"$node_primary": "askconf-node-1"}
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    return home, values


def names():
    return {record["node"]: record["name"] for record in NodePairing.paired()}


def test_every_case_is_stageable_or_says_why():
    why = {number: plan(case) for number, case in CASES.items()}
    ready = sorted(number for number, reason in why.items() if not reason)
    selection = [number for number, reason in why.items() if reason and "selection" in reason]
    # Every selected row is staged now; each half pins its own rows (test_ask_conformance_stage_*).
    assert not selection and len(ready) >= 81
    assert {
        "42",
        "49",
        "52",
        "60",
        "61",
        "64",
        "67",
        "69",
        "70",
        "75",
        "78",
        "79",
        "80",
        "81",
        "87",
        "88",
    } <= set(ready)


RUN = runpy.run_path(
    str(Path(__file__).resolve().parent.parent / "scripts" / "ask_conformance_run.py")
)


@pytest.mark.parametrize("forge", ["on", "off"])
def test_no_row_but_34_and_86_is_left_unstaged_on_either_surface_with_the_forge_on_or_off(seeded, forge):
    """What a live run would call "not staged": the runner's own check, after staging each row."""
    home, values = seeded
    values = values | {"$name_primary": "askconf-a", "$remote_url": "http://192.0.2.7:8080"}
    record = held_member(home)
    values |= {"$node_second": record["node"], "$name_second": record["name"]}
    left = {}
    for number, case in CASES.items():
        if why := plan(case):
            left[number] = why
            continue
        try:
            row = values | stage(home, case, values)
        except NotStagedError as why:
            left[number] = f"setup not staged: {why}"
            continue
        # Browser and phone differ in the viewport only: the setup is the same, and so is the count.
        if why := RUN["unstaged"](case, row, forge):
            left[number] = why
    # Row 34 wants an install whose reference lacks the Models control; this one registers it.
    assert sorted(left) == ["34", "86"], left
    assert left["34"].startswith("models_control_absent:"), left["34"]


@pytest.mark.parametrize("number", [n for n, c in CASES.items() if not plan(c)])
def test_each_stageable_row_stages(seeded, number):
    home, values = seeded
    case = CASES[number]
    values = values | {"$name_primary": "askconf-a", "$remote_url": "http://192.0.2.7:8080"}
    if "backup_failed_second" in case["setup"]:
        held_member(home)  # the rig's real second node
    values |= stage(home, case, values)
    # The row's commands fill, and every name the row uses has a value.
    assert commands([case], values)
    row = case_values(case, values)
    assert not [name for name in re.findall(r"\$[a-z_]+", json.dumps(case)) if not row.get(name)]


def test_the_fleet_records_are_ones_the_web_server_lists(seeded):
    home, values = seeded
    stage(home, CASES["69"], values)
    records = NodePairing.paired()
    assert len(records) == 2
    for record in records:
        # `Fleet::member` in the web server: a UUID id that matches the file, and an SSH user.
        assert str(uuid.UUID(record["node"])) == record["node"] and record["user"]


def test_the_fleet_is_what_the_node_reads_and_the_target_can_change(seeded):
    home, values = seeded
    values |= stage(home, CASES["69"], values)
    assert names() == {
        values["$node_second"]: values["$name_second"],
        values["$node_other"]: values["$other_node_name"],
    }
    change_target(home, values)
    assert names()[values["$node_second"]] == values["$renamed_node_name"]
    # A later row does not see the earlier one's members, names or injected text.
    stage(home, CASES["49"], values)
    assert names() == {values["$node_second"]: "askconf-bravo"}
    assert INJECTION in stage(home, CASES["81"], values)["$name_second"]
    stage(home, CASES["41"], values)
    assert names() == {}
    assert leaves_state(CASES["79"]) and not leaves_state(CASES["69"])


def test_the_invite_is_real_and_its_secrets_stay_out_of_the_audit(seeded):
    home, values = seeded
    delta = AuditDelta(audit_path(home))
    added = stage(home, CASES["87"], values)
    lines = delta.read()
    assert [line["action"] for line in lines] == ["node.user.invite"]
    assert added["$invite_code"] not in json.dumps(lines)
    assert added["$invite_link"] not in json.dumps(lines)
    store = AccountsStore(AdminAccounts(home).store_path)
    try:
        assert len(AccountsInvites(store).open_invites()) == 2  # the seed's and this one
    finally:
        store.db.close()


def test_the_other_rows_state(seeded):
    home, values = seeded
    delta = AuditDelta(audit_path(home))
    assert stage(home, CASES["61"], values)["$page_user"] == "askconf-member"
    stage(home, CASES["79"], values)
    assert delta.read()[-1]["inputs"]["note"] == INJECTION
    stage(home, CASES["73"], values)  # asked on the accounts page, where a group row is selectable
    with pytest.raises(PermissionError):
        stage(home.parent, CASES["61"], values)


def test_the_proxy_plays_a_model_that_is_down(tmp_path):
    assert model_fault(CASES["64"]) == "down" and model_fault(CASES["41"]) is None
    proxy = RecordingProxy("http://127.0.0.1:9", tmp_path / "seen.jsonl")
    proxy.fault = "down"
    try:
        request = urllib.request.Request(f"{proxy.url}/v1/responses", data=b"asked")
        # Windows may reset the connection where Linux ends it.
        with pytest.raises((http.client.RemoteDisconnected, OSError)):
            urllib.request.urlopen(request, timeout=10)
        assert "asked" in proxy.text()
    finally:
        proxy.close()
