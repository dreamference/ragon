"""`ragon-admin node user`: the sub-commands over a store."""

import argparse
import os
import subprocess
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

from dreamference.accounts import AccountsAdmin, AccountsStore


def _parse(*argv):
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    return parser.parse_args(["user", *argv])


def _store(tmp_path, lines):
    return AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lines.append)


def test_accounts_admin_add_list_promote_demote_remove(tmp_path, capsys):
    lines: list[str] = []
    store = _store(tmp_path, lines)
    with patch("getpass.getpass", return_value="a-chosen-secret"):
        assert AccountsAdmin.run(_parse("add", "root"), store) == 0
        assert AccountsAdmin.run(_parse("add", "bob"), store) == 0
    assert AccountsAdmin.run(_parse("promote", "bob"), store) == 0
    assert AccountsAdmin.run(_parse("demote", "root"), store) == 0
    assert AccountsAdmin.run(_parse("demote", "bob"), store) == 1
    assert "bob is the last admin of box." in capsys.readouterr().out
    assert AccountsAdmin.run(_parse("list", "--sessions"), store) == 0
    assert "root\tuser" in capsys.readouterr().out
    uid = store.user_by_name("root")["user_id"]
    assert AccountsAdmin.run(_parse("remove", "root"), store) == 0
    assert store.db.execute("SELECT user_id FROM lifecycle_removed").fetchone()[0] == uid
    assert AccountsAdmin.run(_parse("remove", "ghost"), store) == 1


def test_accounts_admin_reports_ascii_username_requirement(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    store = _store(tmp_path, [])
    assert AccountsAdmin.run(_parse("add", "caf\u00e9", "--no-password"), store) == 1
    assert "A-Z and a-z" in capsys.readouterr().out


@pytest.mark.parametrize(
    "published",
    [
        True,
        pytest.param(
            False,
            marks=pytest.mark.xfail(
                strict=True, reason="bug #6955: setup lines are absent while the name is unpublished",
                raises=AssertionError,
            ),
            id="unpublished",
        ),
    ],
)
def test_accounts_admin_reset_key_export_import_usage(tmp_path, capsys, monkeypatch, published):
    from dreamference.node.cluster_door import ClusterDoor
    from dreamference.node.cluster_door_setup import ClusterDoorSetup

    monkeypatch.setattr(ClusterDoor, "open_here", classmethod(lambda cls: not published))
    if not published:
        monkeypatch.setattr(ClusterDoorSetup, "state", classmethod(lambda cls, unit: "active"))
        monkeypatch.setattr(ClusterDoorSetup, "taken", classmethod(lambda cls: None))
        monkeypatch.setattr(
            ClusterDoorSetup, "name_problem", classmethod(lambda cls: "Name is not on the network.")
        )
    lines: list[str] = []
    store = _store(tmp_path, lines)
    store.create_user("u", "pw")
    assert AccountsAdmin.run(_parse("reset", "u"), store) == 0
    assert "One-time password" in capsys.readouterr().out
    assert AccountsAdmin.run(_parse("key", "u", "--name", "ci"), store) == 0
    out = capsys.readouterr().out
    key_was_shown = "sk-ragon-" in out
    has_setup = "OPENAI_API_KEY" in out
    assert key_was_shown, "key issuance did not show the key"
    assert has_setup, "key output has no setup lines"
    assert AccountsAdmin.run(_parse("key", "u", "--revoke", "ci"), store) == 0
    assert AccountsAdmin.run(_parse("key", "u", "--revoke", "ci"), store) == 1
    capsys.readouterr()
    assert AccountsAdmin.run(_parse("export"), store) == 0
    dump = tmp_path / "dump.json"
    dump.write_text(capsys.readouterr().out, encoding="utf-8")
    other = AccountsStore(tmp_path / "b.db", audit_sink=lambda _l: None)
    assert AccountsAdmin.run(_parse("import", str(dump)), other) == 0
    store.record_usage("u", "ragon", 3, 4)
    assert AccountsAdmin.run(_parse("usage", "--days", "2"), store) == 0
    assert "1 requests" in capsys.readouterr().out
    assert AccountsAdmin.run(_parse(), store) == 2


def test_accounts_admin_log_reads_the_journal(capsys):
    with patch("subprocess.run") as run:
        run.return_value.stdout = "line\n"
        run.return_value.returncode = 0
        assert AccountsAdmin.run(_parse("log")) == 0
    assert run.call_args.args[0][:3] == ["journalctl", "--no-pager", "-t"]
    assert "line" in capsys.readouterr().out


def test_the_first_account_from_node_user_add_makes_the_node_primary(tmp_path, capsys, monkeypatch):
    from dreamference.accounts import accounts_migrate
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.node.node_settings import NodeSettings

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "0123abcd-node"))
    advertised = []
    monkeypatch.setattr(
        accounts_migrate.AccountsMigrate, "advertise", classmethod(lambda cls: advertised.append(1))
    )
    store = _store(tmp_path, [])
    with patch("getpass.getpass", return_value="a-chosen-secret"):
        assert AccountsAdmin.run(_parse("add", "root"), store) == 0
        assert "This node is now the primary" in capsys.readouterr().out
        assert NodeSettings.auth_primary() and advertised == [1]
        assert AccountsAdmin.run(_parse("add", "bob"), store) == 0
    assert "primary" not in capsys.readouterr().out
    assert advertised == [1]
    assert [u["username"] for u in store.list_users() if u["service"]] == ["ragon-node-0123abcd"]


