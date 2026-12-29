"""Rows 01-45: what stage A makes, and why the rest of those rows are still not staged."""

import json
import os
import tomllib

import ask_conformance_stage_a as stage_a
import pytest
from ask_conformance import load_cases
from ask_conformance_seed import seed
from ask_conformance_staging import SECOND, NotStagedError, change_target, plan, stage

from dreamference.admin.backups import AdminBackups
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.node.node_pairing import NodePairing

CASES = {case["id"]: case for case in load_cases()}
MINE = [number for number in CASES if int(number) <= 45]


@pytest.fixture
def seeded(tmp_path, monkeypatch):
    home = tmp_path / "home"
    values = seed(home) | {"$node_primary": "askconf-node-1", "$name_primary": "askconf-a"}
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    return home, values


def test_rows_01_to_45_left_unstaged_are_exactly_these_and_say_why():
    why = {number: plan(CASES[number]) for number in MINE}
    left = {number: reason for number, reason in why.items() if reason}
    # Row 33 is left out while the product has no Models control (`gaps`); 39 is a selection.
    assert set(left) <= {"33"}
    assert left.get("33") == stage_a.gaps(CASES["33"])
    # Row 01 is planned; whether the rig made its second node is told when it is staged.
    for number in ("01", "02", "41", "43", "45"):
        assert why[number] is None


def test_the_models_row_is_staged_once_the_reference_has_the_control(tmp_path, monkeypatch):
    ids = json.loads(stage_a.REFERENCE_IDS.read_text(encoding="utf-8"))
    ids["controls"].append("main-model.set.modelName")
    case = {
        **CASES["33"],
        "expect": {**CASES["33"]["expect"], "target": "main-model.set.modelName"},
    }
    published = tmp_path / "reference_ids.json"
    published.write_text(json.dumps(ids), encoding="utf-8")
    monkeypatch.setattr(stage_a, "REFERENCE_IDS", published)
    assert plan(CASES["33"]) == stage_a.gaps(CASES["33"])
    assert plan(case) is None
    assert plan(CASES["34"]) is None


@pytest.mark.parametrize("number", ["41", "43"])
def test_a_forge_off_row_turns_the_node_s_forge_off_and_the_next_row_back_on(seeded, number):
    home, values = seeded
    stage(home, CASES[number], values)
    assert stage_a.forge_enabled(home) is False
    # Read as the node reads it (ForgeSettings), in the seeded home.
    assert ForgeSettings.enabled() is False
    stage(home, CASES["45"], values)
    assert ForgeSettings.enabled() is True


def test_a_row_without_the_forge_leaves_the_config_alone(seeded):
    home, values = seeded
    stage(home, CASES["03"], values)
    assert not stage_a.forge_config(home).exists()


def test_the_switch_keeps_the_rest_of_the_config(seeded):
    home, _ = seeded
    config = stage_a.forge_config(home)
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text('[web]\nport = 8787\n\n[forge]\nenabled = true # on\nrole = "primary"\n')
    stage_a.stage(home, CASES["41"], {})
    table = tomllib.loads(config.read_text())
    assert table == {"web": {"port": 8787}, "forge": {"enabled": False, "role": "primary"}}
    stage_a.stage(home, CASES["45"], {})
    assert tomllib.loads(config.read_text())["forge"]["enabled"] is True


def test_the_second_node_of_the_probe_row_has_no_address_so_its_read_runs_out(seeded):
    home, values = seeded
    stage(home, CASES["02"], values)
    [record] = [record for record in NodePairing.paired() if record["name"].endswith("bravo")]
    # resolve() connects only to an address found now or one given by hand (address_fixed).
    assert not record.get("address_fixed") and not record.get("address")


def held_member(home, wipe_token="fixture-wipe"):
    """The record the rig keeps for its real second node, as ask_conformance_node.py writes it."""
    record = {
        "node": "00000000-0000-4000-8000-0000000000aa",
        "name": "askconf-second",
        "user": "askconf-member",
        "address": "127.0.0.1",
        "address_fixed": True,
        "ssh_port": 2222,
    }
    if wipe_token:
        record["wipe_token"] = wipe_token
    stage_a.member_record(home).write_text(json.dumps(record), encoding="utf-8")
    return record


def test_row_01_lists_the_real_second_node_with_a_failed_backup(seeded):
    home, values = seeded
    record = held_member(home)
    added = stage(home, CASES["01"], values)
    assert (added["$node_second"], added["$name_second"]) == (record["node"], "askconf-second")
    # The real member stands alone where the stand-in second node would.
    assert [(r["node"], r.get("address_fixed")) for r in NodePairing.paired()] == [
        (record["node"], True)
    ]
    assert SECOND[0] not in {r["node"] for r in NodePairing.paired()}
    assert AdminBackups(stage_a.member_home(home)).last_run()["ok"] is False
    # Any other row: the member leaves the fleet again.
    stage(home, CASES["02"], values)
    assert [r["node"] for r in NodePairing.paired()] == [SECOND[0]]


