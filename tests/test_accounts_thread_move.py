"""Moving a second person's Signal threads out of the owner's Ragon home into their own root."""

import argparse
import contextlib
import hashlib
import itertools
import json
import os
import shutil
import sqlite3
import subprocess
import sys
from functools import partial
from pathlib import Path
from unittest.mock import patch

import pytest

from dreamference.accounts import AccountsAdmin, AccountsStore
from dreamference.accounts.accounts_remote_io import STATE_LIMIT
from dreamference.accounts.accounts_store import AccountsError
from dreamference.accounts.accounts_thread_move import DATABASES, INDEX_FILES, AccountsThreadMove

OWNER_SIGNAL = "01aaaaaa-0000-7000-8000-000000000001"
THEIR_SIGNAL = "01aaaaaa-0000-7000-8000-000000000002"
THEIR_OLDER = "01aaaaaa-0000-7000-8000-000000000003"
UNNAMED_SIGNAL = "01aaaaaa-0000-7000-8000-000000000004"
OWNER_DESK = "01aaaaaa-0000-7000-8000-000000000005"
TELEGRAM = "01aaaaaa-0000-7000-8000-000000000006"
ALL = (OWNER_SIGNAL, THEIR_SIGNAL, THEIR_OLDER, UNNAMED_SIGNAL, OWNER_DESK, TELEGRAM)
SIGNAL = {OWNER_SIGNAL, THEIR_SIGNAL, THEIR_OLDER, UNNAMED_SIGNAL, TELEGRAM}


def _db(path: Path, script: str) -> None:
    with sqlite3.connect(path) as db:
        db.executescript(script)
    db.close()


def _home(base: Path) -> Path:
    """A made-up Ragon home: six threads, five started by a Signal bridge."""
    home = base / "home"
    (home / "ask").mkdir(parents=True)
    _db(
        home / "state_5.sqlite",
        "CREATE TABLE _sqlx_migrations (version INTEGER PRIMARY KEY, description TEXT);"
        "INSERT INTO _sqlx_migrations VALUES (1, 'threads'), (2, 'edges');"
        "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, title TEXT);"
        "CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT);"
        "CREATE INDEX threads_cwd ON threads(cwd);",
    )
    _db(
        home / "logs_2.sqlite",
        "CREATE TABLE _sqlx_migrations (version INTEGER PRIMARY KEY, description TEXT);"
        "INSERT INTO _sqlx_migrations VALUES (1, 'logs');"
        "CREATE TABLE logs (id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id TEXT, body TEXT);",
    )
    _db(
        home / "thread_history_1.sqlite",
        "CREATE TABLE thread_items (thread_id TEXT, item_id TEXT, item_json TEXT,"
        " PRIMARY KEY (thread_id, item_id));",
    )
    index, history = [], []
    for n, thread in enumerate(ALL):
        day = home / "sessions/2026/11" / f"{n + 10:02d}"
        day.mkdir(parents=True)
        rollout = day / f"rollout-2026-11-{n + 10:02d}T10-00-00-{thread}.jsonl"
        originator = "ragon-signal" if thread in SIGNAL else "ragon-desktop"
        folder = f"chat-{n:016x}"
        meta = {
            "id": thread,
            "originator": originator,
            "timestamp": f"2026-11-{n + 10:02d}T10:00:00Z",
            "cwd": f"/somewhere/.ragon/ask/{folder}",
        }
        rollout.write_text(
            json.dumps({"type": "session_meta", "payload": meta})
            + "\n"
            + json.dumps({"type": "event_msg", "payload": {"text": f"turn of {thread}"}})
            + "\n",
            encoding="utf-8",
        )
        (home / "ask" / folder / "notes").mkdir(parents=True)
        (home / "ask" / folder / "notes" / "a.txt").write_text(
            f"file of {thread}", encoding="utf-8"
        )
        (home / "ask" / folder / "empty").mkdir()
        (home / "ask" / thread).symlink_to(folder)
        with sqlite3.connect(home / "state_5.sqlite") as db:
            db.execute(
                "INSERT INTO threads VALUES (?, ?, ?, ?)",
                (thread, f"/somewhere/.ragon/{rollout.relative_to(home)}", meta["cwd"], "t"),
            )
        db.close()
        with sqlite3.connect(home / "logs_2.sqlite") as db:
            db.executemany(
                "INSERT INTO logs (thread_id, body) VALUES (?, ?)", [(thread, "a"), (thread, "b")]
            )
        db.close()
        with sqlite3.connect(home / "thread_history_1.sqlite") as db:
            db.execute("INSERT INTO thread_items VALUES (?, 'i1', '{}')", (thread,))
        db.close()
        index.append(json.dumps({"id": thread, "thread_name": "t"}))
        history.append(json.dumps({"session_id": thread, "ts": n, "text": "x"}))
    (home / "session_index.jsonl").write_text("\n".join(index) + "\n", encoding="utf-8")
    (home / "history.jsonl").write_text("\n".join(history) + "\n", encoding="utf-8")
    (home / "shell_snapshots").mkdir()
    (home / "shell_snapshots" / f"{THEIR_SIGNAL}.123.sh").write_text(
        "export A=1\n", encoding="utf-8"
    )
    (home / "chat").mkdir()
    (home / "chat/threads.json").write_text(
        json.dumps({"chats": {"tg:1": {"thread": TELEGRAM}}}), encoding="utf-8"
    )
    (home / "config.toml").write_text(
        'model_provider = "ragon"\n[model_providers.ragon]\nname = "Ragon"\n'
        '[projects."/home/owner/secret"]\ntrust_level = "trusted"\n',
        encoding="utf-8",
    )
    return home


def _archive(home: Path, thread: str) -> str:
    """Archives a thread as the app does: its rollout goes flat into `archived_sessions/`."""
    rollout = next((home / "sessions").rglob(f"rollout-*-{thread}.jsonl"))
    archived = home / "archived_sessions" / rollout.name
    archived.parent.mkdir(exist_ok=True)
    rollout.rename(archived)
    with contextlib.closing(sqlite3.connect(home / "state_5.sqlite")) as db, db:
        db.execute("UPDATE threads SET rollout_path=? WHERE id=?", (str(archived), thread))
    return archived.relative_to(home).as_posix()


def _conversation(path: Path, current: str, *recent: str) -> Path:
    path.write_text(
        json.dumps({"current": current, "recent": [{"id": r, "title": "t"} for r in recent]}),
        encoding="utf-8",
    )
    return path


def test_plan_moves_only_what_their_bridge_names_and_lists_every_other_signal_thread(tmp_path):
    home = _home(tmp_path)
    take = [THEIR_SIGNAL, THEIR_OLDER, OWNER_SIGNAL, OWNER_DESK, TELEGRAM]
    plan = AccountsThreadMove.plan(home, tmp_path / "root", take, [OWNER_SIGNAL])
    assert plan["move"] == [THEIR_SIGNAL, THEIR_OLDER]
    reasons = {u["id"]: u["reason"] for u in plan["uncertain"]}
    assert reasons[OWNER_SIGNAL] == "named by both bridges"
    assert reasons[OWNER_DESK].startswith("not started by a Signal bridge")
    assert reasons[TELEGRAM].startswith("the owner's chat bridges map a chat to it")
    assert reasons[UNNAMED_SIGNAL] == "started by a Signal bridge but named by neither bridge"
    assert {u["id"]: u["created"] for u in plan["uncertain"]}[
        UNNAMED_SIGNAL
    ] == "2026-11-13T10:00:00"


def test_a_thread_sharing_its_ask_folder_or_with_forks_stays(tmp_path):
    home = _home(tmp_path)
    (home / "ask" / THEIR_OLDER).unlink()
    (home / "ask" / THEIR_OLDER).symlink_to((home / "ask" / OWNER_SIGNAL).readlink())
    with sqlite3.connect(home / "state_5.sqlite") as db:
        db.execute("INSERT INTO thread_spawn_edges VALUES (?, 'child')", (THEIR_SIGNAL,))
    db.close()
    plan = AccountsThreadMove.plan(home, tmp_path / "root", [THEIR_SIGNAL, THEIR_OLDER], [])
    reasons = {u["id"]: u["reason"] for u in plan["uncertain"]}
    assert plan["move"] == []
    assert reasons[THEIR_SIGNAL] == "it has forks or a parent thread"
    assert reasons[THEIR_OLDER] == "its Ask folder is shared with another thread"


def test_move_copies_verifies_and_removes_losing_nothing(tmp_path):
    home = _home(tmp_path)
    root = tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    result = AccountsThreadMove.move(home, root, [THEIR_SIGNAL, THEIR_OLDER], tmp_path / "bk")
    before, after = result["before"], result["after"]
    moved = {rel for item in result["moved"].values() for rel in item["files"]}
    assert f"shell_snapshots/{THEIR_SIGNAL}.123.sh" in moved
    for rel, digest in before["home"]["files"].items():
        if rel in moved:
            assert rel not in after["home"]["files"] and after["root"]["files"][rel] == digest
        else:
            assert after["home"]["files"][rel] == digest
    assert after["home"]["threads"] == sorted(set(ALL) - {THEIR_SIGNAL, THEIR_OLDER})
    assert after["root"]["threads"] == sorted([THEIR_SIGNAL, THEIR_OLDER])
    assert after["home"]["rows"]["logs_2.sqlite/logs"] == 8
    assert after["root"]["rows"]["logs_2.sqlite/logs"] == 4
    folder = (root / "ask" / THEIR_SIGNAL).readlink()
    assert (root / "ask" / folder / "empty").is_dir()
    with sqlite3.connect(root / "state_5.sqlite") as db:
        path, cwd = db.execute(
            "SELECT rollout_path, cwd FROM threads WHERE id=?", (THEIR_SIGNAL,)
        ).fetchone()
        assert db.execute("SELECT COUNT(*) FROM _sqlx_migrations").fetchone()[0] == 2
    db.close()
    assert Path(path).is_file() and Path(path).is_relative_to(root)
    assert cwd == str(root / "ask" / folder)
    assert THEIR_SIGNAL in (root / "session_index.jsonl").read_text()
    assert THEIR_SIGNAL not in (home / "history.jsonl").read_text()
    assert OWNER_SIGNAL in (home / "history.jsonl").read_text()
    if os.name != "nt":
        assert oct((root / "state_5.sqlite").stat().st_mode & 0o777) == "0o600"
        assert oct((tmp_path / "bk").stat().st_mode & 0o777) == "0o700"
    again = AccountsThreadMove.plan(home, root, [THEIR_SIGNAL, THEIR_OLDER], [])
    assert again["move"] == [] and again["already"] == [THEIR_SIGNAL, THEIR_OLDER]


@pytest.mark.parametrize("separator", ["/", "\\"])
def test_recorded_rollout_rejects_parent_segments(tmp_path, separator):
    """Reject an invalid stored path before testing whether it exists."""
    home = tmp_path / "home"
    (home / "sessions").mkdir(parents=True)
    recorded = separator.join(("", "previous", "sessions", "..", "unused.jsonl"))
    with pytest.raises(AccountsError, match="rollout path"):
        AccountsThreadMove._rollout_rel(home, THEIR_SIGNAL, recorded)