@pytest.mark.parametrize(
    "argv",
    [
        ("add", "root"),
        ("key", "root"),
        ("reset", "root"),
        ("remove", "root"),
        ("promote", "root"),
        ("demote", "root"),
        ("import", "users.json"),
        ("list",),
        ("usage",),
        ("export",),
    ],
)
def test_node_user_on_a_secondary_is_refused_and_opens_no_store(argv, capsys):
    from dreamference.accounts.accounts_store import AccountsStore as Store
    from dreamference.node.node_settings import NodeSettings

    NodeSettings.set_pinned_primary("6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f")
    with patch("getpass.getpass", side_effect=AssertionError("asked for a password")):
        assert AccountsAdmin.run(_parse(*argv)) == 1
    out = capsys.readouterr().out
    assert "secondary of 6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f" in out and "Created" not in out
    assert not Store.default_path().exists()
    assert not NodeSettings.auth_primary()


def test_node_user_add_without_a_node_id_says_what_to_run(tmp_path, capsys, monkeypatch):
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: None))
    store = _store(tmp_path, [])
    with patch("getpass.getpass", return_value="a-chosen-secret"):
        assert AccountsAdmin.run(_parse("add", "root"), store) == 0
    assert "run ragon-admin node migrate" in capsys.readouterr().out


@pytest.mark.skipif(os.name == "nt", reason="Windows reads a password from the console only")
@pytest.mark.parametrize("typed", ["", "a-chosen-secret\n"])
def test_add_eof_leaves_account_store_untouched(typed):
    """The input ends at the first prompt or at the second, in a process without a terminal."""
    store = AccountsStore()
    store.create_user("root", "pw")
    code = (
        "import sys; "
        "from dreamference.accounts import AccountsStore; "
        "from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController; "
        "assert str(AccountsStore.default_path()) == sys.argv[1]; "  # the test's own, no real one
        "DreamferenceCLIController.run_cli(['node', 'user', 'add', 'carol'])"
    )
    ended = subprocess.run(
        [sys.executable, "-c", code, str(store.path)],
        input=typed,
        capture_output=True,
        text=True,
        timeout=120,
        start_new_session=True,  # no controlling terminal: the prompt reads the input
        cwd=Path(__file__).resolve().parents[1],
        check=False,
    )
    assert "Traceback" not in ended.stderr and ended.returncode == 1, ended.stderr
    assert "❌" in ended.stdout and "--no-password" in ended.stdout
    assert [user["username"] for user in store.list_users()] == ["root"]


