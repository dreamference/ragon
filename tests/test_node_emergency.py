"""The secondary's emergency page backend (ADMIN_UI RQ-25.1-25.3, row A31, T36; ledger row C12c)."""

import argparse
import contextlib
import hashlib
import json
import os
import runpy
import shutil
import socket
import sqlite3
import subprocess
import sys
from datetime import UTC, datetime
from pathlib import Path

import pytest

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.backups import AdminBackups
from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.advisor.state import AdvisorState
from dreamference.cli.emergency_cmds import EmergencyCommand
from dreamference.node import emergency as emergency_module
from dreamference.node.emergency import (
    CODE_TTL_S,
    MESSAGES,
    Emergency,
    _become_primary,
    _restore_newest,
    backup_candidates,
    gate_address,
    parse_primary_url,
    restart_argv,
)
from dreamference.node.node_identity import NodeIdentity

NOW = 1_800_000_000
MODEL_PORT = 8123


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


def make(  # noqa: PLR0913 - one keyword per situation a test sets up
    tmp_path: Path,
    *,
    helper: FakeHelper | None = None,
    system: str = "Linux",
    primary: str = "primary-id",
    primary_up: bool = False,
    backups: tuple[str, ...] = ("backup-2.enc",),
    url: bool = True,
    located: str | None = None,
) -> tuple[Emergency, dict]:
    seen: dict = {"spawned": [], "restored": [], "promoted": 0}

    def restore(passphrase: str) -> str:
        seen["restored"].append(passphrase)
        return backups[0] if backups else ""

    def become() -> None:
        seen["promoted"] += 1

    advert = (
        {"primary": primary, **({"primary_url": "https://primary.local:8000"} if url else {})}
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
        reachable=lambda host, port: port == MODEL_PORT if host == "127.0.0.1" else primary_up,
        spawn=seen["spawned"].append,
        model_port=lambda: MODEL_PORT,
        locate=lambda _node: located,
        has_backup=lambda: bool(backups),
        restore_newest=restore,
        become_primary=become,
    )
    return emergency, seen


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="Emergency.mint writes root-owned POSIX fcntl-locked state for the Linux root helper",
)
def test_mint_needs_root_and_writes_what_the_helper_reads(tmp_path):
    emergency, _ = make(tmp_path)
    with pytest.raises(PermissionError):
        emergency.mint(euid=1000)
    assert not Path(emergency.code_file).exists()
    Path(emergency.fails_file).parent.mkdir(parents=True, mode=0o755)
    Path(emergency.fails_file).parent.chmod(0o755)
    Path(emergency.fails_file).write_text("4\n", encoding="utf-8")
    code = emergency.mint(euid=0)
    assert code.isdigit() and len(code) == 8
    digest, expires = Path(emergency.code_file).read_text(encoding="utf-8").split()
    assert digest == hashlib.sha256(code.encode()).hexdigest()
    assert int(expires) == NOW + CODE_TTL_S
    assert oct(Path(emergency.code_file).stat().st_mode & 0o777) == "0o600"
    assert not Path(emergency.fails_file).exists(), "a new code starts a new count of wrong tries"
    assert oct(Path(emergency.code_file).parent.stat().st_mode & 0o777) == "0o700"
    assert Path(f"{emergency.code_file}.lock").exists(), "written under the helper's lock"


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
    assert status["modelServer"] == {"port": MODEL_PORT, "running": True}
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
    answer = emergency.restart("12345678")
    assert answer["ok"] is True and str(MODEL_PORT) in answer["summary"]
    assert seen["spawned"] == [restart_argv(MODEL_PORT)]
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


def test_promote_without_a_backup_does_not_take_over_or_use_the_code(tmp_path):
    helper = FakeHelper()
    emergency, seen = make(tmp_path, helper=helper, backups=())
    assert emergency.promote("12345678", "pass") == {"ok": False, "error": MESSAGES["no_backup"]}
    assert seen["promoted"] == 0 and helper.checks == []