def test_rollout_lookup_rejects_a_redirected_sessions_directory(tmp_path):
    """Refuse a sessions directory that resolves outside the selected home."""
    home = tmp_path / "home"
    home.mkdir()
    other = tmp_path / "other"
    other.mkdir()
    (home / "sessions").symlink_to(other, target_is_directory=True)
    with pytest.raises(AccountsError, match="rollout path"):
        AccountsThreadMove._rollout_rel(home, THEIR_SIGNAL, "")


def test_prepare_root_refuses_redirected_sessions_before_chmod(tmp_path):
    """Validate the destination sessions directory before setting permissions."""
    root = tmp_path / "root"
    root.mkdir()
    other = tmp_path / "other"
    other.mkdir()
    (root / "sessions").symlink_to(other, target_is_directory=True)
    with (
        patch.object(Path, "chmod", side_effect=AssertionError("chmod started")),
        pytest.raises(AccountsError, match="rollout path"),
    ):
        AccountsThreadMove.prepare_root(tmp_path / "home", root, "7")
    assert not (root / "web").exists()


@pytest.mark.parametrize("name", ["web", "ask"])
def test_prepare_root_refuses_a_redirected_account_directory_before_chmod(tmp_path, name):
    """Validate each account directory before setting permissions."""
    root = tmp_path / "root"
    root.mkdir()
    other = tmp_path / "other"
    other.mkdir()
    (root / name).symlink_to(other, target_is_directory=True)
    with (
        patch.object(Path, "chmod", side_effect=AssertionError("chmod started")),
        pytest.raises(AccountsError, match="account directory"),
    ):
        AccountsThreadMove.prepare_root(tmp_path / "home", root, "7")


def test_move_refuses_redirected_destination_before_backup(tmp_path):
    """Check the account's destination before any backup or move writes."""
    home = _home(tmp_path)
    root = tmp_path / "root"
    other = tmp_path / "other"
    other.mkdir()
    (root / "sessions/2026").mkdir(parents=True)
    (root / "sessions/2026/11").symlink_to(other, target_is_directory=True)
    backup = tmp_path / "backup"
    with (
        patch.object(AccountsThreadMove, "_backup", side_effect=AssertionError("backup started")),
        pytest.raises(AccountsError, match="rollout path"),
    ):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], backup)
    assert not backup.exists()
    assert list(other.iterdir()) == []


def test_restore_refuses_invalid_rollout_before_writing(tmp_path):
    """Check recorded rollout paths before restoring any account files."""
    backup = tmp_path / "backup"
    backup.mkdir()
    record = {
        "home": str(tmp_path / "home"),
        "root": str(tmp_path / "root"),
        "backup": str(backup),
        "moved": {THEIR_SIGNAL: {"files": {"sessions/../unused.jsonl": ""}}},
    }
    with (
        patch.object(AccountsThreadMove, "_restore", side_effect=AssertionError("restore started")),
        pytest.raises(AccountsError, match="rollout path"),
    ):
        AccountsThreadMove.restore(record)


def test_a_move_that_does_not_verify_restores_the_owners_home(tmp_path):
    home = _home(tmp_path)
    root = tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    before = AccountsThreadMove.manifest(home)
    with (
        patch.object(AccountsThreadMove, "_verify_after", side_effect=AccountsError("boom")),
        pytest.raises(AccountsError, match="the owner's home was restored"),
    ):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert AccountsThreadMove.manifest(home) == before
    assert AccountsThreadMove.manifest(root)["threads"] == []
    assert not (root / "ask" / THEIR_SIGNAL).is_symlink()


def test_dry_run_changes_nothing_and_an_open_database_refuses_the_move(tmp_path):
    home = _home(tmp_path)
    root = tmp_path / "root"
    before = AccountsThreadMove.manifest(home)
    AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk", dry_run=True)
    assert AccountsThreadMove.manifest(home) == before and not root.exists()
    held = sqlite3.connect(home / "logs_2.sqlite")
    held.execute("SELECT COUNT(*) FROM logs").fetchone()  # the file is opened at the first query
    try:
        with pytest.raises(AccountsError, match="stop it first"):
            AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    finally:
        held.close()
    assert AccountsThreadMove.manifest(home) == before


def test_their_root_gets_the_model_settings_but_not_the_owners_projects(tmp_path):
    home = _home(tmp_path)
    root = tmp_path / "root"
    assert AccountsThreadMove.prepare_root(home, root, "7")
    config = (root / "config.toml").read_text(encoding="utf-8")
    assert "[model_providers.ragon]" in config and "secret" not in config
    assert json.loads((root / "web/served-account.json").read_text()) == {"user_id": "7"}
    if os.name != "nt":
        assert oct(root.stat().st_mode & 0o777) == "0o700"
    assert AccountsThreadMove.prepare_root(home, root, "7") == []


@pytest.mark.parametrize("operation", ["write", "prepare"])
def test_account_root_writes_use_fresh_temporary_files(tmp_path, monkeypatch, operation):
    home = tmp_path / "home"
    home.mkdir()
    (home / "config.toml").write_text('model = "test"\n', encoding="utf-8")
    root = tmp_path / "root"
    destination = root / "config.toml"
    stage_names = []
    replace = Path.replace

    def record_replace(source, target):
        if target == destination:
            stage_names.append(source)
        return replace(source, target)

    monkeypatch.setattr(Path, "replace", record_replace)

    for _ in range(2):
        if operation == "prepare":
            AccountsThreadMove.prepare_root(home, root, "7")
        else:
            AccountsThreadMove._write_private(destination, 'model = "test"\n')
        assert destination.read_text(encoding="utf-8") == 'model = "test"\n'
        destination.unlink()

    assert len(stage_names) == 2
    assert all(path.parent == root and not path.exists() for path in stage_names)
    assert stage_names[0] != stage_names[1], "each write needs a fresh temporary name"


def test_admin_move_threads_prints_one_json_line_and_writes_the_manifest(tmp_path, capsys):
    home = _home(tmp_path)
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=[].append)
    store.create_user("root", "pw")
    erin = store.create_user("erin", "pw")
    take = _conversation(tmp_path / "theirs.json", THEIR_SIGNAL, THEIR_OLDER, UNNAMED_SIGNAL)
    keep = _conversation(tmp_path / "owners.json", OWNER_SIGNAL, UNNAMED_SIGNAL)
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    common = [
        "user", "move-threads", "erin", "--home", str(home), "--take", str(take),
        "--keep", str(keep), "--root", str(tmp_path / "root"),
    ]  # fmt: skip
    dry = [*common, "--manifest", str(tmp_path / "dry.json"), "--dry-run"]
    assert AccountsAdmin.run(parser.parse_args(dry), store) == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["moved"] == [THEIR_SIGNAL, THEIR_OLDER] and summary["owner_threads"] == [6, 6]
    assert {u["id"] for u in summary["uncertain"]} == {UNNAMED_SIGNAL, TELEGRAM}
    assert not (tmp_path / "root").exists()
    real = [*common, "--manifest", str(tmp_path / "m.json"), "--backup", str(tmp_path / "bk")]
    assert AccountsAdmin.run(parser.parse_args(real), store) == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["owner_threads"] == [6, 4] and summary["root_threads"] == [0, 2]
    manifest = json.loads((tmp_path / "m.json").read_text(encoding="utf-8"))
    assert manifest["plan"]["move"] == [THEIR_SIGNAL, THEIR_OLDER]
    served = json.loads((tmp_path / "root/web/served-account.json").read_text(encoding="utf-8"))
    assert served == {"user_id": erin["user_id"]}
    assert (
        AccountsAdmin.run(parser.parse_args([*real[:-2], "--backup", str(tmp_path / "b2")]), store)
        == 0
    )
    assert json.loads(capsys.readouterr().out)["already"] == [THEIR_SIGNAL, THEIR_OLDER]


def test_restore_puts_the_owners_home_back_exactly_and_empties_their_root(tmp_path, capsys):
    home = _home(tmp_path)
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=[].append)
    store.create_user("root", "pw")
    store.create_user("erin", "pw")
    take = _conversation(tmp_path / "theirs.json", THEIR_SIGNAL, THEIR_OLDER)
    before = AccountsThreadMove.manifest(home)
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    move = [
        "user", "move-threads", "erin", "--home", str(home), "--take", str(take),
        "--root", str(tmp_path / "root"), "--manifest", str(tmp_path / "m.json"),
        "--backup", str(tmp_path / "bk"),
    ]  # fmt: skip
    assert AccountsAdmin.run(parser.parse_args(move), store) == 0
    capsys.readouterr()
    assert AccountsThreadMove.manifest(home) != before
    restore = ["user", "move-threads", "erin", "--restore", str(tmp_path / "m.json")]
    assert AccountsAdmin.run(parser.parse_args(restore), store) == 0
    assert json.loads(capsys.readouterr().out)["owner_threads"] == len(ALL)
    assert AccountsThreadMove.manifest(home) == before
    assert AccountsThreadMove.manifest(tmp_path / "root")["threads"] == []
    assert not (tmp_path / "root" / "ask" / THEIR_SIGNAL).is_symlink()
    assert AccountsAdmin.run(parser.parse_args(["user", "move-threads", "erin"]), store) == 1
    assert "needs --home and --take" in capsys.readouterr().out


def _move_command(tmp_path: Path, home: Path) -> tuple[AccountsStore, list[str]]:
    """A store with the person's account, and the move of one of their threads."""
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=[].append)
    store.create_user("root", "pw")
    store.create_user("erin", "pw")
    take = _conversation(tmp_path / "theirs.json", THEIR_SIGNAL)
    return store, [
        "user", "move-threads", "erin", "--home", str(home), "--take", str(take),
        "--root", str(tmp_path / "root"),
    ]  # fmt: skip


def _admin(store: AccountsStore, args: list[str]) -> int:
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    return AccountsAdmin.run(parser.parse_args(args), store)


def test_ctrl_c_during_the_removal_restores_the_owners_home(tmp_path, capsys):
    home = _home(tmp_path)
    store, move = _move_command(tmp_path, home)
    before = AccountsThreadMove.manifest(home)
    unlink = AccountsThreadMove._unlink
    calls = []

    def interrupted(where, items):
        calls.append(where)
        if len(calls) == 1:  # the thread's rows and index lines are gone, its files are not
            raise KeyboardInterrupt
        unlink(where, items)

    first = ["--manifest", str(tmp_path / "m1.json"), "--backup", str(tmp_path / "b1")]
    with (
        patch.object(AccountsThreadMove, "_unlink", side_effect=interrupted),
        pytest.raises(KeyboardInterrupt),
    ):
        _admin(store, [*move, *first])
    assert calls[0] == home
    assert AccountsThreadMove.manifest(home) == before
    assert AccountsThreadMove.manifest(tmp_path / "root")["threads"] == []
    again = ["--manifest", str(tmp_path / "m2.json"), "--backup", str(tmp_path / "b2")]
    assert _admin(store, [*move, *again]) == 0
    assert json.loads(capsys.readouterr().out)["moved"] == [THEIR_SIGNAL]


