"""The secondary's emergency page backend (ADMIN_UI RQ-25.1-25.3, row A31, T36; ledger row C12c)."""

import argparse
import contextlib
import hashlib
import json
import sqlite3
import subprocess
from datetime import UTC, datetime
from pathlib import Path

import pytest

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.admin.backups import AdminBackups
from dreamference.cli.emergency_cmds import EmergencyCommand
from dreamference.node.emergency import (
    CODE_TTL_S,
    MESSAGES,
    Emergency,
    _become_primary,
    _restore_newest,
    backup_candidates,
    parse_primary_url,
)

NOW = 1_800_000_000


class FakeHelper:
    """`sudo -n ragon-node-root probe|emergency-check`: the code `right` matches once."""

    def __init__(self, installed: bool = True, right: str = "12345678") -> None:
        self.installed = installed
        self.right: str | None = right
        self.checks: list[str] = []

    def __call__(self, argv, **kwargs):
        given = kwargs.get("input", "")
        assert argv[:2] == ["sudo", "-n"]
        verb = argv[3]
        if not self.installed:
            return subprocess.CompletedProcess(argv, 1, "", "sudo: a password is required\n")
        if verb == "probe":
            return subprocess.CompletedProcess(argv, 0, "ok\n", "")
        assert verb == "emergency-check"
        assert argv[4:] == [], "the code goes on standard input, never in the arguments"
        self.checks.append(given)
        if self.right is not None and given == self.right:
            self.right = None
            return subprocess.CompletedProcess(argv, 0, "match\n", "")
        return subprocess.CompletedProcess(argv, 1, "no match\n", "")


def make(
    tmp_path: Path,
    *,
    helper: FakeHelper | None = None,
    system: str = "Linux",
    primary: str = "primary-id",
    primary_up: bool = False,
    backups: tuple[str, ...] = ("backup-2.enc",),
) -> tuple[Emergency, dict]:
    seen: dict = {"spawned": [], "restored": [], "promoted": 0}

    def restore(passphrase: str) -> str:
        seen["restored"].append(passphrase)
        return backups[0] if backups else ""

    def become() -> None:
        seen["promoted"] += 1

    advert = (
        {"primary": primary, "primary_url": "https://primary.local:8000"}
        if primary
        else {"auth": "primary"}
    )
    emergency = Emergency(
        code_file=str(tmp_path / "state" / "emergency-code"),
        fails_file=str(tmp_path / "state" / "emergency-fails"),
        run=helper or FakeHelper(),
        clock=lambda: NOW,
        system=lambda: system,
        advertisement=lambda: advert,
        own_id=lambda: "member-id",
        reachable=lambda host, _port: primary_up if host == "primary.local" else True,
        spawn=seen["spawned"].append,
        restore_newest=restore,
        become_primary=become,
    )
    return emergency, seen


def test_mint_needs_root_and_writes_what_the_helper_reads(tmp_path):
    emergency, _ = make(tmp_path)
    with pytest.raises(PermissionError):
        emergency.mint(euid=1000)
    assert not Path(emergency.code_file).exists()
    Path(emergency.fails_file).parent.mkdir(parents=True)
    Path(emergency.fails_file).write_text("4\n")
    code = emergency.mint(euid=0)
    assert code.isdigit() and len(code) == 8
    digest, expires = Path(emergency.code_file).read_text().split()
    assert digest == hashlib.sha256(code.encode()).hexdigest()
    assert int(expires) == NOW + CODE_TTL_S
    assert oct(Path(emergency.code_file).stat().st_mode & 0o777) == "0o600"
    assert not Path(emergency.fails_file).exists(), "a new code starts a new count of wrong tries"


def test_status_needs_no_code_and_offers_the_two_actions(tmp_path):
    helper = FakeHelper()
    emergency, _ = make(tmp_path, helper=helper)
    status = emergency.status()
    assert status["secondary"] is True
    assert status["primary"] == {
        "id": "primary-id",
        "address": "primary.local:8000",
        "reachable": False,
    }
    assert status["modelServer"]["running"] is True
    assert status["actions"]["restart"] == {"available": True, "reason": None, "command": None}
    assert status["actions"]["promote"]["available"] is True
    assert helper.checks == [], "status never touches the code"


@pytest.mark.parametrize("system", ["Windows", "Darwin"])
def test_windows_and_mac_grey_the_changing_actions_with_the_reason(tmp_path, system):
    emergency, seen = make(tmp_path, system=system)
    action = emergency.status()["actions"]["restart"]
    assert action["available"] is False and action["reason"] == MESSAGES["unsupported"]
    assert emergency.restart("12345678") == {"ok": False, "error": MESSAGES["unsupported"]}
    assert seen["spawned"] == []