def test_a_primary_pinned_by_id_only_is_found_where_it_advertises(tmp_path):
    helper = FakeHelper()
    emergency, seen = make(
        tmp_path, helper=helper, url=False, located="https://[fd00::2]:8000", primary_up=True
    )
    status = emergency.status()
    assert status["primary"] == {"id": "primary-id", "address": "[fd00::2]:8000", "reachable": True}
    assert emergency.promote("12345678", "pass") == {"ok": False, "error": MESSAGES["primary_up"]}
    assert helper.checks == [] and seen["promoted"] == 0
    silent, seen = make(tmp_path, url=False, located=None)
    assert silent.status()["primary"] == {"id": "primary-id", "address": None, "reachable": False}
    assert silent.promote("12345678", "pass")["ok"] is True and seen["promoted"] == 1


def test_gate_address_reads_what_find_primary_writes():
    assert gate_address("https://primary.lan:8000") == ("primary.lan", 8000)
    assert gate_address("https://[fe80::1%25eth0]:8443") == ("fe80::1%eth0", 8443)
    assert gate_address("https://10.0.0.5") == ("10.0.0.5", 8000)
    for bad in (None, "http://primary.lan:8000", "https://", "https://h:99999"):
        assert gate_address(bad) is None


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="emergency restart action is Linux-only by design (MESSAGES['unsupported'])",
)
def test_restart_stops_the_server_then_starts_it_on_the_configured_port(tmp_path, monkeypatch):
    log = tmp_path / "calls"
    fake = tmp_path / "ragon-admin"
    fake.write_text(f'#!/bin/sh\necho "$*" >> {log}\n', encoding="utf-8")
    fake.chmod(0o755)
    monkeypatch.setattr(emergency_module, "_admin_argv", lambda *args: [str(fake), *args])
    subprocess.run(restart_argv(8123), check=True, timeout=30)
    assert log.read_text(encoding="utf-8").splitlines() == [
        "server stop --port 8123",
        "server start --port 8123",
    ]


def test_an_advisor_machine_is_not_restarted(tmp_path):
    """`server stop` would take the model gate down, and the start after it is refused there."""
    emergency, seen = make(tmp_path)
    AdvisorServeOnly.home().mkdir(parents=True)
    AdvisorState(half=0, peer="peer-a", installed=True).write(AdvisorServeOnly.home())
    code = emergency.mint(euid=0)
    answer = emergency.answer("restart", json.dumps({"code": code}))
    assert not answer["ok"] and "`ragon-admin advisor remove`" in answer["error"]
    assert seen["spawned"] == []
    actions = emergency.status()["actions"]
    assert not actions["restart"]["available"] and actions["promote"]["available"]


def test_a_restart_that_cannot_start_answers_with_an_error_not_a_crash(tmp_path):
    emergency, _ = make(tmp_path)

    def unwritable(_argv: list[str]) -> None:
        raise PermissionError("emergency-restart.log")

    emergency.spawn = unwritable
    answer = emergency.answer("restart", json.dumps({"code": "12345678"}))
    assert answer["ok"] is False and "emergency-restart.log" in answer["error"]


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
        f"[admin]\nbackup_roots = [{json.dumps(str(roots))}]\n", encoding="utf-8"
    )
    if accounts:
        db = home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
        db.parent.mkdir(parents=True)
        with contextlib.closing(sqlite3.connect(db)) as conn:
            conn.execute("create table users (name text)")
            conn.execute("insert into users values ('first-admin')")
            conn.commit()