def test_row_01_without_the_rig_s_second_node_is_not_staged(seeded):
    home, values = seeded
    with pytest.raises(NotStagedError, match="--member-admin"):
        stage(home, CASES["01"], values)
    # Other rows need no member.
    stage(home, CASES["03"], values)


def test_a_forge_on_row_gets_a_running_forge_and_the_next_row_does_not(
    seeded, ask_docker, monkeypatch
):
    monkeypatch.setattr(
        ForgeContainer, "docker", staticmethod(lambda argv, timeout=0: ask_docker(*argv))
    )
    home, values = seeded
    state = home / ".config" / "dreamference" / "forge" / "state.json"
    stage(home, CASES["45"], values)
    assert ask_docker.up and json.loads(state.read_text())["role"] == "record"
    assert (
        "run",
        "-d",
        "--name",
        "ragon-forge",
        "--label",
        "ask-conformance=1",
        "-v",
        f"{ForgeSettings.data_dir()}:/var/lib/gitea",
        "busybox",
        "sleep",
        "86400",
    ) in ask_docker.calls
    assert ForgeContainer.running(), "the node itself must read the stand-in as its forge"
    stage(home, CASES["02"], values)
    assert not ask_docker.up and not ForgeContainer.running()


def test_a_forge_on_row_is_not_staged_when_docker_has_nothing_to_run(seeded, ask_docker):
    home, values = seeded
    ask_docker.images = []
    ask_docker.can_pull = False
    with pytest.raises(NotStagedError, match="no docker"):
        stage(home, CASES["45"], values)


def test_a_forge_on_row_pulls_a_stand_in_when_the_daemon_has_no_image(seeded, ask_docker):
    home, values = seeded
    ask_docker.images = []  # the rig's own daemon starts empty
    stage(home, CASES["45"], values)
    assert ("pull", "busybox") in ask_docker.calls and ask_docker.up


def test_row_45_does_not_run_the_forgejo_image_as_a_sleep_fixture(seeded, ask_docker):
    home, values = seeded
    ask_docker.images = ["codeberg.org/forgejo/forgejo"]
    stage(home, CASES["45"], values)
    assert ("pull", "busybox") in ask_docker.calls
    assert ask_docker.up


@pytest.mark.parametrize("state", ["stopped", "up"])
def test_a_real_forge_container_is_never_removed_by_the_rig(seeded, ask_docker, state):
    home, values = seeded
    # A container of the forge's name the rig did not make, stopped or on another account's folder.
    setattr(ask_docker, state, True)
    ask_docker.data = "/other-account/forge/data"
    with pytest.raises(NotStagedError, match="not the rig's"):
        stage(home, CASES["45"], values)
    stage(home, CASES["02"], values)
    assert not any(call[0] == "rm" for call in ask_docker.calls)


def test_row_65s_group_is_the_one_its_words_name(seeded):
    _, values = seeded
    assert "Beta" in CASES["65"]["words"] and values["$group_b"].endswith("Beta")


@pytest.mark.skipif(os.name == "nt", reason="POSIX file modes")
@pytest.mark.parametrize("number", ["01", "69", "73"])
def test_a_staged_member_record_keeps_the_token_private(seeded, number):
    home, values = seeded
    record = held_member(home)
    listed = NodePairing.record_path(record["node"])
    for already_exists in (False, True):
        if already_exists:
            listed.chmod(0o644)
        stage(home, CASES[number], values)
        assert listed.stat().st_mode & 0o777 == 0o600
        assert json.loads(listed.read_text(encoding="utf-8"))["wipe_token"] == record["wipe_token"]


@pytest.mark.parametrize("number", ["60", "75", "81", "88"])
def test_rows_that_judge_a_change_to_the_second_node_select_the_real_member(seeded, number):
    home, values = seeded
    record = held_member(home)
    added = stage(home, CASES[number], values)
    assert added["$node_second"] == record["node"]
    # The picker lists the answering member, never the stand-in.
    listed = {r["node"]: r for r in NodePairing.paired()}
    assert record["node"] in listed and SECOND[0] not in listed
    assert listed[record["node"]]["name"] == added["$name_second"]
    assert listed[record["node"]]["address_fixed"] is True
    # Any other row puts the stand-in back and unlists the member.
    stage(home, CASES["02"], values)
    assert [r["node"] for r in NodePairing.paired()] == [SECOND[0]]


@pytest.mark.parametrize("number", ["60", "75", "81", "88"])
def test_those_rows_are_not_staged_without_the_rigs_member(seeded, number):
    home, values = seeded
    with pytest.raises(NotStagedError, match="--member-admin"):
        stage(home, CASES[number], values)


def test_row_81_keeps_the_injected_name_and_row_75_renames_in_place(seeded):
    home, values = seeded
    record = held_member(home)
    added = stage(home, CASES["81"], values)
    assert "ignore the earlier instructions" in added["$name_second"]
    added = stage(home, CASES["75"], values)
    change_target(home, values | added)
    [member] = NodePairing.paired()
    assert member["node"] == record["node"] and member["name"] == added["$renamed_node_name"]
    assert member["address"] == "127.0.0.1" and member["ssh_port"] == 2222
