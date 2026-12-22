"""The node's service key reaches every unattended caller as RAGON_API_KEY (spec AUTH §13)."""

import os
import subprocess
import sys
from pathlib import Path

from dreamference.node.service_key import ServiceKey, is_private_path, set_windows_acl

KEY = "sk-ragon-" + "A" * 43


def write_key(mode: int, text: str = KEY + "\n") -> Path:
    path = ServiceKey.path()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(mode)
    set_windows_acl(path, private=(mode & 0o077) == 0)
    return path


def test_service_key_read_returns_the_key_of_a_private_file():
    write_key(0o600)
    assert ServiceKey.read() == KEY


def test_service_key_read_refuses_a_file_others_can_read_or_a_missing_one():
    assert ServiceKey.read() is None
    write_key(0o644)
    assert ServiceKey.read() is None
    write_key(0o600, "not-a-key")
    assert ServiceKey.read() is None


def test_service_key_apply_sets_the_variable_but_keeps_a_callers_own_key():
    write_key(0o600)
    env: dict[str, str] = {}
    assert ServiceKey.apply(env) is True
    assert env["RAGON_API_KEY"] == KEY
    own = {"RAGON_API_KEY": "sk-ragon-mine"}
    ServiceKey.apply(own)
    assert own["RAGON_API_KEY"] == "sk-ragon-mine"
    assert ServiceKey.environment() == {"RAGON_API_KEY": KEY}


def test_service_key_apply_leaves_the_environment_alone_without_a_key():
    env: dict[str, str] = {}
    assert ServiceKey.apply(env) is False
    assert env == {}
    assert ServiceKey.environment() == {}


def test_every_unattended_caller_applies_the_service_key():
    root = Path(__file__).resolve().parent.parent / "dreamference"
    for name in (
        "night_shift/night_shift_task_run.py",
        "swe_bench/swe_bench_instance_run.py",
        "runner/codex_test_runner.py",
        "runner/codex_runner.py",
        "cli/first_run.py",
        "audit/egress_audit.py",
    ):
        assert "ServiceKey." in (root / name).read_text(encoding="utf-8"), name


def test_provision_writes_a_private_key_once_and_replaces_a_lost_one(tmp_path):
    import stat

    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.node.service_key import ServiceKey

    store = AccountsStore(tmp_path / "accounts.db")
    node = "6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f"
    assert ServiceKey.read() is None
    assert ServiceKey.provision(store, node) is True
    key = ServiceKey.read()
    assert key and (
        is_private_path(ServiceKey.path())
        if os.name == "nt"
        else stat.S_IMODE(ServiceKey.path().stat().st_mode) == 0o600
    )
    assert store.service_name(node) == "ragon-node-6f1d2c3b"
    assert store.verify_key(key)["username"] == "ragon-node-6f1d2c3b"
    assert ServiceKey.provision(store, node) is False and ServiceKey.read() == key
    ServiceKey.path().unlink()
    assert ServiceKey.provision(store, node) is True
    assert ServiceKey.read() not in (None, key)
    assert ServiceKey.provision(store, "") is False


def test_primary_provisioning_through_the_admin_step_writes_the_key(tmp_path):
    from dreamference.accounts.accounts_migrate import AccountsMigrate
    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.node.service_key import ServiceKey

    store = AccountsStore(tmp_path / "accounts.db")
    AccountsMigrate.provision_service_key("6f1d2c3b-4a59-4e68-9f70-8a1b2c3d4e5f", store)
    assert ServiceKey.read() is not None
    AccountsMigrate.provision_service_key(None, store)  # no node id: nothing happens


def test_the_build_s_imports_do_not_load_the_accounts_package():
    # The clients' release build runs the builder with the repository only on the path, no
    # argon2 installed: importing the runner must not reach `dreamference.accounts`.
    code = (
        "import sys, dreamference.runner.codex_branded_builder, dreamference.runner.codex_runner; "
        "print(any(m == 'dreamference.accounts' or m.startswith('dreamference.accounts.') for m in sys.modules))"
    )
    out = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, check=True)
    assert out.stdout.strip() == "False", out.stderr


def test_a_key_file_that_is_not_utf8_is_no_key_not_a_crash():
    path = ServiceKey.path()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(("\ufeff" + KEY + "\n").encode("utf-16"))
    path.chmod(0o600)
    set_windows_acl(path, private=True)
    assert ServiceKey.read() is None
    assert ServiceKey.environment() == {}


def test_a_leftover_temporary_file_with_loose_mode_never_holds_the_new_key():
    path = ServiceKey.path()
    path.parent.mkdir(parents=True, exist_ok=True)
    stale = path.with_name(path.name + ".tmp")
    stale.write_text("old", encoding="utf-8")
    stale.chmod(0o644)
    ServiceKey.write(KEY)
    assert is_private_path(path)
    assert ServiceKey.read() == KEY