# Runs the command in a process that dies in the removal, as a kill or a power cut ends it.
KILLED_MOVE = """
import argparse, os, sys
from pathlib import Path
from dreamference.accounts import AccountsAdmin, AccountsStore
from dreamference.accounts.accounts_thread_move import DATABASES, INDEX_FILES, AccountsThreadMove

def die(home, items):
    files = [home / rel for item in items.values() for rel in item["files"]]
    for path in files[: int(sys.argv[2])]:
        path.unlink()
    os._exit(9)

AccountsThreadMove._unlink = die
store = AccountsStore(Path(sys.argv[1]), primary_name="box", audit_sink=[].append)
parser = argparse.ArgumentParser()
AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
AccountsAdmin.run(parser.parse_args(sys.argv[3:]), store)
"""


def _wal(home):
    for path in AccountsThreadMove._databases(home):
        with contextlib.closing(sqlite3.connect(path)) as db:
            assert db.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)


def _killed_move(tmp_path, unlinked, *, older_rollout=False, wal=False):
    """A move whose process dies in the removal: rows and index lines are gone, files are not."""
    home = _home(tmp_path)
    if wal:
        _wal(home)
    store, move = _move_command(tmp_path, home)
    if older_rollout:
        rollout = next((home / "sessions").rglob(f"rollout-*-{THEIR_SIGNAL}.jsonl"))
        older = rollout.with_name("rollout-legacy.jsonl")
        rollout.rename(older)
        with contextlib.closing(sqlite3.connect(home / "state_5.sqlite")) as db, db:
            db.execute("UPDATE threads SET rollout_path=? WHERE id=?", (str(older), THEIR_SIGNAL))
    manifest = tmp_path / "m1.json"
    before = AccountsThreadMove.manifest(home)
    args = [*move, "--manifest", str(manifest), "--backup", str(tmp_path / "b1")]
    killed = subprocess.run(
        [sys.executable, "-c", KILLED_MOVE, str(tmp_path / "a.db"), str(unlinked), *args],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert killed.returncode == 9, killed.stderr
    assert AccountsThreadMove.manifest(home) != before
    restore = ["user", "move-threads", "erin", "--restore", str(manifest)]
    again = [*move, "--manifest", str(tmp_path / "m2.json"), "--backup", str(tmp_path / "b2")]
    return home, store, before, again, restore


@pytest.mark.parametrize("unlinked", [0, 1])
def test_a_move_killed_during_the_removal_is_finished_by_a_second_run(tmp_path, capsys, unlinked):
    home, store, before, again, restore = _killed_move(tmp_path, unlinked)
    root = tmp_path / "root"
    copy = AccountsThreadMove.manifest(root)
    left = AccountsThreadMove.manifest(home)
    assert _admin(store, [*again, "--dry-run"]) == 0
    assert json.loads(capsys.readouterr().out)["finish"] == [THEIR_SIGNAL]
    assert AccountsThreadMove.manifest(home) == left
    assert _admin(store, again) == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["finish"] == summary["already"] == [THEIR_SIGNAL]
    assert summary["moved"] == []
    assert THEIR_SIGNAL not in {u["id"] for u in summary["uncertain"]}
    assert AccountsThreadMove.manifest(root) == copy
    assert not AccountsThreadMove._leftovers(home, root, THEIR_SIGNAL)
    # The first move's manifest still undoes all of it.
    assert _admin(store, restore) == 0
    assert AccountsThreadMove.manifest(home) == before
    assert AccountsThreadMove.manifest(root)["threads"] == []


def test_a_second_run_removes_an_older_recorded_rollout(tmp_path, capsys):
    home, store, _, again, _ = _killed_move(tmp_path, 0, older_rollout=True)
    leftover = next((home / "sessions").rglob("rollout-legacy.jsonl"))
    copy = tmp_path / "root" / leftover.relative_to(home)
    assert copy.read_bytes() == leftover.read_bytes()
    assert _admin(store, again) == 0
    assert json.loads(capsys.readouterr().out)["finish"] == [THEIR_SIGNAL]
    assert not leftover.exists()
    assert copy.is_file()


@pytest.mark.parametrize("claim", ["chat", "shared", "fork", "keep", "origin"])
def test_a_second_run_preserves_leftovers_claimed_by_the_owner(tmp_path, capsys, claim):
    home, store, _, again, _ = _killed_move(tmp_path, 0)
    if claim == "chat":
        (home / "chat/threads.json").write_text(json.dumps({"thread": THEIR_SIGNAL}))
    elif claim == "shared":
        link = home / "ask" / OWNER_SIGNAL
        link.unlink()
        link.symlink_to((home / "ask" / THEIR_SIGNAL).readlink())
    elif claim == "fork":
        for path in (home, tmp_path / "root"):
            with contextlib.closing(sqlite3.connect(path / "state_5.sqlite")) as db, db:
                db.execute(
                    "INSERT INTO thread_spawn_edges VALUES (?, ?)", (THEIR_SIGNAL, OWNER_SIGNAL)
                )
    elif claim == "origin":
        for path in (home, tmp_path / "root"):
            rollout = next((path / "sessions").rglob(f"rollout-*-{THEIR_SIGNAL}.jsonl"))
            rollout.write_text(rollout.read_text().replace("ragon-signal", "ragon-desktop"))
    else:
        again += ["--keep", str(_conversation(tmp_path / "keep.json", THEIR_SIGNAL))]
    left = AccountsThreadMove.manifest(home)
    assert _admin(store, again) == 0
    assert json.loads(capsys.readouterr().out)["finish"] == []
    assert AccountsThreadMove.manifest(home) == left


def test_a_second_run_keeps_what_the_root_does_not_hold(tmp_path, capsys):
    home, store, _, again, restore = _killed_move(tmp_path, 0)
    changed = next((home / "sessions").rglob(f"rollout-*-{THEIR_SIGNAL}.jsonl"))
    changed.write_text(changed.read_text(encoding="utf-8") + "{}\n", encoding="utf-8")
    left = AccountsThreadMove.manifest(home)
    assert _admin(store, again) == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["finish"] == summary["moved"] == summary["already"] == []
    assert "--restore" in {u["id"]: u["reason"] for u in summary["uncertain"]}[THEIR_SIGNAL]
    assert AccountsThreadMove.manifest(home) == left
    root = tmp_path / "root"
    root_before = AccountsThreadMove.manifest(root)
    assert _admin(store, restore) == 1
    assert AccountsThreadMove.manifest(home) == left
    assert AccountsThreadMove.manifest(root) == root_before


def _edit_title(top, thread):
    with contextlib.closing(sqlite3.connect(top / "state_5.sqlite")) as db, db:
        done = db.execute("UPDATE threads SET title='later edit' WHERE id=?", (thread,))
        assert done.rowcount == 1


def _edit_index(top, _thread):
    index = top / "history.jsonl"
    index.write_bytes(index.read_bytes().replace(b'"ts":', b'"at":', 1))


def _edit_file(top, thread):
    next((top / "sessions").rglob(f"rollout-*-{thread}.jsonl")).unlink()


def _edit_schema(top, _thread):
    _db(top / "state_5.sqlite", "CREATE INDEX later ON threads(title);")


def _edit_type(top, thread):
    with contextlib.closing(sqlite3.connect(top / "state_5.sqlite")) as db, db:
        db.execute("UPDATE threads SET title=CAST(title AS BLOB) WHERE id=?", (thread,))


def _edit_version(top, _thread):
    _db(top / "state_5.sqlite", "PRAGMA user_version=7;")


@pytest.mark.parametrize("finished", [False, True])
@pytest.mark.parametrize("side", ["home", "root"])
@pytest.mark.parametrize(
    "edit", [_edit_title, _edit_index, _edit_file, _edit_schema, _edit_type, _edit_version]
)
def test_a_killed_move_is_not_undone_over_later_work(tmp_path, capsys, finished, side, edit):
    home, store, _, again, restore = _killed_move(tmp_path, 1)
    root = tmp_path / "root"
    if finished:
        assert _admin(store, again) == 0
    top, thread = (home, OWNER_SIGNAL) if side == "home" else (root, THEIR_SIGNAL)
    kept = AccountsThreadMove._content(top)
    edit(top, thread)
    assert AccountsThreadMove._content(top) != kept
    before = [AccountsThreadMove._content(path) for path in (home, root)]
    capsys.readouterr()
    assert _admin(store, restore) == 1
    assert "was used since the move" in "".join(capsys.readouterr())
    assert [AccountsThreadMove._content(path) for path in (home, root)] == before
    assert not list(tmp_path.glob(".removed-*"))


# Runs the command in a process that dies between two databases of the removal.
KILLED_BETWEEN_DATABASES = KILLED_MOVE.replace(
    "AccountsThreadMove._unlink = die",
    """
delete, databases = AccountsThreadMove._delete_rows, AccountsThreadMove._databases

def die_after_one(home, threads):
    AccountsThreadMove._databases = lambda top: databases(top)[:1]
    delete(home, threads)
    os._exit(9)

AccountsThreadMove._delete_rows = die_after_one
""",
)


@pytest.mark.parametrize("later", [None, _edit_title, _edit_index, _edit_schema])
def test_a_retry_that_finished_one_of_two_threads_can_be_undone(tmp_path, capsys, later):
    home, root = _home(tmp_path), tmp_path / "root"
    store, move = _move_command(tmp_path, home)
    _conversation(tmp_path / "theirs.json", THEIR_SIGNAL, THEIR_OLDER)
    before = AccountsThreadMove.manifest(home)
    manifest = tmp_path / "m1.json"
    args = [*move, "--manifest", str(manifest), "--backup", str(tmp_path / "b1")]
    killed = subprocess.run(
        [sys.executable, "-c", KILLED_BETWEEN_DATABASES, str(tmp_path / "a.db"), "0", *args],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert killed.returncode == 9, killed.stderr
    AccountsThreadMove.finish(home, root, [THEIR_OLDER])  # and then the second run dies too
    logs = AccountsThreadMove._rows(home, THEIR_SIGNAL)
    assert logs and not AccountsThreadMove._rows(home, THEIR_OLDER)
    if later is not None:
        later(home, OWNER_SIGNAL)
    kept = AccountsThreadMove._content(home)
    capsys.readouterr()
    restored = _admin(store, ["user", "move-threads", "erin", "--restore", str(manifest)])
    if later is None:
        assert restored == 0
        assert set(json.loads(capsys.readouterr().out)["restored"]) == {THEIR_SIGNAL, THEIR_OLDER}
        assert AccountsThreadMove.manifest(home) == before
    else:
        assert restored == 1
        assert "was used since the move" in "".join(capsys.readouterr())
        assert AccountsThreadMove._content(home) == kept


@pytest.mark.parametrize("edit", [_edit_title, _edit_index, _edit_schema, _edit_type])
def test_an_older_manifest_does_not_undo_a_same_count_edit_of_the_owner(tmp_path, edit):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    del record["afterContent"]
    edit(home, OWNER_SIGNAL)
    kept = AccountsThreadMove._content(home)
    with pytest.raises(AccountsError, match="was used since the move"):
        AccountsThreadMove.restore(record)
    assert AccountsThreadMove._content(home) == kept


def test_a_restore_reads_the_manifest_again_when_it_holds_the_homes(tmp_path, capsys):
    home = _home(tmp_path)
    before = AccountsThreadMove.manifest(home)
    store, move = _move_command(tmp_path, home)
    manifest = tmp_path / "m1.json"
    args = ["--manifest", str(manifest), "--backup", str(tmp_path / "b1")]
    assert _admin(store, [*move, *args]) == 0
    finished = json.loads(manifest.read_text(encoding="utf-8"))
    unfinished = {k: v for k, v in finished.items() if k not in ("after", "afterContent")}
    restore = ["user", "move-threads", "erin", "--restore", str(manifest)]
    manifest.write_text(json.dumps(unfinished), encoding="utf-8")
    assert _admin(store, restore) == 1  # nothing in it says what the homes should hold
    locked = AccountsThreadMove.locked
    for late, code in (({**finished, "root": str(tmp_path / "other")}, 1), (finished, 0)):
        manifest.write_text(json.dumps(unfinished), encoding="utf-8")

        def move_ends_first(*homes, late=late, **kwargs):
            manifest.write_text(json.dumps(late), encoding="utf-8")
            return locked(*homes, **kwargs)

        with patch.object(AccountsThreadMove, "locked", side_effect=move_ends_first):
            assert _admin(store, restore) == code
    assert AccountsThreadMove.manifest(home) == before


@pytest.mark.skipif(os.name == "nt", reason="a folder cannot be opened to be synced on Windows")
def test_the_backup_and_the_manifest_are_on_the_disk_before_anything_is_removed(tmp_path):
    home = _home(tmp_path)
    store, move = _move_command(tmp_path, home)
    backup, manifest = tmp_path / "kept" / "b", tmp_path / "records" / "m.json"
    sync, remove = AccountsThreadMove._sync, AccountsThreadMove._remove
    synced, at_removal = [], []

    def recorded(path):
        synced.append((path, manifest.exists()))
        sync(path)

    def removing(where, items):
        at_removal.extend(synced)
        remove(where, items)

    with (
        patch.object(AccountsThreadMove, "_sync", side_effect=recorded),
        patch.object(AccountsThreadMove, "_remove", side_effect=removing),
    ):
        assert _admin(store, [*move, "--backup", str(backup), "--manifest", str(manifest)]) == 0
    folders = [p for p in backup.rglob("*") if p.is_dir() and not p.is_symlink()]
    assert folders
    paths = {path for path, _ in at_removal}
    assert {*folders, backup, backup.parent, tmp_path} <= paths
    assert (manifest.parent, True) in at_removal  # the rename to the manifest's name


@pytest.mark.parametrize("first", ["move", "restore"])
def test_a_move_and_a_restore_of_the_same_homes_run_one_at_a_time(tmp_path, capsys, first):
    home = _home(tmp_path)
    store, move = _move_command(tmp_path, home)
    manifest = tmp_path / "m1.json"
    command = [*move, "--manifest", str(manifest), "--backup", str(tmp_path / "b1")]
    restore = ["user", "move-threads", "erin", "--restore", str(manifest)]
    other = [*move, "--manifest", str(tmp_path / "m2.json"), "--backup", str(tmp_path / "b2")]
    name = "_remove" if first == "move" else "_restore"
    if first == "restore":
        assert _admin(store, command) == 0
        command, other = restore, other
    else:
        other = restore
    step = getattr(AccountsThreadMove, name)
    nested = []

    def meanwhile(*args, **kwargs):
        if not nested:
            nested.append(None)
            nested[0] = _admin(store, other)
        step(*args, **kwargs)

    with patch.object(AccountsThreadMove, name, side_effect=meanwhile):
        assert _admin(store, command) == 0
    assert nested == [1]
    assert "is running" in "".join(capsys.readouterr())


def test_two_sources_cannot_prepare_the_same_missing_destination(tmp_path):
    home = _home(tmp_path)
    other = _home(tmp_path / "other")
    store, move = _move_command(tmp_path, home)
    root = tmp_path / "root"
    assert not root.exists()
    take = _conversation(tmp_path / "other.json", THEIR_OLDER)
    again = [
        "user", "move-threads", "erin", "--home", str(other), "--root", str(root),
        "--take", str(take), "--manifest", str(tmp_path / "m2.json"),
        "--backup", str(tmp_path / "b2"),
    ]  # fmt: skip
    plan = AccountsThreadMove.plan
    nested = []

    def meanwhile(source, *args):
        if source == home:
            nested.append(_admin(store, again))
        return plan(source, *args)

    with patch.object(AccountsThreadMove, "plan", side_effect=meanwhile):
        paths = ["--manifest", str(tmp_path / "m1.json"), "--backup", str(tmp_path / "b1")]
        assert _admin(store, [*move, *paths]) == 0
    assert nested == [1]
    assert AccountsThreadMove.manifest(root)["threads"] == [THEIR_SIGNAL]


@pytest.mark.skipif(os.name == "nt", reason="making a link needs a privilege on Windows")
def test_a_move_and_a_restore_refuse_a_link_at_the_locks_name(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    store, move = _move_command(tmp_path, home)
    root.mkdir()
    planted, target = root / ".move-threads.lock", tmp_path / "elsewhere"
    planted.symlink_to(target)
    before = AccountsThreadMove.manifest(home)
    paths = ["--manifest", str(tmp_path / "m.json"), "--backup", str(tmp_path / "b")]
    assert _admin(store, [*move, *paths]) != 0
    assert not target.exists()
    assert AccountsThreadMove.manifest(home) == before


@pytest.mark.skipif(
    not hasattr(os, "geteuid") or os.geteuid() == 0,
    reason="Unix multi-user 0700 home permission check (root and Windows bypass chmod 0000)",
)
def test_a_root_of_another_unix_user_is_refused_before_anything_and_names_the_sudo_line(
    tmp_path, capsys
):
    # An account's own home is 0700 and its own Unix user's: the login user cannot write it.
    home = _home(tmp_path)
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=[].append)
    store.create_user("root", "pw")
    store.create_user("erin", "pw")
    take = _conversation(tmp_path / "theirs.json", THEIR_SIGNAL, THEIR_OLDER)
    theirs = tmp_path / "theirs"
    root = theirs / ".ragon"
    root.mkdir(parents=True)
    theirs.chmod(0o000)  # as another user's 0700 folder looks to this one: no lookup inside
    before = AccountsThreadMove.manifest(home)
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    move = [
        "user", "move-threads", "erin", "--home", str(home), "--take", str(take),
        "--root", str(root), "--manifest", str(tmp_path / "m.json"), "--backup", str(tmp_path / "bk"),
    ]  # fmt: skip
    program = tmp_path / "bin" / "ragon-admin"
    program.parent.mkdir()
    program.write_text("#!/bin/sh\n", encoding="utf-8")
    program.chmod(0o755)
    try:
        # The console script names itself; a `python -c` start falls back to PATH's ragon-admin.
        for first in (str(program), "-c"):
            with (
                patch.object(sys, "argv", [first, "node", *move]),
                patch.dict(os.environ, {"PATH": str(program.parent)}),
            ):
                assert AccountsAdmin.run(parser.parse_args(move), store) == 1
            said = capsys.readouterr().out
            assert f"{theirs} belongs to another Unix user" in said
            line = f"Run it as: sudo env HOME={Path.home()} {program} node user move-threads erin"
            assert line in said
    finally:
        theirs.chmod(0o700)
    assert AccountsThreadMove.manifest(home) == before
    assert not (tmp_path / "m.json").exists() and not (tmp_path / "bk").exists()
    assert list(root.iterdir()) == []


def test_run_as_root_what_the_move_wrote_goes_back_to_its_owners(tmp_path):
    # Root is simulated: the paths in `rooted` read as root's, the rest as the user 1000's.
    owner, theirs = (1000, 1000), (2000, 2000)
    home, root = tmp_path / "home", tmp_path / "acct" / ".ragon"
    (home / "sessions").mkdir(parents=True)
    (home / "old-root-file").write_text("x", encoding="utf-8")
    root.mkdir(parents=True)
    rooted = {str(home / "old-root-file")}
    chowned: dict[str, tuple[int, int]] = {}

    def owner_of(path):
        if str(path) in chowned:
            return chowned[str(path)]
        if str(path) in rooted:
            return (0, 0)
        return theirs if str(path).startswith(str(root)) else owner

    def chown(path, uid, gid, *, follow_symlinks=True):
        assert follow_symlinks is False
        chowned[str(path)] = (uid, gid)

    with (
        patch("os.geteuid", return_value=0, create=True),
        patch.object(AccountsThreadMove, "_owner", side_effect=owner_of),
        patch("os.chown", side_effect=chown, create=True),
    ):
        before = AccountsThreadMove.owned_by_root(home)
        assert before == {str(home / "old-root-file")}
        # What the run writes: files in both homes, a link, and a new backup folder.
        made = [home / "sessions" / "new.jsonl", root / "sessions", root / "sessions" / "t.jsonl"]
        (root / "sessions").mkdir()
        for path in (made[0], made[2]):
            path.write_text("y", encoding="utf-8")
        (root / "link").symlink_to("/etc/passwd")
        backup = tmp_path / "data" / "backups" / "move-1"
        backup.mkdir(parents=True)
        (backup / "copy").write_text("z", encoding="utf-8")
        rooted |= {str(p) for p in [*made, root / "link", backup, backup.parent, backup / "copy"]}
        AccountsThreadMove.hand_back(home, before)
        AccountsThreadMove.hand_back(root)
        AccountsThreadMove.hand_back(backup)
    assert chowned[str(made[0])] == owner
    assert str(home / "old-root-file") not in chowned
    assert chowned[str(made[1])] == theirs and chowned[str(made[2])] == theirs
    assert chowned[str(root / "link")] == theirs
    assert chowned[str(backup)] == owner and chowned[str(backup.parent)] == owner
    assert chowned[str(backup / "copy")] == owner


@contextlib.contextmanager
def _without_proc(lsof, run=None):
    """The guard on the macOS path: no /proc, the given lsof binary and its answer."""
    with contextlib.ExitStack() as stack:
        stack.enter_context(
            patch("dreamference.accounts.accounts_thread_move.PROC_FDS", Path("/nonexistent/fd"))
        )
        stack.enter_context(patch.object(AccountsThreadMove, "_is_windows", return_value=False))
        stack.enter_context(patch.object(AccountsThreadMove, "_lsof", return_value=lsof))
        if run is not None:
            stack.enter_context(
                patch("dreamference.accounts.accounts_thread_move.subprocess.run", run)
            )
        yield


def _lsof_answer(stdout="", stderr="", returncode=1):
    return lambda *_args, **_kwargs: subprocess.CompletedProcess([], returncode, stdout, stderr)


@pytest.mark.parametrize(
    ("lsof", "answer", "refusal"),
    [
        (
            "/usr/sbin/lsof",
            _lsof_answer("p4242\nf3\nn/x/logs_2.sqlite\n"),
            "process 4242 .* stop it",
        ),
        ("/usr/sbin/lsof", _lsof_answer("", "lsof: odd\n"), "lsof exited 1"),
        ("/usr/sbin/lsof", _lsof_answer("garbage\n", "", 0), "lsof exited 0"),
        (None, None, "no /proc and no lsof"),
    ],
)
def test_without_proc_lsof_names_the_holders_and_anything_unclear_refuses(
    tmp_path, lsof, answer, refusal
):
    home = _home(tmp_path)
    root = tmp_path / "root"
    before = AccountsThreadMove.manifest(home)
    with _without_proc(lsof, answer), pytest.raises(AccountsError, match=refusal):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert AccountsThreadMove.manifest(home) == before


def test_without_proc_lsof_naming_no_holder_lets_the_move_run(tmp_path):
    home = _home(tmp_path)
    root = tmp_path / "root"
    backup = tmp_path / "bk"
    asked: list[list[str]] = []
    open_path = os.open

    def open_as_windows(path, *args, **kwargs):
        # On POSIX, model the Windows refusal to open a backup directory for sync.
        if (
            os.name != "nt"
            and isinstance(path, Path)
            and path.is_relative_to(backup)
            and path.is_dir()
        ):
            raise PermissionError("cannot open a backup directory on Windows")
        return open_path(path, *args, **kwargs)

    def run(argv, **_kwargs):
        asked.append(argv)
        return subprocess.CompletedProcess(argv, 1, "", "")

    refuse_open = AccountsThreadMove._refuse_open

    def check_with_lsof(*homes):
        with _without_proc("/usr/sbin/lsof", run):
            refuse_open(*homes)

    with (
        patch.object(AccountsThreadMove, "_is_windows", return_value=True),
        patch("dreamference.accounts.accounts_thread_move.os.open", open_as_windows),
        patch.object(AccountsThreadMove, "_refuse_open", side_effect=check_with_lsof),
    ):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], backup)
    assert THEIR_SIGNAL in json.dumps(AccountsThreadMove.manifest(root)["threads"])
    paths = asked[0][asked[0].index("--") + 1 :]
    assert paths and all(Path(path).exists() for path in paths)  # the root's missing ones not