def test_no_helper_greys_them_with_the_install_command(tmp_path):
    emergency, seen = make(tmp_path, helper=FakeHelper(installed=False))
    action = emergency.status()["actions"]["promote"]
    assert action == {
        "available": False,
        "reason": MESSAGES["no_helper"],
        "command": "sudo ragon-admin host root-helper install",
    }
    assert emergency.promote("12345678", "pass")["ok"] is False
    assert seen["promoted"] == 0


def test_not_a_secondary_offers_nothing(tmp_path):
    emergency, seen = make(tmp_path, primary="")
    status = emergency.status()
    assert status["secondary"] is False and status["actions"]["restart"]["available"] is False
    assert emergency.restart("12345678") == {"ok": False, "error": MESSAGES["not_secondary"]}
    assert seen["spawned"] == []


def test_restart_without_a_code_or_with_a_wrong_or_used_code_is_refused(tmp_path):
    helper = FakeHelper()
    emergency, seen = make(tmp_path, helper=helper)
    assert emergency.restart("") == {"ok": False, "error": MESSAGES["no_code"]}
    assert emergency.restart("00000000") == {"ok": False, "error": MESSAGES["bad_code"]}
    assert seen["spawned"] == []
    assert emergency.restart("12345678") == {"ok": True, "summary": MESSAGES["restarting"]}
    assert seen["spawned"] == [[seen["spawned"][0][0], "server", "start"]]
    assert seen["spawned"][0][0].endswith("ragon-admin")
    assert emergency.restart("12345678") == {"ok": False, "error": MESSAGES["bad_code"]}, (
        "a code works once"
    )
    assert len(seen["spawned"]) == 1


def test_promote_needs_the_passphrase_before_the_code_is_used(tmp_path):
    helper = FakeHelper()
    emergency, seen = make(tmp_path, helper=helper)
    assert emergency.promote("12345678", "") == {"ok": False, "error": MESSAGES["no_passphrase"]}
    assert helper.checks == [], "a missing passphrase does not use the code up"
    assert emergency.promote("bad", "pass") == {"ok": False, "error": MESSAGES["bad_code"]}
    assert seen["restored"] == [] and seen["promoted"] == 0
    answer = emergency.promote("12345678", "pass")
    assert answer == {"ok": True, "summary": MESSAGES["promoted"], "restored": "backup-2.enc"}
    assert seen["restored"] == ["pass"] and seen["promoted"] == 1


def test_promote_is_refused_while_the_primary_answers(tmp_path):
    helper = FakeHelper()
    emergency, seen = make(tmp_path, helper=helper, primary_up=True)
    assert emergency.status()["primary"]["reachable"] is True
    assert emergency.promote("12345678", "pass") == {"ok": False, "error": MESSAGES["primary_up"]}
    assert helper.checks == [] and seen["promoted"] == 0


def test_promote_without_a_backup_does_not_take_over(tmp_path):
    emergency, seen = make(tmp_path, backups=())
    assert emergency.promote("12345678", "pass") == {"ok": False, "error": MESSAGES["no_backup"]}
    assert seen["promoted"] == 0


def test_a_failed_restore_says_why_and_does_not_take_over(tmp_path):
    emergency, seen = make(tmp_path)

    def broken(_passphrase: str) -> str:
        raise ValueError("wrong passphrase")

    emergency.restore_newest = broken
    answer = emergency.promote("12345678", "pass")
    assert answer["ok"] is False and "wrong passphrase" in answer["error"]
    assert seen["promoted"] == 0


def test_a_failed_primary_switch_after_the_restore_names_the_file_and_how_to_finish(tmp_path):
    emergency, _seen = make(tmp_path)

    def refused() -> None:
        raise RuntimeError("❌ the accounts service did not answer")

    emergency.become_primary = refused
    answer = emergency.promote("12345678", "pass")
    assert answer["ok"] is False
    assert "backup-2.enc" in answer["error"] and "did not answer" in answer["error"]
    assert "ragon-admin node primary --self" in answer["error"]


def _backup_home(home: Path, roots: Path, *, accounts: bool) -> None:
    (home / ".config" / "dreamference").mkdir(parents=True)
    (home / ".config" / "dreamference" / "config.toml").write_text(
        f'[admin]\nbackup_roots = ["{roots}"]\n', encoding="utf-8"
    )
    if accounts:
        db = home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
        db.parent.mkdir(parents=True)
        with contextlib.closing(sqlite3.connect(db)) as conn:
            conn.execute("create table users (name text)")
            conn.execute("insert into users values ('first-admin')")
            conn.commit()