def test_accounts_admin_add_with_no_password_sets_none_anyone_knows(tmp_path, capsys):
    store = _store(tmp_path, [])
    store.create_user("root", "pw")
    with patch("getpass.getpass", side_effect=AssertionError("no password is asked")):
        assert AccountsAdmin.run(_parse("add", "carol", "--no-password"), store) == 0
        out = capsys.readouterr().out
        assert "reset carol" in out and "sk-" not in out
        assert AccountsAdmin.run(_parse("add", "carol", "--no-password", "--exist-ok"), store) == 0
        assert "exists already" in capsys.readouterr().out
    user = store.user_by_name("carol")
    assert user["must_change"] and user["role"] == "user"
    assert AccountsAdmin.run(_parse("reset", "carol"), store) == 0
    assert "One-time password for carol" in capsys.readouterr().out


def test_accounts_admin_bind_prints_one_json_line_with_a_working_key_and_unbind_revokes_it(
    tmp_path, capsys
):
    import json

    store = _store(tmp_path, [])
    store.create_user("root", "pw")
    store.create_user("dave", "pw")
    assert AccountsAdmin.run(_parse("bind", "dave", "signal", "+15550002"), store) == 0
    lines = capsys.readouterr().out.splitlines()
    assert len(lines) == 1
    bound = json.loads(lines[0])
    assert bound["username"] == "dave" and bound["identity"] == "+15550002"
    assert store.verify_key(bound["key"])["key_name"].startswith("bridge-")
    # Binding again moves nothing and mints a fresh key; the old one stops working.
    assert AccountsAdmin.run(_parse("bind", "dave", "signal", "+15550002"), store) == 0
    again = json.loads(capsys.readouterr().out)
    assert store.verify_key(bound["key"]) is None and store.verify_key(again["key"])
    assert AccountsAdmin.run(_parse("unbind", "dave", "signal", "+15550002"), store) == 0
    assert store.verify_key(again["key"]) is None
    assert AccountsAdmin.run(_parse("unbind", "dave", "signal", "+15550002"), store) == 0
    assert AccountsAdmin.run(_parse("bind", "ghost", "signal", "+1"), store) == 1
    assert AccountsAdmin.run(_parse("bind", "dave", "fax", "+1"), store) == 1


def test_cli_role_changes_revoke_only_scoped_keys_without_an_intervening_request(tmp_path):
    store = _store(tmp_path, [])
    store.create_user("root", "pw")
    person = store.create_user("operator", "pw")
    assert AccountsAdmin.run(_parse("promote", "operator"), store) == 0
    token = store.issue_refresh_token("operator", "ragon-web", "")
    session = store.session_for_refresh(token)
    scoped = store.mint_admin_key(person["user_id"], session["session_id"], "ci", 60)
    ordinary = store.mint_key("operator", "laptop")

    # The CLI opens a separate connection to the primary's DB and matches names case-insensitively.
    cli_store = _store(tmp_path, [])
    assert AccountsAdmin.run(_parse("demote", "OPERATOR"), cli_store) == 0
    assert AccountsAdmin.run(_parse("promote", "OPERATOR"), cli_store) == 0

    assert store.verify_key(scoped, allow_admin=True) is None
    assert store.verify_key(ordinary) is not None
    assert store.admin_key_hashes(person["user_id"]) == []
    replacement = store.mint_admin_key(person["user_id"], session["session_id"], "ci", 60)
    assert store.verify_key(replacement, allow_admin=True) is not None