def test_windows_open_database_guard_refuses_holder_and_allows_closed(tmp_path):
    home = _home(tmp_path)
    root = tmp_path / "root"
    before = AccountsThreadMove.manifest(home)
    if os.name == "nt":
        held = sqlite3.connect(home / "logs_2.sqlite")
        held.execute("SELECT COUNT(*) FROM logs").fetchone()
        try:
            with pytest.raises(AccountsError, match=rf"process {os.getpid()} .* stop it first"):
                AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
        finally:
            held.close()
        assert AccountsThreadMove.manifest(home) == before
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
        assert THEIR_SIGNAL in AccountsThreadMove.manifest(root)["threads"]
        return

    with (
        patch("dreamference.accounts.accounts_thread_move.PROC_FDS", Path("/nonexistent/fd")),
        patch.object(AccountsThreadMove, "_is_windows", return_value=True),
        patch.object(AccountsThreadMove, "_windows_path_is_open", return_value=True),
        patch.object(AccountsThreadMove, "_rm_holder_pids", return_value=["5150"]),
        pytest.raises(AccountsError, match=r"process 5150 .* stop it first"),
    ):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert AccountsThreadMove.manifest(home) == before


@pytest.mark.parametrize("used", ["home", "root"])
def test_restore_refuses_without_writing_when_home_or_root_changed_since_move(tmp_path, used):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    if used == "home":
        with contextlib.closing(sqlite3.connect(home / "state_5.sqlite")) as db, db:
            db.execute("INSERT INTO threads VALUES ('new', '', '', 'since the move')")
        with (home / "history.jsonl").open("a", encoding="utf-8") as history:
            history.write(json.dumps({"session_id": "new", "ts": 9, "text": "x"}) + "\n")
    else:
        rollout = next(root.glob(f"sessions/**/*{THEIR_SIGNAL}.jsonl"))
        with rollout.open("a", encoding="utf-8") as turns:
            turns.write('{"type": "event_msg", "payload": {"text": "since the move"}}\n')
    used_since = (AccountsThreadMove.manifest(home), AccountsThreadMove.manifest(root))
    with contextlib.suppress(AccountsError):
        AccountsThreadMove.restore(record)
    assert (AccountsThreadMove.manifest(home), AccountsThreadMove.manifest(root)) == used_since
    with pytest.raises(AccountsError, match="used since the move"):
        AccountsThreadMove.restore(record)