def test_promote_restores_the_primary_backup_from_a_share_onto_a_secondary_with_none_of_its_own(
    tmp_path, monkeypatch
):
    monkeypatch.setattr(AdminBackups, "run_systemctl", classmethod(lambda _cls, _args: 0))
    roots = tmp_path / "shares"
    (roots / "nas").mkdir(parents=True)
    mounted = {str((roots / "nas").resolve())}

    def node(home: Path, hour: int) -> AdminBackups:
        return AdminBackups(
            home,
            is_mount=lambda p: str(p.resolve()) in mounted,
            mount_source=lambda p: "cifs://nas/backups:/" if str(p.resolve()) in mounted else None,
            clock=lambda: datetime(2026, 12, 4, hour, 0, tzinfo=UTC),
        )

    _backup_home(tmp_path / "primary", roots, accounts=True)
    primary = node(tmp_path / "primary", 9)
    primary.set_destination("nas", "correct horse battery")
    primary.run()
    (primary_file,) = primary.backups()
    _backup_home(tmp_path / "other-member", roots, accounts=False)
    other = node(tmp_path / "other-member", 11)
    other.set_destination("nas", "correct horse battery")
    other.run()
    _backup_home(tmp_path / "member", roots, accounts=False)
    member = node(tmp_path / "member", 12)
    assert member.backups() == []
    candidates = backup_candidates(member)
    assert [place for place, _ in candidates] == ["nas", "nas"]
    assert candidates[1][1] == primary_file and candidates[0][1] > primary_file, (
        "a member's is newer"
    )

    emergency, seen = make(tmp_path)
    emergency.restore_newest = lambda passphrase: _restore_newest(passphrase, member)
    wrong = emergency.promote("12345678", "not the passphrase")
    assert wrong["ok"] is False and seen["promoted"] == 0
    assert not member.accounts_path.exists()

    emergency.run = FakeHelper()
    answer = emergency.promote("12345678", "correct horse battery")
    assert answer["ok"] is True and answer["restored"] == primary_file
    assert seen["promoted"] == 1
    with contextlib.closing(sqlite3.connect(member.accounts_path)) as conn:
        assert conn.execute("select name from users").fetchall() == [("first-admin",)]


def test_become_primary_is_node_primary_self_with_its_lines_kept_off_the_json(monkeypatch, capsys):
    calls: list[argparse.Namespace] = []

    def fake_run_primary(args: argparse.Namespace) -> int:
        calls.append(args)
        print("✅ This node is the primary.")
        return 0

    monkeypatch.setattr(AccountsMigrate, "run_primary", staticmethod(fake_run_primary))
    _become_primary()
    assert (calls[0].primary_self, calls[0].primary_id) == (True, None)
    assert capsys.readouterr().out == ""

    def refusing(_args: argparse.Namespace) -> int:
        print("❌ Give a node id or --self, not both.")
        return 2

    monkeypatch.setattr(AccountsMigrate, "run_primary", staticmethod(refusing))
    with pytest.raises(RuntimeError, match="not both"):
        _become_primary()
    assert capsys.readouterr().out == ""


def test_the_page_body_is_json_on_standard_input(tmp_path):
    emergency, _seen = make(tmp_path)
    assert emergency.answer("restart", "not json")["error"] == MESSAGES["bad_input"]
    assert emergency.answer("restart", "[]")["error"] == MESSAGES["bad_input"]
    assert (
        emergency.answer("promote", json.dumps({"code": " 12345678 "}))["error"]
        == MESSAGES["no_passphrase"]
    )
    assert emergency.answer("restart", json.dumps({"code": " 12345678 \n"}))["ok"] is True
    assert emergency.answer("status", "")["ok"] is True


def test_primary_url_reader_matches_the_web_server():
    assert parse_primary_url("https://Primary.local") == ("primary.local", 8000)
    assert parse_primary_url("https://primary.local:8443/") == ("primary.local", 8443)
    for bad in (
        "http://primary.local",
        "https://",
        "https://a b",
        "https://x:0",
        "https://x:99999",
        None,
    ):
        assert parse_primary_url(bad) is None


def test_cli_emergency_code_refuses_without_root_and_status_answers_json(
    tmp_path, capsys, monkeypatch
):
    emergency, _ = make(tmp_path)
    monkeypatch.setattr("os.geteuid", lambda: 1000)
    assert EmergencyCommand.run(argparse.Namespace(node_command="emergency-code"), emergency) == 1
    assert "sudo ragon-admin node emergency-code" in capsys.readouterr().out
    assert (
        EmergencyCommand.run(
            argparse.Namespace(node_command="emergency", emergency_verb="status", json=True),
            emergency,
        )
        == 0
    )
    assert json.loads(capsys.readouterr().out)["secondary"] is True
    assert EmergencyCommand.handles("emergency") and EmergencyCommand.handles("emergency-code")
    assert not EmergencyCommand.handles("primary")
