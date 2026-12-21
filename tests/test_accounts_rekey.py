"""`ragon-admin node user rekey-bridges`: bridges bound by 0.9.9.2 get tracked keys (AUTH §14.1)."""

import argparse
import json
import subprocess
import sys
import threading
from pathlib import Path

import pytest

from dreamference.accounts import AccountsAdmin, AccountsBindings, AccountsError, AccountsStore
from dreamference.accounts.accounts_rekey import AccountsRekey
from dreamference.config.file_lock import FileLock
from tests.test_accounts_bindings import _CreationBaseAccounts

NUMBER = "+15550100"


def _legacy_node(tmp_path, kind="signal", identity=NUMBER):
    """A database as 0.9.9.2 left it, with one bound user; returns (store, user, old key)."""
    path = tmp_path / "accounts.db"
    pre = _CreationBaseAccounts(path)
    user = pre.store.create_user("test-owner", "a-long-test-pass-1")
    old = pre.bind(user, kind, identity)["key"]
    pre.close()
    return AccountsStore(path, primary_name="box", audit_sink=lambda _l: None), user, old


class _Host:
    """Scripts `sudo -n -u <account> ragon-signal …` and `sudo -n systemctl …`."""

    def __init__(
        self, number=NUMBER, fail_bind=False, fail=(), active=True, enabled=True, timeout=()
    ):
        self.number, self.fail_bind, self.fail = number, fail_bind, fail
        self.active, self.enabled = active, enabled
        self.timeout = timeout
        self.calls: list[list[str]] = []
        self.bound: list[dict] = []

    def __call__(self, command, **kwargs):
        self.calls.append(command)
        code, out = 0, ""
        if command[:3] == ["sudo", "-n", "systemctl"] and command[3] in self.timeout:
            raise subprocess.TimeoutExpired(command, 120)
        if "account-bind" in command and "account-bind" in self.timeout:
            raise subprocess.TimeoutExpired(command, 120)
        if command[:3] == ["sudo", "-n", "systemctl"] and command[3] in self.fail:
            return subprocess.CompletedProcess(command, 5, "", "")
        if command[:3] == ["sudo", "-n", "systemctl"] and command[3] in ("is-active", "is-enabled"):
            up = self.active if command[3] == "is-active" else self.enabled
            return subprocess.CompletedProcess(command, 0 if up else 3, "", "")
        if "credential" in command:
            out = json.dumps({"account": self.number, "port": 1}) + "\n"
        elif "account-bind" in command:
            self.bound.append(json.loads(kwargs["input"]))
            code = 1 if self.fail_bind else 0
        return subprocess.CompletedProcess(command, code, out, "")


def _tree(tmp_path, *names):
    root = tmp_path / "root"
    for name in names:
        (root / "var/lib" / name).mkdir(parents=True)
    return root


def test_legacy_binding_gets_a_tracked_key_and_the_old_one_is_revoked(tmp_path):
    store, user, old = _legacy_node(tmp_path)
    host = _Host()
    rekey = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host)
    assert AccountsBindings(store).legacy() != []
    lines = rekey.rekey_all()
    assert lines == [f"✅ re-issued the key of signal {NUMBER} of test-owner"]
    new = host.bound[0]["key"]
    assert host.bound[0]["username"] == "test-owner" and host.bound[0]["identity"] == NUMBER
    assert new != old and store.verify_key(old) is None
    assert store.verify_key(new)["user_id"] == user["user_id"]
    assert AccountsBindings(store).verified(new, user["user_id"], user["role"]) is True
    assert AccountsBindings(store).legacy() == []
    assert not any(new in " ".join(call) for call in host.calls)  # never on a command line
    assert rekey.rekey_all() == []  # idempotent


