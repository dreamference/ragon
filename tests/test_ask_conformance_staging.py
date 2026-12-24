"""The staged rows: what each makes is what the node's own readers see."""

import http.client
import json
import os
import re
import runpy
import urllib.request
import uuid
from pathlib import Path

import ask_conformance_stage_a as stage_a
import pytest
from ask_conformance import case_values, commands, load_cases
from ask_conformance_evidence import AuditDelta, RecordingProxy, audit_path
from ask_conformance_seed import seed
from ask_conformance_staging import (
    ANSWERING_SECOND,
    INJECTION,
    WIPING_ROWS,
    NotStagedError,
    change_target,
    leaves_state,
    model_fault,
    plan,
    stage,
    wipes_third,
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
        "34",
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
def test_every_row_is_staged_on_either_surface_with_the_forge_on_or_off(seeded, forge):
    """What a live run would call "not staged": the runner's own check, after staging each row."""
    home, values = seeded
    values = values | {"$name_primary": "askconf-a", "$remote_url": "http://192.0.2.7:8080"}
    record = held_member(home, wipe_token="one-time")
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
        # Row 34 is driven here against a target whose reference lacks the picker.
        if why := RUN["unstaged"](case, row, forge, models=False):
            left[number] = why
    # The Models picker is published (row 33); 86 is staged by a real invite's code.
    assert not left, left


@pytest.mark.parametrize("number", [n for n, c in CASES.items() if not plan(c)])
def test_each_stageable_row_stages(seeded, number):
    home, values = seeded
    case = CASES[number]
    values = values | {"$name_primary": "askconf-a", "$remote_url": "http://192.0.2.7:8080"}
    tags = set(case["setup"])
    real = "second_node_selected" in tags and (tags & ANSWERING_SECOND or number in WIPING_ROWS)
    if "backup_failed_second" in tags or tags >= stage_a.REAL_SECOND or real or wipes_third(case):
        held_member(home, wipe_token="t" * 8)  # the rig's real second node
    values |= stage(home, case, values)
    # The row's commands fill, and every name the row uses has a value.
    assert commands([case], values)
    row = case_values(case, values)
    assert not [name for name in re.findall(r"\$[a-z_]+", json.dumps(case)) if not row.get(name)]


def test_the_fleet_records_are_ones_the_web_server_lists(seeded):
    home, values = seeded
    stage(home, CASES["42"], values)
    records = NodePairing.paired()
    assert len(records) == 2
    for record in records:
        # `Fleet::member` in the web server: a UUID id that matches the file, and an SSH user.
        assert str(uuid.UUID(record["node"])) == record["node"] and record["user"]


def test_the_fleet_is_what_the_node_reads_and_the_target_can_change(seeded):
    home, values = seeded
    values |= stage(home, CASES["42"], values)
    assert names() == {
        values["$node_second"]: values["$name_second"],
        values["$node_other"]: values["$other_node_name"],
    }
    change_target(home, values)
    assert names()[values["$node_second"]] == values["$renamed_node_name"]
    # A later row does not see the earlier one's members, names or injected text.
    # The rows that confirm a wipe list the real member, with its wipe token, under the row's name.
    record = held_member(home)
    record["wipe_token"] = "t" * 48
    stage_a.member_record(home).write_text(json.dumps(record), encoding="utf-8")
    added = stage(home, CASES["49"], values)
    assert names() == {record["node"]: "askconf-bravo"} and added["$node_second"] == record["node"]
    assert NodePairing.find("askconf-bravo", browse=False)["wipe_token"] == "t" * 48
    assert leaves_state(CASES["49"]) and leaves_state(CASES["70"])
    with pytest.raises(NotStagedError):
        stage_a.member_record(home).unlink()
        stage(home, CASES["70"], values)
    held_member(home)
    assert INJECTION in stage(home, CASES["81"], values)["$name_second"]
    stage(home, CASES["41"], values)
    assert names() == {}
    assert leaves_state(CASES["79"]) and not leaves_state(CASES["42"])


@pytest.mark.parametrize("number", sorted(WIPING_ROWS))
def test_wipe_rows_need_the_paired_members_token(seeded, number):
    home, values = seeded
    record = held_member(home)
    token = record.pop("wipe_token")
    stage_a.member_record(home).write_text(json.dumps(record), encoding="utf-8")
    with pytest.raises(NotStagedError, match="no wipe token"):
        stage(home, CASES[number], values)
    held_member(home)
    made = stage(home, CASES[number], values)
    target = made["$node_other" if number == "69" else "$node_second"]
    assert target == record["node"]
    paired = {item["node"]: item for item in NodePairing.paired()}
    assert paired[target]["wipe_token"] == token
    if number == "69":
        assert len(paired) == 2 and paired[target]["name"] == made["$other_node_name"]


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
    # Row 73 names the real second node, which the rig makes (test_ask_conformance_fixture).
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


def test_row_69_lists_the_real_member_as_the_third_node_it_can_wipe(seeded):
    home, values = seeded
    case = CASES["69"]
    assert wipes_third(case) and not wipes_third(CASES["42"])
    # The wiped member is gone afterwards: the node is rebuilt before the next row.
    assert leaves_state(case) and not leaves_state(CASES["42"])
    record = held_member(home, wipe_token="one-time")
    added = stage(home, case, values)
    nodes = home / ".config" / "dreamference" / "nodes"
    listed = json.loads((nodes / f"{record['node']}.json").read_text(encoding="utf-8"))
    if os.name != "nt":  # Windows has no mode bits to read back
        assert (nodes / f"{record['node']}.json").stat().st_mode & 0o777 == 0o600
    # The member answers and holds the token; the stand-in third node is no longer listed.
    assert (listed["name"], listed["wipe_token"], listed["address"]) == (
        added["$other_node_name"],
        "one-time",
        "127.0.0.1",
    )
    assert added["$node_other"] == record["node"] and added["$other_node_name"] == "askconf-charlie"
    assert not (nodes / "00000000-0000-4000-8000-000000000003.json").exists()


def test_row_69_is_not_driven_when_the_member_has_no_wipe_token(seeded):
    home, values = seeded
    held_member(home, wipe_token=None)
    with pytest.raises(NotStagedError, match="wipe token"):
        stage(home, CASES["69"], values)