def test_cli_key_mint_records_ordinary_provenance_atomically_and_preserves_key_on_unbind(
    tmp_path, capsys
):
    import hashlib
    import json
    import sqlite3

    import pytest

    from dreamference.accounts import AccountsBindings

    lines: list[str] = []
    store = _store(tmp_path, lines)
    owner = store.create_user("root", "pw")
    other = store.create_user("operator", "pw")
    unbind_name = AccountsBindings.key_name("signal", "cli-unbind")
    rebind_name = AccountsBindings.key_name("signal", "cli-rebind")

    store.db.executescript(
        "CREATE TRIGGER fail_non_binding BEFORE INSERT ON non_binding_keys"
        " BEGIN SELECT RAISE(ABORT, 'provenance_fault'); END;"
    )
    lines.clear()
    with pytest.raises(sqlite3.IntegrityError, match="provenance_fault"):
        AccountsAdmin.run(_parse("key", "root", "--name", unbind_name, "--json"), store)
    assert not any("event=key " in line for line in lines)
    assert (
        store.db.execute("SELECT COUNT(*) FROM keys WHERE key_name = ?", (unbind_name,)).fetchone()[
            0
        ]
        == 0
    )

    store.db.executescript("DROP TRIGGER fail_non_binding;")
    assert AccountsAdmin.run(_parse("key", "root", "--name", unbind_name, "--json"), store) == 0
    cli_json_key = json.loads(capsys.readouterr().out)["key"]
    assert AccountsAdmin.run(_parse("key", "root", "--name", rebind_name), store) == 0
    capsys.readouterr()
    for name in (unbind_name, rebind_name):
        assert (
            store.db.execute(
                "SELECT COUNT(*) FROM keys k JOIN non_binding_keys n USING (key_hash)"
                " WHERE k.user_id = ? AND k.key_name = ?",
                (owner["user_id"], name),
            ).fetchone()[0]
            == 1
        )
    assert (
        hashlib.sha256(cli_json_key.encode()).hexdigest()
        == store.db.execute(
            "SELECT key_hash FROM keys WHERE user_id = ? AND key_name = ?",
            (owner["user_id"], unbind_name),
        ).fetchone()[0]
    )

    with store.db:
        store.db.execute(
            "INSERT INTO bindings VALUES ('signal', 'cli-unbind', ?, 1)", (owner["user_id"],)
        )
        store.db.execute(
            "INSERT INTO bindings VALUES ('signal', 'cli-rebind', ?, 1)", (owner["user_id"],)
        )
    assert AccountsAdmin.run(_parse("unbind", "root", "signal", "cli-unbind"), store) == 0
    capsys.readouterr()
    assert store.verify_key(cli_json_key) is not None
    assert AccountsAdmin.run(_parse("bind", other["username"], "signal", "cli-rebind"), store) == 0
    moved = json.loads(capsys.readouterr().out)
    assert store.verify_key(moved["key"])["user_id"] == other["user_id"]
    assert (
        store.db.execute(
            "SELECT COUNT(*) FROM keys WHERE user_id = ? AND key_name = ? AND revoked IS NULL",
            (owner["user_id"], rebind_name),
        ).fetchone()[0]
        == 1
    )


def test_node_user_legacy_sessions_lists_and_ends(tmp_path, capsys):
    lines: list[str] = []
    store = _store(tmp_path, lines)
    user = store.create_user("legacy-user", "pw")
    store.open_session("legacy-user", "mobile-app", "phone")
    assert AccountsAdmin.run(_parse("legacy-sessions"), store) == 0
    out = capsys.readouterr().out
    assert "1 legacy sessions" in out and "legacy-user\tphone (mobile-app)" in out
    assert AccountsAdmin.run(_parse("legacy-sessions", "--end"), store) == 0
    assert "✅ Ended 1 legacy sessions" in capsys.readouterr().out
    live = store.db.execute(
        "SELECT COUNT(*) FROM tokens WHERE user_id = ? AND revoked IS NULL", (user["user_id"],)
    ).fetchone()[0]
    assert live == 0
    assert AccountsAdmin.run(_parse("legacy-sessions"), store) == 0
    assert "0 legacy sessions" in capsys.readouterr().out


def test_cli_remove_service_account_revokes_its_key(tmp_path):
    store = _store(tmp_path, [])
    store.create_user("admin", "adminpw")
    service = store.ensure_service_account("abcd")
    key = store.mint_key(service["username"])
    assert store.verify_key(key)
    assert AccountsAdmin.run(_parse("remove", service["username"]), store) == 0
    assert store.verify_key(key) is None
    assert service["user_id"] not in [user["user_id"] for user in store.list_users()]