def test_the_unit_is_stopped_around_the_hand_over_and_the_instance_is_found_by_number(tmp_path):
    store, _, _ = _legacy_node(tmp_path)
    host = _Host()
    root = _tree(tmp_path, "ragon-signal", "ragon-signal-work")
    original = host.__call__

    def other_number(command, **kwargs):
        if "credential" in command and "ragon-signal" in command[3:4]:
            return subprocess.CompletedProcess(
                command, 0, json.dumps({"account": "+1999"}) + "\n", ""
            )
        return original(command, **kwargs)

    AccountsRekey(store, root=root, run=other_number).rekey_all()
    bind = next(c for c in host.calls if "account-bind" in c)
    assert bind[:4] == ["sudo", "-n", "-u", "ragon-signal-work"]
    flat = [" ".join(c) for c in host.calls]
    assert any("stop ragon-signal@work.service" in c for c in flat)
    assert any("start ragon-signal@work.service" in c for c in flat)


def test_a_failed_hand_over_keeps_the_old_key_and_the_next_run_retries(tmp_path):
    store, user, old = _legacy_node(tmp_path)
    root = _tree(tmp_path, "ragon-signal")
    lines = AccountsRekey(store, root=root, run=_Host(fail_bind=True)).rekey_all()
    assert lines[0].startswith("❌") and "old key stays" in lines[0]
    assert store.verify_key(old)["user_id"] == user["user_id"]
    assert len(AccountsBindings(store).legacy()) == 1
    assert AccountsRekey(store, root=root, run=_Host()).rekey_all()[0].startswith("✅")


def test_no_bridge_serving_the_number_keeps_the_old_key(tmp_path):
    store, _, old = _legacy_node(tmp_path)
    lines = AccountsRekey(
        store, root=_tree(tmp_path, "ragon-signal"), run=_Host("+1000")
    ).rekey_all()
    assert lines[0].startswith("❌") and "no Signal bridge" in lines[0]
    assert store.verify_key(old) is not None


def test_dry_run_changes_nothing(tmp_path):
    store, _, old = _legacy_node(tmp_path)
    host = _Host()
    lines = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all(
        dry_run=True
    )
    assert lines == [f"would re-issue the key of signal {NUMBER} of test-owner"]
    assert host.calls == [] and store.verify_key(old) is not None


def test_a_personal_key_of_the_same_name_is_not_revoked(tmp_path):
    store, user, _ = _legacy_node(tmp_path)
    name = AccountsBindings.key_name("signal", NUMBER)
    store.revoke_key("test-owner", name)
    mine = store.mint_key("test-owner", name)
    host = _Host()
    lines = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all()
    assert lines[0].startswith("left alone") and host.bound == []
    assert store.verify_key(mine)["user_id"] == user["user_id"]


def test_a_tracked_binding_is_left_alone(tmp_path):
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _l: None)
    user = store.create_user("test-owner", "a-long-test-pass-1")
    AccountsBindings(store).bind(user, "signal", NUMBER)
    host = _Host()
    assert AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all() == []
    assert host.calls == []


def test_a_telegram_binding_gets_its_key_in_bindings_json(tmp_path):
    store, user, old = _legacy_node(tmp_path, "telegram", "42")
    chat = tmp_path / "chat"
    chat.mkdir()
    file = chat / "bindings.json"
    file.write_text(
        json.dumps(
            {
                "bindings": {
                    "telegram:42": {"username": "test-owner", "key": old, "chat": "telegram:42"}
                }
            }
        )
    )
    file.chmod(0o600)
    lines = AccountsRekey(store, chat_dir=chat).rekey_all()
    assert lines[0].startswith("✅")
    entry = json.loads(file.read_text())["bindings"]["telegram:42"]
    assert entry["key"] != old and entry["chat"] == "telegram:42"
    assert (
        store.verify_key(entry["key"])["user_id"] == user["user_id"]
        and store.verify_key(old) is None
    )
    if sys.platform != "win32":  # Windows has no POSIX mode bits (reports 0o666)
        assert oct(file.stat().st_mode & 0o777) == "0o600"


def test_a_telegram_binding_without_a_readable_file_keeps_its_key(tmp_path):
    store, _, old = _legacy_node(tmp_path, "telegram", "42")
    chat = tmp_path / "empty"
    chat.mkdir()
    lines = AccountsRekey(store, chat_dir=chat).rekey_all()
    assert lines[0].startswith("❌") and store.verify_key(old) is not None


