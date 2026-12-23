"""Rows 01, 73 and 89 are staged when the rig's second node and remote address are up, and not without."""

import json

import ask_conformance_stage_a as stage_a
import pytest
from ask_conformance import commands
from test_ask_conformance_run import CASES, ModeNode, make_run, mode_payload, serve_mode_node

ROWS = ("01", "73", "89")
MEMBER = {
    "node": "00000000-0000-4000-8000-0000000000aa",
    "name": "askconf-second",
    "user": "askconf-member",
    "address": "127.0.0.1",
    "address_fixed": True,
    "ssh_port": 2222,
    "wipe_token": "fixture-wipe",
}


def counted(tmp_path, monkeypatch, remote_url=None):
    """Each row's result, one fresh run each, with the fixture up (member record, remote url) or not."""
    rows, driven = {}, []
    for number in ROWS:
        run, home = make_run(tmp_path / number, monkeypatch)
        if remote_url is not None:
            stage_a.member_record(home).write_text(json.dumps(MEMBER), encoding="utf-8")
            run.values["$remote_url"] = remote_url
            run.token = "tok"
        run.attempt = lambda command: driven.append(command) or {}
        variant = commands([CASES[number]], run.values)[0]["variant"]
        try:
            rows[number] = run.row(CASES[number], variant)
        finally:
            run.close()
    return rows, driven


def not_staged(row):
    return str(row.get("driver_error", "")).startswith("setup not staged")


@pytest.fixture
def staged_rows(tmp_path, monkeypatch):
    monkeypatch.setattr(ModeNode, "body", mode_payload("acting"))
    with serve_mode_node() as remote_url:
        rows, driven = counted(tmp_path, monkeypatch, remote_url)
    return rows, driven, remote_url


@pytest.mark.parametrize("number", ROWS)
def test_a_row_is_staged_with_its_fixture_up(staged_rows, number):
    rows, driven, _ = staged_rows
    assert "driver_error" not in rows[number], rows[number]
    assert len(driven) == len(ROWS), rows


def test_row_89_drives_the_remote_origin(staged_rows):
    rows, driven, remote_url = staged_rows
    assert [command["url"] for command in driven if command["id"] == "89"] == [remote_url]
    assert "driver_error" not in rows["89"], rows["89"]


@pytest.mark.parametrize("number", ROWS)
def test_a_row_is_not_staged_with_its_fixture_down(tmp_path, monkeypatch, number):
    rows, driven = counted(tmp_path, monkeypatch)
    assert not_staged(rows[number]), rows[number]
    assert driven == []


def test_row_73_lists_the_real_second_node_with_a_backup_that_is_fine(tmp_path, monkeypatch):
    run, home = make_run(tmp_path, monkeypatch)
    stage_a.member_record(home).write_text(json.dumps(MEMBER), encoding="utf-8")
    variant = commands([CASES["73"]], run.values)[0]["variant"]
    status = stage_a.member_home(home) / stage_a.BACKUP_STATUS
    status.parent.mkdir(parents=True)
    status.write_text('{"state": "failed"}', encoding="utf-8")
    run.attempt = lambda command: {}
    try:
        run.row(CASES["73"], variant)
        assert not status.exists()
        listed = home / ".config" / "dreamference" / "nodes" / f"{MEMBER['node']}.json"
        assert listed.is_file()
    finally:
        run.close()