def test_a_stopped_restore_and_a_record_without_after_can_still_be_restored(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    with (
        patch.object(AccountsThreadMove, "_delete_rows", side_effect=OSError("stopped")),
        pytest.raises(OSError, match="stopped"),
    ):
        AccountsThreadMove.restore(record)
    assert AccountsThreadMove.restore(record) == record["before"]["home"]
    again = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk2")
    del again["after"]
    assert AccountsThreadMove.restore(again) == again["before"]["home"]


def test_move_preserves_unicode_line_separators_in_index_files(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    text = "a\u2028b\u2029c\u0085d"
    added = [
        json.dumps({"session_id": thread, "ts": 9, "text": text}, ensure_ascii=False)
        for thread in (THEIR_SIGNAL, OWNER_SIGNAL)
    ]
    with (home / "history.jsonl").open("a", encoding="utf-8") as history:
        history.write("".join(f"{line}\n" for line in added))
    AccountsThreadMove.prepare_root(home, root, "7")
    AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    for top, line in ((root, added[0]), (home, added[1])):
        lines = (top / "history.jsonl").read_text(encoding="utf-8").split("\n")[:-1]
        assert line in lines
        assert all(json.loads(one)["session_id"] for one in lines)


def test_restore_accepts_legacy_unicode_index_counts(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    indices = ((home, "history.jsonl"), (root, "session_index.jsonl"))
    for top, name in indices:
        with (top / name).open("a", encoding="utf-8") as index:
            index.write(json.dumps({"text": "a\u2028b"}, ensure_ascii=False) + "\n")

    def legacy_lines(top, state):
        return {
            **state,
            "lines": {
                name: len((top / name).read_text(encoding="utf-8").splitlines())
                for name in state["lines"]
            },
        }

    before = legacy_lines(home, AccountsThreadMove.manifest(home))
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    record["before"]["home"] = before
    for key, top in (("home", home), ("root", root)):
        record["after"][key] = legacy_lines(top, record["after"][key])
    without_proof = {key: value for key, value in record.items() if key != "afterContent"}
    with pytest.raises(AccountsError, match="by hand"):
        AccountsThreadMove.restore(without_proof)
    assert AccountsThreadMove.restore(record) == before


@pytest.mark.parametrize("changed", ["db", "index"])
@pytest.mark.parametrize("interrupted", [False, True])
def test_restore_preserves_same_count_edits(tmp_path, changed, interrupted):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    if interrupted:
        with (
            patch.object(AccountsThreadMove, "_delete_rows", side_effect=OSError("stopped")),
            pytest.raises(OSError, match="stopped"),
        ):
            AccountsThreadMove.restore(record)
    if changed == "db":
        db_path = home / "state_5.sqlite"
        with contextlib.closing(sqlite3.connect(db_path)) as db, db:
            db.execute("UPDATE threads SET title = ? WHERE id = ?", ("later edit", OWNER_SIGNAL))
        before = db_path.read_bytes()
    else:
        db_path = home / "history.jsonl"
        before = db_path.read_bytes().replace(b'"ts":', b'"updated":')
        assert before != db_path.read_bytes()
        db_path.write_bytes(before)
    root_before = AccountsThreadMove.manifest(root)

    with pytest.raises(AccountsError, match=r"used since|changed since"):
        AccountsThreadMove.restore(record)
    assert db_path.read_bytes() == before
    assert AccountsThreadMove.manifest(root) == root_before


def test_restore_refuses_second_restore_while_first_is_writing(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    restore = AccountsThreadMove._restore

    def during_restore(*args, **kwargs):
        with patch.object(AccountsThreadMove, "_restore", wraps=restore) as second:
            with pytest.raises(AccountsError, match="another move-threads or --restore"):
                AccountsThreadMove.restore(record)
            second.assert_not_called()
        return restore(*args, **kwargs)

    with patch.object(AccountsThreadMove, "_restore", side_effect=during_restore):
        assert AccountsThreadMove.restore(record) == record["before"]["home"]


@pytest.mark.parametrize("where", [".", "../home", "ask/inner", "sessions/inner"])
def test_a_root_inside_the_owners_home_is_refused_before_anything_is_written(
    tmp_path, capsys, where
):
    home = _home(tmp_path)
    store, move = _move_command(tmp_path, home)
    (home / "web").mkdir()
    (home / "web/served-account.json").write_text('{"user_id": "owner"}\n', encoding="utf-8")
    root = home / where
    before, entries = AccountsThreadMove._content(home), sorted(home.rglob("*"))
    backup = tmp_path / "bk"
    args = [*move, "--root", str(root), "--backup", str(backup)]
    code = _admin(store, [*args, "--manifest", str(tmp_path / "m.json")])
    assert AccountsThreadMove._content(home) == before
    assert sorted(home.rglob("*")) == entries
    assert code == 1
    assert "the owner's home" in "".join(capsys.readouterr())
    with pytest.raises(AccountsError, match="the owner's home"):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], backup)
    with pytest.raises(AccountsError, match="the owner's home"):
        AccountsThreadMove.prepare_root(home, root, "7")
    assert AccountsThreadMove._content(home) == before
    assert sorted(home.rglob("*")) == entries
    assert json.loads((home / "web/served-account.json").read_text()) == {"user_id": "owner"}
    assert not backup.exists()


@pytest.mark.parametrize("served", ['{"user_id": "user-1"}\n', "[]", "not json"])
def test_a_root_that_serves_another_account_is_refused(tmp_path, served):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "user-1")
    marker = root / "web/served-account.json"
    marker.write_text(served, encoding="utf-8")
    (root / "config.toml").unlink()
    with pytest.raises(AccountsError, match="another account"):
        AccountsThreadMove.prepare_root(home, root, "user-2")
    assert marker.read_text(encoding="utf-8") == served
    assert not (root / "config.toml").exists()


@pytest.mark.parametrize("undone", ["restore", "rollback"])
@pytest.mark.parametrize("own", [False, True])
def test_an_undone_move_takes_its_index_lines_out_of_the_root(tmp_path, undone, own):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    names = ("session_index.jsonl", "history.jsonl")
    if own:  # lines of a thread they started themselves
        for name in names:
            line = json.dumps({"id": "own", "session_id": "own", "text": "theirs"})
            (root / name).write_text(f"{line}\n", encoding="utf-8")
    before = AccountsThreadMove.manifest(root)["lines"]
    kept = {name: (root / name).read_bytes() for name in names if own}
    threads = [THEIR_SIGNAL, THEIR_OLDER]
    if undone == "restore":
        record = AccountsThreadMove.move(home, root, threads, tmp_path / "bk")
        assert record["after"]["root"]["lines"] != before
        AccountsThreadMove.restore(record)
    else:
        with (
            patch.object(AccountsThreadMove, "_verify_after", side_effect=AccountsError("boom")),
            pytest.raises(AccountsError, match="the owner's home was restored"),
        ):
            AccountsThreadMove.move(home, root, threads, tmp_path / "bk")
    assert AccountsThreadMove.manifest(root)["lines"] == before
    assert {name: (root / name).read_bytes() for name in names if (root / name).exists()} == kept


def test_archived_signal_threads_move_or_are_listed_as_uncertain(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    theirs, _ = _archive(home, THEIR_SIGNAL), _archive(home, UNNAMED_SIGNAL)
    before = AccountsThreadMove.manifest(home)
    plan = AccountsThreadMove.plan(home, root, [THEIR_SIGNAL], [OWNER_SIGNAL])
    assert plan["move"] == [THEIR_SIGNAL]
    assert UNNAMED_SIGNAL in {u["id"] for u in plan["uncertain"]}
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert not (home / theirs).exists()
    assert record["after"]["root"]["files"][theirs] == before["files"][theirs]
    row = AccountsThreadMove._row(root, THEIR_SIGNAL)
    assert row is not None and Path(row["rollout_path"]) == root / theirs
    assert AccountsThreadMove.restore(record) == before
    assert (home / theirs).is_file() and not (root / theirs).exists()


def test_admin_reports_an_uninspected_compressed_rollout(tmp_path, capsys):
    home = _home(tmp_path)
    rollout = home / _archive(home, UNNAMED_SIGNAL)
    compressed = rollout.with_suffix(".jsonl.zst")
    # Zstandard frame containing a session_meta record for UNNAMED_SIGNAL.
    archive = bytes.fromhex(
        "28b52ffd0458b50200b285121790376d5d3982a24552491c6cfc3f3756ac"
        "f5224f4e62384392b8b83cb8957a0ed98c345de241a42e0efc1fd47f41fd"
        "7f1de0361368c44c9c16c7192ebe640a8454dc356bb3318e642403002001"
        "99ad4e007ae74e563f"
    )
    compressed.write_bytes(archive)
    rollout.unlink()
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=[].append)
    store.create_user("root", "pw")
    store.create_user("recipient", "pw")
    take = _conversation(tmp_path / "take.json", THEIR_SIGNAL)
    keep = _conversation(tmp_path / "keep.json", OWNER_SIGNAL)
    root, manifest = tmp_path / "root", tmp_path / "move.json"
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    args = [
        "user", "move-threads", "recipient", "--home", str(home), "--take", str(take),
        "--keep", str(keep), "--root", str(root), "--manifest", str(manifest),
        "--backup", str(tmp_path / "backup"),
    ]  # fmt: skip

    assert AccountsAdmin.run(parser.parse_args(args), store) == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["moved"] == [THEIR_SIGNAL]
    assert compressed.read_bytes() == archive
    relative = compressed.relative_to(home).as_posix()
    assert not (root / relative).exists()
    assert summary.get("uninspected_rollouts") == [relative]
    assert json.loads(manifest.read_text(encoding="utf-8"))["plan"]["uninspected_rollouts"] == [
        relative
    ]


@pytest.mark.skipif(os.name == "nt", reason="making a link needs a privilege on Windows")
def test_move_refuses_a_redirected_archive_in_the_root(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    _archive(home, THEIR_SIGNAL)
    AccountsThreadMove.prepare_root(home, root, "7")
    other = tmp_path / "other"
    other.mkdir()
    (root / "archived_sessions").symlink_to(other, target_is_directory=True)
    with pytest.raises(AccountsError, match="rollout path"):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert list(other.iterdir()) == [] and not (tmp_path / "bk").exists()


@pytest.mark.parametrize("stopped", [False, True])
def test_a_manifest_without_the_archived_rollouts_can_still_be_undone(tmp_path, stopped):
    home, root = _home(tmp_path), tmp_path / "root"
    _archive(home, OWNER_SIGNAL)
    AccountsThreadMove.prepare_root(home, root, "7")
    record: dict = {}
    after = AccountsThreadMove.move(
        home, root, [THEIR_SIGNAL], tmp_path / "bk", copied=record.update
    )
    # As a release that knew only sessions/ wrote it.
    if stopped:
        files = AccountsThreadMove._file_digests(root, archived=False)
        record["rootContent"] = {"files": files}
    else:
        state = AccountsThreadMove._restore_state(home, root, archived=False)
        record = {**after, "afterContent": state}
    del record["archived"]
    for when in ("before", "after"):
        for side in record.get(when, {}).values():
            side["files"] = {
                rel: digest
                for rel, digest in side["files"].items()
                if not rel.startswith("archived_sessions/")
            }
    assert AccountsThreadMove.restore(record) == record["before"]["home"]
    assert AccountsThreadMove.manifest(root)["threads"] == []


def test_legacy_restore_preserves_recipient_edit(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    del record["afterContent"]
    _edit_title(root, THEIR_SIGNAL)
    before = AccountsThreadMove._restore_state(home, root)
    with pytest.raises(AccountsError, match="backup"):
        AccountsThreadMove.restore(record)
    assert AccountsThreadMove._restore_state(home, root) == before


def test_stopped_restore_preserves_hidden_rowid(tmp_path):
    home, store, _, _, restore = _killed_move(tmp_path, 1)
    path = home / "thread_history_1.sqlite"
    with contextlib.closing(sqlite3.connect(path)) as db, db:
        assert db.execute(
            "UPDATE thread_items SET rowid=rowid+1000 WHERE thread_id=?", (OWNER_SIGNAL,)
        ).rowcount
    before = path.read_bytes()
    assert _admin(store, restore) == 1
    assert path.read_bytes() == before


def test_restore_recovers_hot_journal_of_retry(tmp_path):
    home = _home(tmp_path)
    path = home / "thread_history_1.sqlite"
    with contextlib.closing(sqlite3.connect(path)) as db, db:
        db.executemany(
            "INSERT INTO thread_items VALUES (?, ?, zeroblob(8192))",
            [(THEIR_SIGNAL, str(i)) for i in range(80)],
        )
    store, move = _move_command(tmp_path, home)
    manifest = tmp_path / "move.json"
    before = AccountsThreadMove.manifest(home)
    args = [*move, "--manifest", str(manifest), "--backup", str(tmp_path / "bk")]
    killed = subprocess.run(
        [sys.executable, "-c", KILLED_BETWEEN_DATABASES, str(tmp_path / "a.db"), "0", *args],
        timeout=120,
    )
    assert killed.returncode == 9
    transaction = """
import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute('PRAGMA cache_size=3')
db.execute('PRAGMA secure_delete=ON')
db.execute('DELETE FROM thread_items WHERE thread_id=?', (sys.argv[2],))
os._exit(9)
"""
    assert (
        subprocess.run(
            [sys.executable, "-c", transaction, str(path), THEIR_SIGNAL], timeout=30
        ).returncode
        == 9
    )
    assert Path(str(path) + "-journal").read_bytes()[:8] == bytes.fromhex("d9d505f920a163d7")
    assert _admin(store, ["user", "move-threads", "erin", "--restore", str(manifest)]) == 0
    assert AccountsThreadMove.manifest(home) == before


@pytest.mark.parametrize("left", ["-wal", "-journal"])
def test_a_killed_move_is_undone_past_what_sqlite_left_beside_a_database(tmp_path, left):
    home, store, before, _, restore = _killed_move(tmp_path, 1, wal=left == "-wal")
    path = home / "state_5.sqlite"
    if left == "-journal":  # of a small change that never reached the database
        change = """
import os, sqlite3, sys
sqlite3.connect(sys.argv[1]).execute("UPDATE threads SET title='never written'")
os._exit(9)
"""
        killed = subprocess.run([sys.executable, "-c", change, str(path)], timeout=30, check=False)
        assert killed.returncode == 9
    else:  # a read-only look at it
        AccountsThreadMove.manifest(home)
    assert Path(str(path) + left).exists()
    assert _admin(store, restore) == 0
    assert AccountsThreadMove.manifest(home) == before


def test_rows_only_stopped_manifest_explains_manual_recovery(tmp_path):
    home, _, _, _, _ = _killed_move(tmp_path, 1)
    manifest = tmp_path / "m1.json"
    record = json.loads(manifest.read_text())
    root = Path(record["root"])
    # Rebuild the old on-disk record with the rows-only writer's algorithm.
    parts = AccountsThreadMove._manifest_files(root)
    for path in AccountsThreadMove._databases(root):
        with contextlib.closing(sqlite3.connect(path)) as db:
            names = AccountsThreadMove._tables(db)
            db.text_factory = bytes
            tables = {}
            for name in names:
                rows = db.execute(f'SELECT * FROM "{name}"')
                total = sum(
                    int.from_bytes(hashlib.sha256(repr(row).encode()).digest(), "big")
                    for row in rows
                )
                tables[name] = f"{total:x}"
        parts[path.name] = hashlib.sha256(json.dumps(tables, sort_keys=True).encode()).hexdigest()

    for name in DATABASES:
        parts.setdefault(name, "")
    parts.update({name: AccountsThreadMove._digest(root / name) for name, _ in INDEX_FILES})
    record = {key: record[key] for key in ("before", "home", "root", "backup", "moved")}
    record["rootContent"] = hashlib.sha256(json.dumps(parts, sort_keys=True).encode()).hexdigest()
    AccountsThreadMove.write_manifest(manifest, record)
    before = AccountsThreadMove._restore_state(home, root)
    with pytest.raises(AccountsError) as error:
        AccountsThreadMove.restore(record, manifest)
    assert all(
        word in str(error.value) for word in (str(manifest), str(tmp_path / "b1"), "by hand")
    )
    assert AccountsThreadMove._restore_state(home, root) == before


@pytest.mark.parametrize("later", [None, "title", "removed_again"])
def test_retry_after_database_replacement_preserves_later_work(tmp_path, later):
    home, root = _home(tmp_path), tmp_path / "root"
    with contextlib.closing(sqlite3.connect(home / "state_5.sqlite")) as db:
        assert db.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    destination = root / "logs_2.sqlite"
    replace = Path.replace

    def stop_after_publish(source, target):
        result = replace(source, target)
        if target == destination:
            raise OSError("stopped after rename")
        return result

    with patch.object(Path, "replace", stop_after_publish), pytest.raises(OSError, match="rename"):
        AccountsThreadMove.restore(record)
    if later is not None:
        if later == "title":
            _edit_title(home, OWNER_SIGNAL)
        else:
            next((home / "sessions").rglob(f"*{THEIR_SIGNAL}.jsonl")).unlink()
        before = AccountsThreadMove._restore_state(home, root)
        with pytest.raises(AccountsError, match="checkpoint"):
            AccountsThreadMove.restore(record)
        assert before == AccountsThreadMove._restore_state(home, root)
    else:
        assert AccountsThreadMove.restore(record) == record["before"]["home"]


class _Cut(BaseException):
    """The process ended here."""


@contextlib.contextmanager
def _cut_at(number):
    """Ends at the `number`-th change of a file, folder or database: it and all later ones fail."""
    done = itertools.count(1)
    cut = []

    def before(real):
        def call(*args, **kwargs):
            if next(done) >= number:
                cut.append(args)
                raise _Cut
            return real(*args, **kwargs)

        return call

    class Connection(sqlite3.Connection):
        __exit__ = before(sqlite3.Connection.__exit__)  # a cut commit never reaches the file

    with (
        patch.object(shutil, "copy2", before(shutil.copy2)),
        patch.object(Path, "replace", before(Path.replace)),
        patch.object(Path, "unlink", before(Path.unlink)),
        patch.object(Path, "mkdir", before(Path.mkdir)),
        patch.object(Path, "rmdir", before(Path.rmdir)),
        patch.object(Path, "symlink_to", before(Path.symlink_to)),
        patch.object(Path, "write_text", before(Path.write_text)),
        patch.object(shutil, "copytree", before(shutil.copytree)),
        patch.object(sqlite3, "connect", partial(sqlite3.connect, factory=Connection)),
    ):
        yield cut


def _stopped_rollback(base, number, fails, *, wal):
    """A move whose check `fails`, and whose rollback ends at its `number`-th file."""
    home, root = _home(base), base / "root"
    if wal:
        _wal(home)
    AccountsThreadMove.prepare_root(home, root, "7")
    before = AccountsThreadMove.manifest(home)
    digests = AccountsThreadMove._file_digests(home)
    manifest, cut = base / "move.json", []
    with contextlib.ExitStack() as rollback:

        def fail(*_args):
            cut.append(rollback.enter_context(_cut_at(number)))
            raise AccountsError("boom")

        rollback.enter_context(patch.object(AccountsThreadMove, fails, side_effect=fail))
        with pytest.raises((_Cut, AccountsError)):
            AccountsThreadMove.move(
                home,
                root,
                [THEIR_SIGNAL, THEIR_OLDER],
                base / "bk",
                copied=lambda record: AccountsThreadMove.write_manifest(manifest, record),
            )
    return home, root, manifest, before, digests, bool(cut[0])


@pytest.mark.parametrize("wal", [False, True])
def test_a_rollback_cut_off_at_any_file_can_be_undone_with_restore(tmp_path, wal):
    for number in itertools.count(1):
        base = tmp_path / str(number)
        base.mkdir()
        home, root, manifest, before, _, cut = _stopped_rollback(
            base, number, "_verify_after", wal=wal
        )
        if cut:
            record = json.loads(manifest.read_text(encoding="utf-8"))
            assert AccountsThreadMove.restore(record, manifest) == before, number
        assert AccountsThreadMove.manifest(home) == before, number
        assert AccountsThreadMove.manifest(root)["threads"] == [], number
        if not cut:
            break
    assert number > 10


def test_a_move_that_fails_before_the_removal_writes_nothing_into_the_owners_home(tmp_path):
    for number in itertools.count(1):
        base = tmp_path / str(number)
        base.mkdir()
        home, root, _, before, digests, cut = _stopped_rollback(
            base, number, "_verify_copies", wal=False
        )
        assert AccountsThreadMove._file_digests(home) == digests, number
        if not cut:
            break
        # A cut leaves part of the copy in the root; the next run completes it.
        threads = [THEIR_SIGNAL, THEIR_OLDER]
        assert AccountsThreadMove.plan(home, root, threads, [])["move"] == threads
        record = AccountsThreadMove.move(home, root, threads, base / "bk2")
        assert AccountsThreadMove.restore(record) == before
    assert AccountsThreadMove.manifest(root)["threads"] == []
    assert number > 2


def test_a_rollback_keeps_what_the_owner_wrote_during_the_move(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    remove = AccountsThreadMove._remove

    def used(top, items):
        remove(top, items)
        _edit_title(top, OWNER_SIGNAL)
        raise AccountsError("boom")

    with (
        patch.object(AccountsThreadMove, "_remove", side_effect=used),
        pytest.raises(AccountsError, match="--restore"),
    ):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert AccountsThreadMove._row(home, OWNER_SIGNAL)["title"] == "later edit"
    assert AccountsThreadMove._row(root, THEIR_SIGNAL)


@pytest.mark.parametrize("wal", [False, True])
def test_a_move_cut_off_at_any_write_can_be_undone_or_run_again(tmp_path, wal):
    threads, seen = [THEIR_SIGNAL, THEIR_OLDER], set()
    for number in itertools.count(1):
        base = tmp_path / str(number)
        base.mkdir()
        home, root, manifest = _home(base), base / "root", base / "move.json"
        if wal:
            _wal(home)
        AccountsThreadMove.prepare_root(home, root, "7")
        before, rows = AccountsThreadMove.manifest(home), AccountsThreadMove._parts(home)

        def keep(record, manifest=manifest):
            AccountsThreadMove.write_manifest(manifest, record)

        with _cut_at(number) as cut, contextlib.suppress(_Cut):
            AccountsThreadMove.move(home, root, threads, base / "bk", copied=keep)
        if not cut:
            break
        seen.add(manifest.exists())
        if manifest.exists():
            record = json.loads(manifest.read_text(encoding="utf-8"))
            assert AccountsThreadMove.restore(record, manifest) == before, number
            assert AccountsThreadMove.manifest(root)["threads"] == [], number
        else:  # nothing was removed yet; the next run completes the copy
            assert AccountsThreadMove._parts(home) == rows, number
            assert AccountsThreadMove.manifest(home) == before, number
            assert AccountsThreadMove.plan(home, root, threads, [])["move"] == threads
            record = AccountsThreadMove.move(home, root, threads, base / "bk2")
            assert AccountsThreadMove.restore(record) == before, number
        assert AccountsThreadMove._parts(home) == rows, number
    assert seen == {False, True}


@pytest.mark.parametrize("error", [_Cut, sqlite3.OperationalError])
def test_a_first_move_keeps_files_named_like_its_new_database(tmp_path, error):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    names = [name + end for name in DATABASES for end in (".tmp", ".tmp-journal", ".tmp-wal")]
    for name in names:
        (root / name).write_bytes(b"not the move's: " + name.encode())
    before, made = AccountsThreadMove.manifest(home), []

    class Connection(sqlite3.Connection):
        def execute(self, sql, *args):
            if sql.startswith("CREATE"):
                made.append(sql)
                if len(made) == 2:  # the schema is half made
                    raise error
            return super().execute(sql, *args)

    def kept():
        found = {name: (root / name).read_bytes() for name in names if (root / name).exists()}
        return found == {name: b"not the move's: " + name.encode() for name in names}

    with (
        patch.object(sqlite3, "connect", partial(sqlite3.connect, factory=Connection)),
        pytest.raises((_Cut, AccountsError)),
    ):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert len(made) == 2
    assert kept()
    assert {p.name for p in root.iterdir() if "sqlite" in p.name} == set(names)
    assert AccountsThreadMove.manifest(home) == before
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk2")
    assert AccountsThreadMove._row(root, THEIR_SIGNAL)
    assert kept()
    assert AccountsThreadMove.restore(record) == before
    assert kept()


@pytest.mark.parametrize("wal", [False, True])
def test_a_restore_cut_off_at_any_write_can_be_run_again(tmp_path, wal):
    for number in itertools.count(1):
        base = tmp_path / str(number)
        base.mkdir()
        home, root = _home(base), base / "root"
        if wal:
            _wal(home)
        AccountsThreadMove.prepare_root(home, root, "7")
        before, rows = AccountsThreadMove.manifest(home), AccountsThreadMove._parts(home)
        record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL, THEIR_OLDER], base / "bk")
        with _cut_at(number) as cut, contextlib.suppress(_Cut):
            AccountsThreadMove.restore(record)
        if cut:
            assert AccountsThreadMove.restore(record) == before, number
        assert AccountsThreadMove.manifest(home) == before, number
        assert AccountsThreadMove._parts(home) == rows, number
        assert AccountsThreadMove.manifest(root)["threads"] == [], number
        if not cut:
            break
    assert number > 10


def _half_removed(base, threads, *, wal):
    """A killed move: the thread list lost every thread, the other databases and files none."""
    home, root, manifest = _home(base), base / "root", base / "move.json"
    if wal:
        _wal(home)
    AccountsThreadMove.prepare_root(home, root, "7")
    before = AccountsThreadMove.manifest(home)

    def die(top, items):
        AccountsThreadMove._remove_from(top / "state_5.sqlite", list(items))
        raise _Cut

    with (
        patch.object(AccountsThreadMove, "_remove", side_effect=die),
        patch.object(AccountsThreadMove, "_restore_locked", side_effect=_Cut),
        pytest.raises(_Cut),
    ):
        AccountsThreadMove.move(
            home,
            root,
            threads,
            base / "bk",
            copied=lambda record: AccountsThreadMove.write_manifest(manifest, record),
        )
    return home, root, manifest, before


@pytest.mark.parametrize("wal", [False, True])
@pytest.mark.parametrize("turned", [False, True])
def test_a_second_run_cut_off_at_any_write_can_be_undone(tmp_path, wal, turned):
    threads = [THEIR_SIGNAL, THEIR_OLDER]
    for number in itertools.count(1):
        base = tmp_path / str(number)
        base.mkdir()
        home, root, manifest, before = _half_removed(base, threads, wal=wal)
        # The person's current conversation, which comes first, may be another one by now.
        take = threads[::-1] if turned else threads
        assert AccountsThreadMove.plan(home, root, take, [])["finish"] == take
        with _cut_at(number) as cut, contextlib.suppress(_Cut):
            AccountsThreadMove.finish(home, root, take)
        record = json.loads(manifest.read_text(encoding="utf-8"))
        assert AccountsThreadMove.restore(record, manifest) == before, number
        assert AccountsThreadMove.manifest(root)["threads"] == [], number
        if not cut:
            break
    assert number > 10


def _edit_hidden_rowid(top, thread):
    with contextlib.closing(sqlite3.connect(top / "state_5.sqlite")) as db, db:
        db.execute("UPDATE threads SET rowid=1000 WHERE id=?", (thread,))


def _edit_vacuum_mode(top, _thread):
    with contextlib.closing(sqlite3.connect(top / "state_5.sqlite", isolation_level=None)) as db:
        db.execute("PRAGMA auto_vacuum=FULL")
        db.execute("VACUUM")


def _edit_journal_mode(top, _thread):
    with contextlib.closing(sqlite3.connect(top / "state_5.sqlite")) as db:
        assert db.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)


def _edit_pages(top, _thread):
    _db(top / "state_5.sqlite", "VACUUM;")


@pytest.mark.parametrize(
    "edit",
    [
        _edit_title,
        _edit_index,
        _edit_schema,
        _edit_type,
        _edit_version,
        _edit_hidden_rowid,
        _edit_vacuum_mode,
        _edit_journal_mode,
        _edit_pages,
    ],
)
def test_a_second_run_is_not_undone_over_later_work(tmp_path, edit):
    threads = [THEIR_SIGNAL, THEIR_OLDER]
    home, root, manifest, _ = _half_removed(tmp_path, threads, wal=False)
    AccountsThreadMove.finish(home, root, threads)
    edit(home, OWNER_SIGNAL)
    kept = AccountsThreadMove._restore_state(home, root)
    record = json.loads(manifest.read_text(encoding="utf-8"))
    with pytest.raises(AccountsError, match="was used since the move"):
        AccountsThreadMove.restore(record, manifest)
    assert AccountsThreadMove._restore_state(home, root) == kept


def _store_bytes(*tops):
    """Every database of the homes and all that SQLite keeps beside them, byte for byte."""
    return {path: path.read_bytes() for top in tops for path in top.glob("*.sqlite*")}


def _dies_after(path, script, *args):
    """Runs SQL in a process that is killed with the database open."""
    code = "import os, sqlite3, sys\ndb = sqlite3.connect(sys.argv[1])\n" + script + "os._exit(9)\n"
    killed = subprocess.run([sys.executable, "-c", code, str(path), *args], timeout=30, check=False)
    assert killed.returncode == 9


LATER_EDIT = """
db.execute("UPDATE threads SET title='later edit' WHERE id=?", sys.argv[2:])
db.commit()
"""
# More than the cache holds, so that the database is half written and its journal is needed.
HALF_WRITTEN = """
db.execute("PRAGMA cache_size=3")
db.execute("BEGIN")
db.execute("CREATE TABLE half AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n"
           " WHERE i<80) SELECT zeroblob(8192) FROM n")
"""


@pytest.mark.parametrize("stage", ["finished", "stopped removal", "stopped restore"])
def test_a_refused_restore_keeps_a_later_edit_that_is_still_in_the_wal(tmp_path, stage):
    home, root, manifest = _home(tmp_path), tmp_path / "root", tmp_path / "move.json"
    _wal(home)
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    if stage == "stopped removal":
        record = {k: v for k, v in record.items() if k not in ("after", "afterContent")}
        files = AccountsThreadMove._file_digests(root)
        record["rootContent"] = {"rows": AccountsThreadMove._content(root), "files": files}
    AccountsThreadMove.write_manifest(manifest, record)
    refusal = "was used since the move"
    if stage == "stopped restore":
        refusal = "changed since the restore checkpoint"
        with (
            patch.object(AccountsThreadMove, "_publish_restore", side_effect=_Cut),
            pytest.raises(_Cut),
        ):
            AccountsThreadMove.restore(record, manifest)
    path = home / "state_5.sqlite"
    _dies_after(path, LATER_EDIT, OWNER_SIGNAL)
    assert Path(f"{path}-wal").stat().st_size
    kept = _store_bytes(home, root)
    with pytest.raises(AccountsError, match=refusal):
        AccountsThreadMove.restore(record, manifest)
    assert _store_bytes(home, root) == kept
    assert AccountsThreadMove._row(home, OWNER_SIGNAL)["title"] == "later edit"
    assert AccountsThreadMove._row(root, THEIR_SIGNAL)
    assert not AccountsThreadMove._row(home, THEIR_SIGNAL)


@pytest.mark.parametrize("side", ["home", "root"])
def test_a_refused_restore_leaves_a_half_written_database_and_its_journal(tmp_path, side):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    top = home if side == "home" else root
    _edit_title(top, OWNER_SIGNAL if side == "home" else THEIR_SIGNAL)
    whole = (top / "state_5.sqlite").read_bytes()
    _dies_after(top / "state_5.sqlite", HALF_WRITTEN)
    assert (top / "state_5.sqlite").read_bytes() != whole
    kept = _store_bytes(home, root)
    assert top / "state_5.sqlite-journal" in kept
    with pytest.raises(AccountsError, match="was used since the move"):
        AccountsThreadMove.restore(record)
    assert _store_bytes(home, root) == kept


@pytest.mark.parametrize("side", ["home", "root"])
def test_a_restore_takes_back_a_half_written_transaction(tmp_path, side):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    empty = AccountsThreadMove.manifest(root)
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    path = (home if side == "home" else root) / "state_5.sqlite"
    whole = path.read_bytes()
    _dies_after(path, HALF_WRITTEN)
    assert path.read_bytes() != whole
    assert AccountsThreadMove.restore(record) == record["before"]["home"]
    assert AccountsThreadMove.manifest(root)["threads"] == empty["threads"]
    with contextlib.closing(sqlite3.connect(root / "state_5.sqlite")) as db:
        assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        assert not db.execute("SELECT 1 FROM sqlite_master WHERE name='half'").fetchone()


def test_a_killed_removal_that_is_still_in_the_wal_can_be_undone(tmp_path):
    threads = [THEIR_SIGNAL, THEIR_OLDER]
    home, root, manifest, before = _half_removed(tmp_path, threads, wal=True)
    path = home / "logs_2.sqlite"
    _dies_after(
        path,
        "db.execute('DELETE FROM logs WHERE thread_id=?', sys.argv[2:])\ndb.commit()\n",
        THEIR_SIGNAL,
    )
    assert Path(f"{path}-wal").stat().st_size
    record = json.loads(manifest.read_text(encoding="utf-8"))
    assert AccountsThreadMove.restore(record, manifest) == before
    assert AccountsThreadMove.manifest(root)["threads"] == []


def test_a_restore_stops_when_a_database_changes_while_it_is_checked(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    stage = AccountsThreadMove._stage_restore

    def used_meanwhile(*args):
        final = stage(*args)
        _edit_title(home, OWNER_SIGNAL)
        return final

    with (
        patch.object(AccountsThreadMove, "_stage_restore", side_effect=used_meanwhile),
        pytest.raises(AccountsError, match="changed while it was checked"),
    ):
        AccountsThreadMove.restore(record)
    assert AccountsThreadMove._row(home, OWNER_SIGNAL)["title"] == "later edit"
    assert not (tmp_path / "bk/restore-started").exists()


def test_a_refused_restore_keeps_a_wal_written_after_staging(tmp_path):
    home, root = _home(tmp_path), tmp_path / "root"
    _wal(home)
    AccountsThreadMove.prepare_root(home, root, "7")
    record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    stage = AccountsThreadMove._stage_restore
    path = home / "state_5.sqlite"
    wal = Path(f"{path}-wal")
    kept = {}

    def write_after_staging(*args):
        final = stage(*args)
        database_before = path.read_bytes()
        _dies_after(path, LATER_EDIT, OWNER_SIGNAL)
        assert wal.stat().st_size > 0
        assert path.read_bytes() == database_before
        kept.update(_store_bytes(home, root))
        return final

    with (
        patch.object(AccountsThreadMove, "_stage_restore", side_effect=write_after_staging),
        pytest.raises(AccountsError, match="changed while it was checked"),
    ):
        AccountsThreadMove.restore(record)
    assert _store_bytes(home, root) == kept
    assert not (tmp_path / "bk/restore-started").exists()


def _link_out(top, name, outside):
    """Puts the named file of a home elsewhere, with a link in its place."""
    outside.mkdir()
    (top / name).rename(outside / name)
    (top / name).symlink_to(outside / name)
    return outside / name


@pytest.mark.skipif(os.name == "nt", reason="making a link needs a privilege on Windows")
@pytest.mark.parametrize("name", ["state_5.sqlite", "history.jsonl"])
@pytest.mark.parametrize("side", ["home", "root"])
def test_a_restore_keeps_a_linked_file_and_what_was_written_through_it(tmp_path, side, name):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    AccountsThreadMove.move(home, root, [THEIR_OLDER], tmp_path / "bk0")
    top = home if side == "home" else root
    outside = _link_out(top, name, tmp_path / "outside")
    # An earlier release moved threads of a home with such a link.
    with patch.object(AccountsThreadMove, "_refuse_links", create=True):
        record = AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    if not (top / name).is_symlink():  # that move put a file of its own there
        (top / name).replace(outside)
        (top / name).symlink_to(outside)
        record["afterContent"] = AccountsThreadMove._restore_state(home, root)
    edit = _edit_title if name == "state_5.sqlite" else _edit_index
    edit(top, OWNER_SIGNAL if side == "home" else THEIR_OLDER)
    target, kept = (top / name).readlink(), outside.read_bytes()
    state = AccountsThreadMove._restore_state(home, root)
    with pytest.raises(AccountsError, match="is a link"):
        AccountsThreadMove.restore(record)
    assert (top / name).is_symlink() and (top / name).readlink() == target
    assert outside.read_bytes() == kept
    assert AccountsThreadMove._restore_state(home, root) == state
    assert not (tmp_path / "bk/restore-started").exists()


@pytest.mark.skipif(os.name == "nt", reason="making a link needs a privilege on Windows")
@pytest.mark.parametrize("name", ["state_5.sqlite", "history.jsonl"])
@pytest.mark.parametrize("side", ["home", "root"])
def test_a_move_with_a_linked_file_is_refused_before_anything_is_written(tmp_path, side, name):
    home, root = _home(tmp_path), tmp_path / "root"
    AccountsThreadMove.prepare_root(home, root, "7")
    AccountsThreadMove.move(home, root, [THEIR_OLDER], tmp_path / "bk0")
    _link_out(home if side == "home" else root, name, tmp_path / "outside")
    state = AccountsThreadMove._restore_state(home, root)
    with pytest.raises(AccountsError, match="is a link"):
        AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk")
    assert AccountsThreadMove._restore_state(home, root) == state
    assert not (tmp_path / "bk").exists()


@pytest.mark.skipif(os.name == "nt", reason="the long names need long paths on Windows")
@pytest.mark.parametrize("stopped", ["", "rollback", "restore"])
def test_a_large_history_can_be_put_back(tmp_path, stopped):
    home, root, manifest = _home(tmp_path), tmp_path / "root", tmp_path / "move.json"
    folder = home.joinpath("ask", "chat-" + "0" * 16, "a" * 200, "b" * 200)
    folder.mkdir(parents=True)
    for number in range(6500):  # long names, so that fewer files pass the limit
        (folder / f"{number:04d}{'c' * 196}").touch()
    AccountsThreadMove.prepare_root(home, root, "7")
    before = AccountsThreadMove.manifest(home)

    def keep(record):
        AccountsThreadMove.write_manifest(manifest, record)

    replace, sizes = Path.replace, []

    def publish(source, target):  # the first live file goes in after the checkpoint is written
        if target == home / "history.jsonl" and (tmp_path / "bk/restore-started").exists():
            sizes.append((tmp_path / "bk/restore-started").stat().st_size)
            if stopped and len(sizes) == 1:
                raise _Cut
        return replace(source, target)

    failed = AccountsError("boom")
    with patch.object(Path, "replace", publish):
        if stopped == "restore":
            AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk", copied=keep)
            with pytest.raises(_Cut):
                AccountsThreadMove.restore(json.loads(manifest.read_text(encoding="utf-8")))
        else:
            with (
                patch.object(AccountsThreadMove, "_verify_after", side_effect=failed),
                pytest.raises(_Cut if stopped else AccountsError) as error,
            ):
                AccountsThreadMove.move(home, root, [THEIR_SIGNAL], tmp_path / "bk", copied=keep)
            assert stopped or "the owner's home was restored" in str(error.value)
        if stopped:
            record = json.loads(manifest.read_text(encoding="utf-8"))
            assert AccountsThreadMove.restore(record, manifest) == before
    assert sizes and min(sizes) > STATE_LIMIT
    assert AccountsThreadMove.manifest(home) == before
    assert AccountsThreadMove.manifest(root)["threads"] == []