def test_the_default_chat_folder_is_the_nodes_own(tmp_path, monkeypatch):
    store, _, old = _legacy_node(tmp_path, "telegram", "42")
    home = tmp_path / "codex"
    (home / "chat").mkdir(parents=True)
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.delenv("RAGON_NODE_DIR", raising=False)
    entry = {"username": "test-owner", "key": old, "chat": "telegram:42"}
    (home / "chat/bindings.json").write_text(json.dumps({"bindings": {"telegram:42": entry}}))
    assert AccountsRekey(store).rekey_all()[0].startswith("✅")


@pytest.mark.parametrize("flags", [[], ["--dry-run"]])
def test_a_node_without_accounts_stays_without(tmp_path, monkeypatch, capsys, flags):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    args = argparse.Namespace(user_command="rekey-bridges", dry_run=bool(flags))
    assert AccountsAdmin.run(args) == 0
    assert "No accounts on this node" in capsys.readouterr().out
    assert not (tmp_path / ".local/share/dreamference/accounts").exists()


def test_a_key_an_admin_revoked_is_not_revived(tmp_path):
    store, _, old = _legacy_node(tmp_path)
    store.revoke_key("test-owner", AccountsBindings.key_name("signal", NUMBER))
    host = _Host()
    rekey = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host)
    for dry in (True, False):
        lines = rekey.rekey_all(dry_run=dry)
        assert len(lines) == 1 and lines[0].startswith("left alone") and "was revoked" in lines[0]
    assert host.calls == [] and host.bound == []
    assert store.verify_key(old) is None
    assert AccountsBindings(store).legacy() == []
    assert len(AccountsBindings(store).legacy(live=False)) == 1


def test_a_binding_revoked_between_the_listing_and_the_re_key_is_skipped(tmp_path):
    store, _, _ = _legacy_node(tmp_path)
    host = _Host()
    bindings = AccountsBindings(store)
    assert bindings.legacy() != []
    store.revoke_key("test-owner", AccountsBindings.key_name("signal", NUMBER))
    assert bindings.rekey("signal", NUMBER, lambda _u, _k: host.bound.append({})) is None
    assert host.bound == []


def test_a_chat_file_that_holds_the_identity_for_another_user_is_refused(tmp_path):
    store, _, old = _legacy_node(tmp_path, "telegram", "42")
    chat = tmp_path / "chat"
    chat.mkdir()
    entry = {"username": "test-other", "key": "sk-ragon-other", "chat": "telegram:42"}
    (chat / "bindings.json").write_text(json.dumps({"bindings": {"telegram:42": entry}}))
    lines = AccountsRekey(store, chat_dir=chat).rekey_all()
    assert lines[0].startswith("❌") and "holds no binding" in lines[0]
    assert json.loads((chat / "bindings.json").read_text())["bindings"]["telegram:42"] == entry
    assert store.verify_key(old) is not None


def test_a_unit_that_will_not_stop_is_not_touched(tmp_path):
    store, _, old = _legacy_node(tmp_path)
    host = _Host(fail=("stop",))
    lines = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all()
    assert lines[0].startswith("❌") and "could not be stopped" in lines[0]
    assert host.bound == [] and store.verify_key(old) is not None
    assert len(AccountsBindings(store).legacy()) == 1


def test_a_unit_that_does_not_start_again_keeps_the_handed_over_key_and_says_so(tmp_path):
    store, user, old = _legacy_node(tmp_path)
    host = _Host(fail=("start",))
    lines = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all()
    assert lines[0].startswith("❌") and "did not start again" in lines[0]
    assert "systemctl start ragon-signal.service" in lines[0]
    new = host.bound[0]["key"]  # the bridge holds it, so the primary records it
    assert store.verify_key(old) is None and store.verify_key(new)["user_id"] == user["user_id"]
    assert AccountsBindings(store).legacy() == []