@pytest.mark.parametrize(
    "passphrase",
    [
        pytest.param("correct horse battery", id="short"),
        pytest.param("p" * 300, id="long"),
        pytest.param("𐀀" * 1024, id="unicode-limit"),
    ],
)
def test_promote_restores_the_primary_backup_from_a_share_onto_a_secondary_with_none_of_its_own(
    tmp_path, monkeypatch, passphrase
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
    primary.set_destination("nas", passphrase)
    primary.run()
    (primary_file,) = primary.backups()
    _backup_home(tmp_path / "other-member", roots, accounts=False)
    other = node(tmp_path / "other-member", 11)
    other.set_destination("nas", passphrase)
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
    answer = emergency.answer("promote", json.dumps({"code": "12345678", "passphrase": passphrase}))
    assert answer["ok"] is True and answer["restored"] == primary_file
    assert seen["promoted"] == 1
    with contextlib.closing(sqlite3.connect(member.accounts_path)) as conn:
        assert conn.execute("select name from users").fetchall() == [("first-admin",)]


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #6294: promote silently restores an older backup",
)
def test_promote_does_not_silently_skip_an_unreadable_newer_backup(tmp_path):
    roots = tmp_path / "shares"
    share = roots / "nas"
    share.mkdir(parents=True)
    primary_home = tmp_path / "primary"
    member_home = tmp_path / "member"
    _backup_home(primary_home, roots, accounts=True)
    _backup_home(member_home, roots, accounts=False)
    backup_time = datetime(2026, 12, 4, 9, tzinfo=UTC)
    mount_options = {
        "is_mount": lambda path: path == share,
        "mount_source": lambda _path: "cifs://nas/backups:/",
        "systemctl": lambda _args: 0,
    }
    primary = AdminBackups(primary_home, clock=lambda: backup_time, **mount_options)
    member = AdminBackups(member_home, **mount_options)
    passphrase = "correct horse battery"
    primary.set_destination("nas", passphrase)
    made = primary.run()
    if not made["ok"]:
        pytest.fail(f"the fixture did not make the older backup: {made}")
    older = made["fields"]["file"]
    newer = "ragon-backup-20261204T100000Z.bak"
    (share / newer).write_bytes(b"truncated backup")
    if backup_candidates(member) != [("nas", newer), ("nas", older)]:
        pytest.fail("the fixture did not find both backups in newest-first order")

    emergency, seen = make(tmp_path)
    emergency.restore_newest = lambda given: _restore_newest(given, member)
    answer = emergency.promote("12345678", passphrase)

    assert answer["ok"] is False, f"promotion silently restored the older backup: {answer}"
    assert newer in answer["error"]
    assert seen["promoted"] == 0
    assert not member.accounts_path.exists()


def test_a_skipped_member_backup_on_another_share_leaves_no_destination_behind(
    tmp_path, monkeypatch
):
    monkeypatch.setattr(AdminBackups, "run_systemctl", classmethod(lambda _cls, _args: 0))
    roots = tmp_path / "shares"
    for share in ("a-share", "b-share"):
        (roots / share).mkdir(parents=True)
    mounted = {str((roots / share).resolve()) for share in ("a-share", "b-share")}

    def node(home: Path, hour: int) -> AdminBackups:
        return AdminBackups(
            home,
            is_mount=lambda p: str(p.resolve()) in mounted,
            mount_source=lambda p: (
                f"cifs://nas/{p.name}:/" if str(p.resolve()) in mounted else None
            ),
            clock=lambda: datetime(2026, 12, 4, hour, 0, tzinfo=UTC),
        )

    _backup_home(tmp_path / "primary", roots, accounts=True)
    primary = node(tmp_path / "primary", 9)
    primary.set_destination("b-share", "correct horse battery")
    primary.run()
    (primary_file,) = primary.backups()
    _backup_home(tmp_path / "other-member", roots, accounts=False)
    other = node(tmp_path / "other-member", 11)
    other.set_destination("a-share", "correct horse battery")
    other.run()
    _backup_home(tmp_path / "member", roots, accounts=False)
    member = node(tmp_path / "member", 12)
    assert [place for place, _ in backup_candidates(member)] == ["a-share", "b-share"]

    assert _restore_newest("correct horse battery", member) == primary_file
    assert member.backups() == [primary_file], "the stored destination is the restored backup's"


def test_become_primary_is_node_primary_self_with_its_lines_kept_off_the_json(monkeypatch, capsys):
    calls: list[argparse.Namespace] = []
    NodeIdentity.ensure()
    AccountsStore()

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
    assert emergency.answer("restart", " " * (16 * 1024 + 1))["error"] == MESSAGES["large_input"]
    assert (
        emergency.answer("promote", json.dumps({"code": "12345678", "passphrase": "p" * 1025}))[
            "error"
        ]
        == MESSAGES["large_passphrase"]
    )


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


