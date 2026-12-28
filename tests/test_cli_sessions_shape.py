"""`ragon sessions` reads the shape the accounts service really answers (ragon-rs/src/auth/commands.rs)."""

from pathlib import Path
from types import SimpleNamespace

from dreamference.accounts import AccountsOauth, AccountsStore
from dreamference.accounts.accounts_bindings import AccountsBindings

RUST = Path(__file__).resolve().parent.parent / "ragon-rs"


def test_sessions_answer_has_the_keys_the_cli_and_its_stub_use(tmp_path: Path) -> None:
    store = AccountsStore(tmp_path / "a.db", "node", [].append)
    store.create_user("ana", "anapw")
    store.issue_refresh_token("ana", "ragon-cli", "laptop")
    uid = store.db.execute("SELECT user_id FROM users WHERE username = 'ana'").fetchone()[0]
    service = SimpleNamespace(store=store, bindings=AccountsBindings(store))
    rows = AccountsOauth.session_list(service, {"user_id": uid}, None)
    (row,) = rows
    assert (
        isinstance(row["id"], int)
        and row["client_id"] == "ragon-cli"
        and row["machine"] == "laptop"
    )
    assert set(row) == {"id", "client_id", "machine", "created", "last_use", "current"}
    commands = (RUST / "src/auth/slash.rs").read_text(encoding="utf-8")
    stub = (RUST / "tests/auth_commands.rs").read_text(encoding="utf-8")
    for key in ("id", "client_id", "machine", "last_use", "current"):
        assert f'"{key}"' in commands, key
    assert '"client_id": "ragon-cli"' in stub and '"last_use": null' in stub and '"id": 7' in stub
    assert '"bindings": [{"id": "b1"' not in stub