def test_a_retry_starts_a_unit_a_failed_run_left_stopped(tmp_path):
    store, _, old = _legacy_node(tmp_path)
    host = _Host(fail_bind=True, active=False)
    root = _tree(tmp_path, "ragon-signal")
    assert AccountsRekey(store, root=root, run=host).rekey_all()[0].startswith("❌")
    assert any(c[3:] == ["start", "ragon-signal.service"] for c in host.calls)  # restarted
    stopped = _Host(active=False)
    lines = AccountsRekey(store, root=root, run=stopped).rekey_all()
    assert lines[0].startswith("✅")
    assert any(c[3:] == ["start", "ragon-signal.service"] for c in stopped.calls)
    assert store.verify_key(old) is None


def test_a_failed_bind_and_a_failed_restart_are_both_reported(tmp_path):
    store, _, old = _legacy_node(tmp_path)
    host = _Host(fail_bind=True, fail=("start",))
    lines = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all()
    assert "account-bind failed" in lines[0] and "did not start again" in lines[0]
    assert store.verify_key(old) is not None and len(AccountsBindings(store).legacy()) == 1


def test_a_start_that_times_out_keeps_the_handed_over_key_and_says_so(tmp_path):
    store, user, old = _legacy_node(tmp_path)
    host = _Host(timeout=("start",))
    lines = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all()
    assert lines[0].startswith("❌") and "did not start again" in lines[0]
    assert "the old key stays" not in lines[0]
    new = host.bound[0]["key"]
    assert store.verify_key(old) is None and store.verify_key(new)["user_id"] == user["user_id"]
    assert AccountsBindings(store).legacy() == []


def test_a_bind_that_times_out_still_starts_the_unit_and_keeps_the_old_key(tmp_path):
    store, _, old = _legacy_node(tmp_path)
    host = _Host(timeout=("account-bind",))
    lines = AccountsRekey(store, root=_tree(tmp_path, "ragon-signal"), run=host).rekey_all()
    assert lines[0].startswith("❌") and "did not finish in time" in lines[0]
    assert any(c[3:] == ["start", "ragon-signal.service"] for c in host.calls)
    assert store.verify_key(old) is not None and len(AccountsBindings(store).legacy()) == 1


@pytest.mark.parametrize(
    ("line", "wording"),
    [
        ("❌ signal 1 of a: the key was replaced but u did not start again", "new key"),
        (
            "❌ signal 1 of a: ragon-signal account-bind failed (exit 1); the old key stays",
            "old key",
        ),
    ],
)
def test_the_exit_message_tells_a_restart_only_failure_from_a_kept_key(
    tmp_path, monkeypatch, line, wording
):
    store, _, _ = _legacy_node(tmp_path)
    monkeypatch.setattr(AccountsRekey, "rekey_all", lambda self, dry_run=False: [line])
    args = argparse.Namespace(dry_run=False)
    with pytest.raises(AccountsError) as caught:
        AccountsAdmin._do_rekey_bridges(args, store)
    assert wording in str(caught.value)
    assert ("kept their old key" in str(caught.value)) == (wording == "old key")


def test_the_chat_file_is_changed_only_under_the_adapters_lock(tmp_path):
    store, _, old = _legacy_node(tmp_path, "telegram", "42")
    chat = tmp_path / "chat"
    chat.mkdir()
    file = chat / "bindings.json"
    entry = {"username": "test-owner", "key": old, "chat": "telegram:42"}
    file.write_text(json.dumps({"bindings": {"telegram:42": entry}}))
    result: list[list[str]] = []
    with Path(chat / "bindings.lock").open("w", encoding="utf-8") as held:
        FileLock.lock(held)  # an adapter is saving
        worker = threading.Thread(
            target=lambda: result.append(AccountsRekey(store, chat_dir=chat).rekey_all())
        )
        worker.start()
        worker.join(0.5)
        assert worker.is_alive(), "the re-key wrote while an adapter held the lock"
        file.write_text(json.dumps({"bindings": {}}))  # the adapter removed the binding
    worker.join(10)
    assert result and result[0][0].startswith("❌") and "holds no binding" in result[0][0]
    assert json.loads(file.read_text()) == {"bindings": {}}
    assert store.verify_key(old) is not None