PAGE_SCRIPT = Path(__file__).resolve().parents[1] / "ragon-rs" / "web" / "static" / "emergency.js"
FAKE_PAGE = """
const vm = require("node:vm");
const fs = require("node:fs");
const elements = {};
const element = id => (elements[id] ??= {
  id, textContent: "", hidden: false, disabled: false, handlers: {},
  addEventListener(kind, handler) { this.handlers[kind] = handler; },
  append(...parts) { this.textContent += parts.map(String).join(""); },
});
for (const id of ["emergency-restart", "emergency-promote"]) {
  const fields = ["code", "passphrase", "submit"].map(name => ({ name, value: "x", disabled: false }));
  const named = Object.fromEntries(fields.map(field => [field.name, field]));
  Object.assign(element(id), { elements: Object.assign(fields, named), reset() {} });
}
const status = { node: "member-id", primary: { id: "primary-id", reachable: false },
  modelServer: { port: 8000, running: true },
  actions: { restart: { available: true }, promote: { available: true } } };
const replies = [];
globalThis.document = { getElementById: element, createElement: () => element("code") };
globalThis.fetch = async (url, options = {}) => {
  replies.push(`${options.method || "GET"} ${url}`);
  if (options.method === "POST") return { ok: true, json: async () => ({ ok: true, summary: "now primary" }) };
  if (replies.some(line => line.startsWith("POST"))) return { ok: false, status: 404, json: async () => ({}) };
  return { ok: true, json: async () => status };
};
vm.runInThisContext(fs.readFileSync(process.argv[2], "utf8"));
(async () => {
  await new Promise(done => setTimeout(done, 20));
  const form = element("emergency-promote");
  form.handlers.submit({ preventDefault() {}, currentTarget: form });
  await new Promise(done => setTimeout(done, 20));
  element("emergency-refresh").handlers.click();
  await new Promise(done => setTimeout(done, 20));
  console.log(JSON.stringify({
    result: element("emergency-result").textContent,
    primary: element("emergency-primary").textContent,
    disabled: ["emergency-restart", "emergency-promote"].every(id => [...element(id).elements].every(f => f.disabled)),
    requests: replies,
  }));
})();
"""


def test_the_page_keeps_the_promote_result_and_disables_its_forms(tmp_path):
    node = shutil.which("node")
    if node is None:
        pytest.skip("needs node to run the page's script")
    node = os.path.realpath(node)  # a link under ~/.local/bin counts as the install's
    harness = tmp_path / "page.js"
    harness.write_text(FAKE_PAGE, encoding="utf-8")
    run = subprocess.run(
        [node, str(harness), str(PAGE_SCRIPT)],
        capture_output=True,
        text=True,
        timeout=60,
        check=True,
    )
    page = json.loads(run.stdout.strip().splitlines()[-1])
    assert page["result"] == "now primary", "the 404 of the next status read must not replace it"
    assert page["primary"] == "This node" and page["disabled"] is True
    assert page["requests"] == ["GET /api/emergency", "POST /api/emergency/promote"]


@pytest.mark.parametrize("port", ["²", "٣", "\uff18\uff10\uff18\uff10"])
def test_a_primary_url_with_a_non_ascii_port_is_refused_not_a_crash(port):
    assert parse_primary_url(f"https://primary.lan:{port}") is None


def test_the_module_is_imported_on_its_own():
    """In a fresh interpreter: here `ragon-admin` is loaded, which hides a circle (tracker #2405)."""
    done = subprocess.run(
        [sys.executable, "-c", "import dreamference.node.emergency"],
        cwd=Path(emergency_module.__file__).parents[2],
        capture_output=True,
        text=True,
        check=False,
        timeout=120,
    )
    assert done.returncode == 0, done.stderr


@pytest.fixture
def returning_pair(tmp_path):
    fixture = Path(__file__).resolve().parents[1] / "scripts/qa/emergency_browser_fixture.py"
    source = tmp_path / "primary"
    env = {"HOME": str(tmp_path), "PATH": os.defpath}
    credentials = subprocess.check_output(
        [
            sys.executable,
            "-I",
            str(fixture),
            "prepare-return",
            "22222222-2222-4222-8222-222222222222",
            "11111111-1111-4111-8111-111111111111",
        ],
        env=env,
        timeout=45,
    )

    def promote():
        promote_pair(tmp_path, credentials)

    # Bound and never listened on until the test ends: no other program gets the number, and sshd, which
    # sets SO_REUSEADDR as well, may still listen there.
    with socket.socket() as held:
        held.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        held.bind(("127.0.0.1", 0))
        (record,) = (source / ".config/dreamference/nodes").glob("*.json")
        pairing = json.loads(record.read_text())
        record.write_text(json.dumps({**pairing, "ssh_port": held.getsockname()[1]}))
        yield fixture, source, promote


def promote_pair(home, credentials):
    result = subprocess.check_output(
        [str(home / "ragon-admin-fixture"), "node", "emergency", "promote", "--json"],
        input=credentials,
        timeout=45,
    )
    assert json.loads(result)["ok"]


@contextlib.contextmanager
def scratch_process(fixture, home, mode, bin_dir):
    with subprocess.Popen(
        [sys.executable, "-I", str(fixture), mode],
        env={"HOME": str(home), "PATH": f"{bin_dir}:{os.defpath}"},
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        bufsize=0,
    ) as service:
        try:
            yield service
        finally:
            if service.poll() is None:
                service.terminate()
            service.wait(timeout=5)


def former_diagnostic(helpers, fixture, home, bin_dir):
    """Start the former primary's accounts service, which must end without opening its store."""
    with scratch_process(fixture, home, "serve-accounts", bin_dir) as former:
        said = b""
        for line in former.stderr:
            said += line
            if line.startswith(b"accounts service on "):
                status, _ = helpers["_sign_in"](int(line.rsplit(b":", 1)[1]), "fixture")
                pytest.fail(f"the former primary answered a sign-in: HTTP {status}")
        assert former.wait(timeout=10) == 1
    return said.decode()


def node_settings(home):
    return json.loads((home / ".config/dreamference/node-advertise.json").read_text())


@pytest.mark.skipif(sys.platform != "linux", reason="emergency promotion uses the Linux helper")
def test_returning_primary_keeps_accounts_closed_after_emergency_promotion(
    tmp_path, returning_pair
):
    fixture, source, promote = returning_pair
    promote()
    helpers = runpy.run_path(str(fixture))
    bin_dir = tmp_path / "root" / "bin"
    with helpers["_accounts"](tmp_path, bin_dir) as port, helpers["ssh_server"](tmp_path):
        helpers["verify_promoted_writer"](port)
        diagnostic = former_diagnostic(helpers, fixture, source, bin_dir)
        assert "was promoted later" in diagnostic and "to rejoin" in diagnostic
        assert helpers["_sign_in"](port, "after-promotion")[0] == 200
    # What it learned stays when the promoted node is off.
    assert "to rejoin" in former_diagnostic(helpers, fixture, source, bin_dir)


@pytest.mark.skipif(sys.platform != "linux", reason="the service fixture needs Linux")
def test_nightly_backup_allows_an_unattended_primary_restart(tmp_path, returning_pair):
    fixture, source, _ = returning_pair
    helpers = runpy.run_path(str(fixture))
    bin_dir = tmp_path / "root" / "bin"
    with helpers["_accounts"](source, bin_dir) as port:
        assert helpers["_sign_in"](port, "fixture")[0] == 200
        notice = node_settings(source)["account_writer_notice"]
        assert "No other paired node could be asked" in notice
    # A paired node that was not promoted answers, and the notice ends.
    with helpers["ssh_server"](tmp_path), helpers["_accounts"](source, bin_dir) as port:
        assert helpers["_sign_in"](port, "fixture")[0] == 200
        assert not node_settings(source).get("account_writer_notice")


@pytest.mark.skipif(sys.platform != "linux", reason="emergency promotion uses the Linux helper")
def test_reachable_later_promotion_closes_the_running_writer(tmp_path, returning_pair):
    fixture, source, promote = returning_pair
    promote()
    helpers = runpy.run_path(str(fixture))
    bin_dir = tmp_path / "root" / "bin"
    with scratch_process(fixture, source, "serve-accounts", bin_dir) as former:
        port = helpers["_accounts_port"](former.stderr)
        assert helpers["_sign_in"](port, "fixture")[0] == 200
        with helpers["ssh_server"](tmp_path):
            assert former.wait(timeout=30) == 1
        assert b"to rejoin" in former.stderr.read()


@pytest.mark.skipif(sys.platform != "linux", reason="emergency promotion uses the Linux helper")
def test_unverified_promotion_keeps_the_writer_open(tmp_path, returning_pair):
    """The same claim closes nothing under a stranger's host key, and closes under the paired one."""
    fixture, source, _ = returning_pair
    helpers = runpy.run_path(str(fixture))
    bin_dir = tmp_path / "root" / "bin"
    member = (tmp_path / ".config/dreamference/node-id").read_text()
    primary = (source / ".config/dreamference/node-id").read_text()
    claim = tmp_path / "claim.json"
    claim.write_text(json.dumps({"node": member, "number": 99, "former": [primary]}))
    keys = tmp_path / "claim-keys"
    public = (source / ".ssh/ragon-node_ed25519.pub").read_text()
    keys.write_text(f'command="/bin/cat {claim}",restrict {public}')
    with (
        helpers["ssh_server"](tmp_path, host_key="stranger", keys=keys),
        helpers["_accounts"](source, bin_dir) as port,
    ):
        assert helpers["_sign_in"](port, "fixture")[0] == 200
        settings = node_settings(source)
        assert not settings.get("account_writer_replaced_by")
        assert "No other paired node could be asked" in settings["account_writer_notice"]
    with helpers["ssh_server"](tmp_path, keys=keys):
        assert member in former_diagnostic(helpers, fixture, source, bin_dir)


@pytest.mark.skipif(sys.platform != "linux", reason="emergency promotion uses the Linux helper")
def test_a_promotion_leaves_the_former_primary_one_question(tmp_path, returning_pair):
    fixture, source, promote = returning_pair
    promote()
    (line,) = (tmp_path / ".ssh/authorized_keys").read_text().splitlines()
    assert "--key probe-role-" in line
    (record,) = (source / ".config/dreamference/nodes").glob("*.json")
    port = str(json.loads(record.read_text())["ssh_port"])
    helpers = runpy.run_path(str(fixture))

    def ask(request):
        # The ssh client runs outside pytest's guard, against this test's own loopback server.
        script = "import subprocess, sys; sys.exit(subprocess.run(sys.argv[1:]).returncode)"
        options = ["BatchMode=yes", "IdentitiesOnly=yes", "StrictHostKeyChecking=no"]
        options += ["UserKnownHostsFile=/dev/null", "IdentityAgent=none"]
        argv = ["ssh", "-F", "none", "-p", port, "-i", str(source / ".ssh/ragon-node_ed25519")]
        argv += [word for option in options for word in ("-o", option)]
        return subprocess.run(
            [sys.executable, "-c", script, *argv, "127.0.0.1", request],
            capture_output=True,
            text=True,
            timeout=45,
            check=False,
        )

    with helpers["ssh_server"](tmp_path):
        answer = ask("accounts-role")
        assert json.loads(answer.stdout)["number"] == 1, answer.stderr
        for request in ("info", "server-status", "accounts-role now", "sh"):
            refused = ask(request)
            assert (refused.returncode, refused.stdout) == (2, ""), (request, refused.stderr)


def test_promotion_number_advances_from_the_restored_backup(tmp_path):
    from dreamference.accounts.primary_writer import PrimaryWriter

    source = tmp_path / "source.db"
    with contextlib.closing(sqlite3.connect(source)) as db:
        db.execute("CREATE TABLE users (id INTEGER PRIMARY KEY)")
    assert PrimaryWriter.promotion(source) == ("", 0)
    PrimaryWriter.promote(source, "source", 0, "original")
    restored = tmp_path / "restored.db"
    shutil.copyfile(source, restored)
    PrimaryWriter.promote(restored, "receiver", 0, "source")
    assert PrimaryWriter.promotion(restored) == ("receiver", 2)
    assert set(PrimaryWriter.replaces(restored)) == {"original", "source"}
    assert PrimaryWriter.promotion(source) == ("source", 1)
    shutil.copyfile(source, restored)
    PrimaryWriter.promote(restored, "receiver", 2, "source")
    assert PrimaryWriter.promotion(restored) == ("receiver", 3)


def test_promote_finds_the_primary_backup_behind_ten_member_backups(tmp_path, monkeypatch):
    monkeypatch.setattr(AdminBackups, "run_systemctl", classmethod(lambda _cls, _args: 0))
    passphrase = "correct horse battery"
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
    primary = node(tmp_path / "primary", 1)
    primary.set_destination("nas", passphrase)
    primary.run()
    (primary_file,) = primary.backups()
    _backup_home(tmp_path / "other-member", roots, accounts=False)
    for hour in range(2, 12):
        other = node(tmp_path / "other-member", hour)
        other.set_destination("nas", passphrase)
        other.run()
    _backup_home(tmp_path / "member", roots, accounts=False)
    member = node(tmp_path / "member", 12)
    assert len(member.backups(destination="nas")) == 11
    assert _restore_newest(passphrase, member) == primary_file
