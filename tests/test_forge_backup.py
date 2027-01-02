"""The forge's backups off the happy path.

What a paired node sends is checked before it is kept, a set that does not restore never replaces
the data, and sending is mocked (no ssh, no tar).
"""

import argparse
import gzip
import io
import json
import os
import re
import shutil
import sqlite3
import subprocess
import tarfile
import time
import uuid
import zlib
from pathlib import Path
from types import SimpleNamespace

import pytest
from conftest import THROWAWAY_FORGE_ID
from test_forge import FORGE_SQL, make_set, repositories  # noqa: F401  (a fixture)

from dreamference.admin.runner import AdminRunner
from dreamference.forge import (
    ForgeAccounts,
    ForgeAppIni,
    ForgeBackup,
    ForgeContainer,
    ForgeMove,
    ForgeRepositories,
    ForgeService,
    ForgeSettings,
)
from dreamference.forge.forge_app_ini import DATABASE_RELATIVE
from dreamference.forge.forge_command import ForgeCommand
from dreamference.forge.forge_settings import OWNER, ROLE_MIRROR, ROLE_RECORD
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_primary_only import NodePrimaryOnly

NAME = "forge-20151027-063000"


def tar_stream(members: dict[str, bytes]) -> io.BytesIO:
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as archive:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    stream.seek(0)
    return stream


# -- receiving a set from a paired node ------------------------------------------------------------


def test_a_stream_without_a_manifest_is_refused_and_leaves_nothing(capsys):
    assert ForgeBackup.receive(NAME, tar_stream({f"{NAME}/dump.tar.gz": b"x"})) == 2
    assert "no backup set" in capsys.readouterr().out
    assert list(ForgeBackup.received_dir().iterdir()) == []


def test_a_stream_that_is_not_a_tar_is_refused(capsys):
    assert ForgeBackup.receive(NAME, io.BytesIO(b"not a tar stream at all" * 40)) == 2
    assert "refused" in capsys.readouterr().out
    assert list(ForgeBackup.received_dir().iterdir()) == []


def test_a_stream_reaching_outside_the_received_folder_is_refused(tmp_path):
    outside = ForgeBackup.received_dir().parent / "escaped"
    stream = tar_stream(
        {f"{NAME}/manifest.json": b"{}", f"{NAME}/../../escaped": b"x", "/tmp/abs-escape": b"x"}
    )
    assert ForgeBackup.receive(NAME, stream) == 2
    assert not outside.exists()
    assert list(ForgeBackup.received_dir().iterdir()) == []


def test_receiving_a_set_again_replaces_the_copy_held(tmp_path, repositories):  # noqa: F811
    source = tmp_path / "out" / NAME
    make_set(source, repositories)
    for marker in (b"first", b"second"):
        (source / "note").write_bytes(marker)
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode="w") as archive:
            archive.add(source, arcname=NAME)
        stream.seek(0)
        assert ForgeBackup.receive(NAME, stream) == 0
    assert (ForgeBackup.received_dir() / NAME / "note").read_bytes() == b"second"


# -- checking and installing a set -----------------------------------------------------------------


def test_check_without_a_set_says_so(capsys):
    assert ForgeBackup.check() == 1
    assert "no backup set" in capsys.readouterr().out


def test_forge_restore_requires_check_true_at_the_command_boundary(repositories):  # noqa: F811
    make_set(ForgeBackup.local_dir() / NAME, repositories)
    checked = AdminRunner.run(
        {"action": "forge.restore", "inputs": {"check": True}}, platform="linux", airgapped=False
    )
    assert checked["ok"] and "repositories match" in str(checked), checked

    restore = AdminRunner.run(
        {"action": "forge.restore", "inputs": {"check": False}}, platform="linux", airgapped=False
    )
    assert not restore["ok"], f"Restore-only request reported success: {restore}"
    assert "--check" in str(restore) or "check=true" in str(restore), restore


def test_disk_pruning_preserves_latest_backup_and_active_dump(
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    from dreamference.forge.forge_service import ForgeService
    from dreamference.forge.forge_storage import ForgeStorage

    folder = ForgeBackup.local_dir() / NAME
    make_set(folder, repositories)
    assert ForgeBackup.check(folder) == 0
    capsys.readouterr()

    staging = ForgeSettings.data_dir() / "dumps" / "forge-20151028-063000.tar.gz"
    staging.parent.mkdir(parents=True)
    monkeypatch.setattr(ForgeStorage, "free_gb", lambda: 0.0)
    monkeypatch.setattr(ForgeStorage, "night_running", lambda: False)
    with staging.open("wb") as dump:
        dump.write(b"dump in progress")
        dump.flush()
        ForgeService.housekeeping()
        dump_survived = staging.is_file()
    lines = capsys.readouterr().out
    assert "below the floor" in lines, lines
    check_exit = ForgeBackup.check(folder)
    check_log = capsys.readouterr().out
    assert check_exit == 0 and dump_survived, (
        f"Backup check exit={check_exit}, active dump present={dump_survived}: {check_log}"
    )


def test_a_staged_dump_nobody_writes_any_more_is_still_pruned():
    from dreamference.forge.forge_storage import ForgeStorage

    staging = ForgeSettings.data_dir() / "dumps"
    staging.mkdir(parents=True)
    broken, active = staging / "broken.tar.gz", staging / "active.tar.gz"
    broken.write_bytes(b"x")
    active.write_bytes(b"x")
    os.utime(broken, (1_000_000, 1_000_000))
    assert broken in ForgeStorage.candidates() and active not in ForgeStorage.candidates()


@pytest.mark.parametrize("manifest", ["[]", '{"set": "x"}', '{"refs": ["owner/demo"]}'])
def test_a_set_whose_manifest_lists_no_refs_does_not_restore(
    tmp_path,
    repositories,  # noqa: F811
    manifest,
    capsys,
):
    folder = tmp_path / "sets" / NAME
    make_set(folder, repositories)
    (folder / "manifest.json").write_text(manifest, encoding="utf-8")
    assert ForgeBackup.check(folder) == 1
    assert "does not restore" in capsys.readouterr().out
    assert ForgeBackup.install_data(folder) == (None, None)


def test_a_dump_without_a_database_does_not_restore(tmp_path, capsys):
    folder = tmp_path / "sets" / NAME
    folder.mkdir(parents=True)
    dump = io.BytesIO()
    with tarfile.open(fileobj=dump, mode="w:gz") as archive:
        info = tarfile.TarInfo("app.ini")
        archive.addfile(info, io.BytesIO(b""))
    (folder / "dump.tar.gz").write_bytes(dump.getvalue())
    (folder / "manifest.json").write_text('{"refs": {}}', encoding="utf-8")
    (folder / "secrets.json").write_text("{}", encoding="utf-8")
    assert ForgeBackup.check(folder) == 1
    assert "holds no database" in capsys.readouterr().out


def _damage_dump(dump: Path, damage: str) -> None:
    """Break `dump` in the body of its last member, past the headers `tarfile.open` reads."""
    plain = io.BytesIO()
    with (
        tarfile.open(dump, "r:gz") as source,
        tarfile.open(fileobj=plain, mode="w") as archive,
    ):
        for member in source.getmembers():
            archive.addfile(member, source.extractfile(member) if member.isfile() else None)
        info = tarfile.TarInfo("data/blob")
        info.size = 1 << 16
        archive.addfile(info, io.BytesIO(os.urandom(info.size)))
        end = archive.offset
    body = plain.getvalue()[: end - (1 << 15)]
    if damage == "truncated":
        dump.write_bytes(gzip.compress(body)[: -(1 << 10)])
        return
    deflate = zlib.compressobj(wbits=31)
    whole = deflate.compress(body) + deflate.flush(zlib.Z_SYNC_FLUSH)
    # 0x07 opens a deflate block of the reserved type.
    dump.write_bytes(whole + b"\x07" * 16)


@pytest.mark.parametrize("damage", ["truncated", "corrupt"])
def test_a_truncated_gzip_dump_returns_clean_failure_and_restarts_the_forge(
    damage,
    tmp_path,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    calls = []
    monkeypatch.setattr(
        ForgeService,
        "systemctl",
        classmethod(lambda cls, *a: calls.append(a) or subprocess.CompletedProcess(a, 0, "", "")),
    )
    monkeypatch.setattr(ForgeContainer, "stopped", classmethod(lambda cls: True))
    NodeIdentity.ensure()
    ForgeSettings.update_state(role=ROLE_MIRROR)
    data = ForgeSettings.data_dir()
    data.mkdir(parents=True)
    (data / "keep").write_text("current", encoding="utf-8")
    folder = tmp_path / "sets" / NAME
    make_set(folder, repositories)
    _damage_dump(folder / "dump.tar.gz", damage)

    def leftovers() -> list[str]:
        return [p.name for p in data.parent.iterdir() if p.name.startswith("data.")]

    assert ForgeBackup.check(folder) == 1
    assert "does not restore" in capsys.readouterr().out
    assert ForgeBackup.install_data(folder) == (None, None)
    assert leftovers() == []
    result = ForgeMove.restore_here(folder, None)
    assert result == {"ok": False, "error": "the set did not restore"}
    assert calls[-1][0] == "start" and ForgeSettings.role() == ROLE_MIRROR
    assert (data / "keep").read_text(encoding="utf-8") == "current"
    assert leftovers() == []


def _live_database() -> Path:
    """The forge's database as Forgejo keeps it: in WAL mode, with its `user` table."""
    source = ForgeSettings.data_dir() / DATABASE_RELATIVE
    source.parent.mkdir(parents=True, exist_ok=True)
    live = sqlite3.connect(source)
    live.execute("PRAGMA journal_mode = WAL")
    live.executescript(FORGE_SQL.decode().replace("unistr('own\\0065r')", "'live'"))
    live.commit()
    live.close()
    return source


@pytest.mark.parametrize("damage", ["empty", "garbage", "cut", "no user table"])
def test_a_set_with_a_damaged_forgejo_db_does_not_restore(
    damage,
    tmp_path,
    repositories,  # noqa: F811
    capsys,
):
    folder = tmp_path / "sets" / NAME
    make_set(folder, repositories)
    database = folder / "forgejo.db"
    if damage == "no user table":
        with sqlite3.connect(database) as other:
            other.execute("CREATE TABLE other (id INTEGER)")
        other.close()
    else:
        assert ForgeBackup.snapshot_database(_live_database(), database)
        whole = database.read_bytes()
        database.write_bytes(
            {"empty": b"", "garbage": b"x" * len(whole), "cut": whole[: len(whole) // 2]}[damage]
        )
    data = ForgeSettings.data_dir()
    data.mkdir(parents=True, exist_ok=True)
    (data / "keep").write_text("current", encoding="utf-8")
    assert ForgeBackup.check(folder) == 1
    assert "forgejo.db is damaged" in capsys.readouterr().out
    assert ForgeBackup.install_data(folder) == (None, None)
    assert (data / "keep").read_text(encoding="utf-8") == "current"


def test_a_set_with_a_sound_forgejo_db_restores_it_and_leaves_the_set_alone(
    tmp_path,
    repositories,  # noqa: F811
):
    folder = tmp_path / "sets" / NAME
    make_set(folder, repositories)
    assert ForgeBackup.snapshot_database(_live_database(), folder / "forgejo.db")
    held = sorted(item.name for item in folder.iterdir())
    folder.chmod(0o500)  # as on a backup disk mounted read-only
    try:
        assert ForgeBackup.check(folder) == 0
        ForgeBackup.unpack(folder, tmp_path / "built")
        assert sorted(item.name for item in folder.iterdir()) == held
    finally:
        folder.chmod(0o700)
    restored = sqlite3.connect(tmp_path / "built" / DATABASE_RELATIVE)
    assert restored.execute("SELECT name FROM user").fetchall() == [("live",)]
    restored.close()


@pytest.mark.parametrize("with_snapshot", [False, True])
def test_restore_refuses_database_repositories_missing_from_the_dump(
    tmp_path,
    repositories,  # noqa: F811
    with_snapshot,
    capsys,
):
    folder = tmp_path / "sets" / NAME
    new_repo = "INSERT INTO repository (owner_id, lower_name) VALUES (1, 'new');"
    if with_snapshot:
        make_set(folder, repositories)
        source = _live_database()
        with sqlite3.connect(source) as live:
            live.execute(new_repo)
        live.close()
        assert ForgeBackup.snapshot_database(source, folder / "forgejo.db")
    else:
        make_set(folder, repositories, sql=FORGE_SQL + new_repo.encode())
    data = ForgeSettings.data_dir()
    data.mkdir(parents=True, exist_ok=True)
    (data / "keep").touch()

    assert ForgeBackup.check(folder) == 1
    assert "owner/new" in capsys.readouterr().out
    assert ForgeBackup.install_data(folder) == (None, None)
    assert (data / "keep").is_file()


@pytest.mark.skipif(os.name == "nt", reason="Windows cannot flush a file opened for reading")
def test_a_set_is_on_the_disk_before_its_manifest_makes_it_whole(
    repositories,  # noqa: F811
    monkeypatch,
):
    NodeIdentity.ensure()
    _live_database()
    shutil.copytree(repositories, ForgeSettings.data_dir() / "git" / "repositories")
    folder = ForgeBackup.local_dir() / NAME
    produced = ForgeSettings.data_dir() / "dumps" / "dump.tar.gz"
    _fake_dump(repositories, True).__func__(ForgeContainer, [str(produced)])
    flushed: set[int] = set()
    missing: list[set[str]] = []
    fsync, replace = os.fsync, Path.replace

    def flush(descriptor):
        fsync(descriptor)
        flushed.add(os.fstat(descriptor).st_ino)

    def rename(self, target):
        if Path(target) == folder / "manifest.json":
            files = [item for item in folder.rglob("*") if item.is_file()]
            assert len(files) == 5, files
            missing.append({item.name for item in files if item.stat().st_ino not in flushed})
        return replace(self, target)

    monkeypatch.setattr(os, "fsync", flush)
    monkeypatch.setattr(Path, "replace", rename)
    ForgeBackup._fill_set(folder, produced, ForgeBackup.repository_refs(repositories))
    assert ForgeBackup.is_complete(folder)
    assert missing == [set()]


def test_a_set_that_does_not_restore_leaves_the_current_data_in_place(tmp_path, capsys):
    data = ForgeSettings.data_dir()
    (data / "git").mkdir(parents=True)
    (data / "git" / "keep").write_text("current", encoding="utf-8")
    folder = tmp_path / "sets" / NAME
    folder.mkdir(parents=True)
    (folder / "manifest.json").write_text('{"refs": {}}', encoding="utf-8")
    (folder / "dump.tar.gz").write_bytes(b"not gzip")
    assert ForgeBackup.install_data(folder) == (None, None)
    assert (data / "git" / "keep").read_text(encoding="utf-8") == "current"
    assert [p.name for p in data.parent.iterdir() if p.name.startswith("data.")] == []


def test_installing_a_set_moves_the_current_data_aside(tmp_path, repositories, monkeypatch):  # noqa: F811
    monkeypatch.setattr(ForgeBackup, "host_name", classmethod(lambda cls: "node-b"))
    data = ForgeSettings.data_dir()
    data.mkdir(parents=True)
    (data / "old").write_text("before", encoding="utf-8")
    folder = tmp_path / "sets" / NAME
    manifest = make_set(folder, repositories)
    installed, aside = ForgeBackup.install_data(folder)
    assert installed == manifest and aside == _aside(data)
    assert (aside / "old").read_text(encoding="utf-8") == "before"
    assert (data / "git" / "repositories" / "owner" / "demo.git").is_dir()
    assert (
        ForgeSettings.secret_path("owner-password").read_text(encoding="utf-8").strip() == "p" * 24
    )


def _aside(data: Path) -> Path:
    return next(p for p in data.parent.iterdir() if p.name.startswith("data.before-"))


def test_a_database_that_cannot_be_read_is_not_copied(tmp_path):
    target = tmp_path / "copy.db"
    assert ForgeBackup.snapshot_database(tmp_path / "missing.db", target) is False
    assert not target.exists()


def test_a_live_database_is_copied_as_a_snapshot(tmp_path):
    source = tmp_path / "live.db"
    with sqlite3.connect(source) as live:
        live.execute("create table t (x)")
        live.execute("insert into t values (7)")
    target = tmp_path / "copy.db"
    assert ForgeBackup.snapshot_database(source, target) is True
    assert sqlite3.connect(target).execute("select x from t").fetchone() == (7,)


def test_an_unreadable_status_reads_as_none():
    assert ForgeBackup.status() is None
    ForgeSettings.write_secret("backup-status.json", "{not json")
    assert ForgeBackup.status() is None


# -- sending a set ---------------------------------------------------------------------------------


class FakePacker:
    def __init__(self, argv, stdout=None):
        self.argv, self.stdout, self.returncode = argv, io.BytesIO(b"tar"), 0

    def wait(self):
        return self.returncode


def test_sending_to_a_node_without_an_address_starts_nothing(tmp_path, monkeypatch, capsys):
    def no_address(record, request):
        raise LookupError("node-b has no address")

    monkeypatch.setattr(NodePairing, "ssh_command", classmethod(lambda cls, r, q: no_address(r, q)))
    started = []
    monkeypatch.setattr(subprocess, "Popen", lambda *a, **k: started.append(a))
    assert ForgeBackup.send(tmp_path / NAME, {"name": "node-b"}) is False
    assert started == [] and "no address" in capsys.readouterr().out


def test_a_node_that_does_not_store_the_set_is_reported(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(
        NodePairing, "ssh_command", classmethod(lambda cls, r, q: ["ssh", "node-b", q])
    )
    monkeypatch.setattr(subprocess, "Popen", FakePacker)
    commands = []

    def refused(command, **kwargs):
        commands.append(command)
        return subprocess.CompletedProcess(command, 2, "", "refused: no backup set\n")

    monkeypatch.setattr(subprocess, "run", refused)
    assert ForgeBackup.send(tmp_path / NAME, {"name": "node-b"}) is False
    assert commands == [["ssh", "node-b", f"forge-backup-receive {NAME}"]]
    assert "node-b did not store the backup: refused" in capsys.readouterr().out


def test_a_node_that_does_not_answer_in_time_is_reported(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(
        NodePairing, "ssh_command", classmethod(lambda cls, r, q: ["ssh", "node-b", q])
    )
    monkeypatch.setattr(subprocess, "Popen", FakePacker)

    def hung(command, **kwargs):
        raise subprocess.TimeoutExpired(command, kwargs["timeout"])

    monkeypatch.setattr(subprocess, "run", hung)
    assert ForgeBackup.send(tmp_path / NAME, {"name": "node-b"}) is False
    assert "node-b did not store the backup in time" in capsys.readouterr().out


@pytest.mark.parametrize(
    ("role", "primary", "message"),
    [
        (None, None, "Only the forge of record can take a backup"),
        (ROLE_MIRROR, None, "Only the forge of record can take a backup"),
        (ROLE_RECORD, "paired-primary", "only on the primary"),
    ],
)
def test_manual_backup_fails_loudly_when_node_is_not_active_record(
    monkeypatch, capsys, role, primary, message
):
    ForgeSettings.update_state(role=role)
    monkeypatch.setattr(NodePrimaryOnly, "primary", classmethod(lambda cls: primary))
    parser = argparse.ArgumentParser()
    ForgeCommand.add_parser(parser.add_subparsers())
    args = parser.parse_args(["forge", "backup"])

    assert ForgeCommand.dispatch(args) == 1
    assert message in capsys.readouterr().out
    assert not list(ForgeBackup.local_dir().glob("forge-*"))


def test_a_mirror_node_takes_no_scheduled_backup(monkeypatch, capsys):
    ForgeSettings.update_state(role=ROLE_MIRROR)
    monkeypatch.setattr(ForgeBackup, "take", classmethod(lambda cls: pytest.fail("took a set")))
    unit = ForgeService.units()["ragon-forge-backup.service"]
    command = next(line for line in unit.splitlines() if line.startswith("ExecStart="))
    parser = argparse.ArgumentParser()
    ForgeCommand.add_parser(parser.add_subparsers())
    args = parser.parse_args(["forge", *command.split(" forge ", 1)[1].split()])
    assert ForgeCommand.dispatch(args) == 0
    assert capsys.readouterr().out == ""


def test_a_push_during_the_dump_makes_no_set(monkeypatch, capsys):
    dumps = ForgeSettings.data_dir() / "dumps"

    def dump(cls, arguments, timeout=0):
        (dumps / Path(arguments[-1]).name).write_bytes(b"dump")
        return subprocess.CompletedProcess(arguments, 0, "", "")

    # The repositories' refs before the dump and after it: a push landed in between.
    seen = iter([{"o/r": {"refs/heads/main": "a" * 40}}, {"o/r": {"refs/heads/main": "b" * 40}}])
    monkeypatch.setattr(ForgeContainer, "forgejo", classmethod(dump))
    monkeypatch.setattr(ForgeBackup, "repository_refs", classmethod(lambda cls, root: next(seen)))
    assert ForgeBackup.take() is None, "a set whose manifest is not its dump's was kept"
    assert "push" in capsys.readouterr().out
    assert list(dumps.iterdir()) == []
    assert not ForgeBackup.local_dir().exists() or list(ForgeBackup.local_dir().iterdir()) == []


def test_a_failed_dump_is_recorded(monkeypatch):
    ForgeSettings.update_state(role=ROLE_RECORD)
    monkeypatch.setattr(ForgeBackup, "take", classmethod(lambda cls: None))
    assert ForgeBackup.run() == 1
    assert ForgeBackup.status()["error"] == "the dump failed"


def test_nightly_backup_reaches_one_node_and_restores_there(tmp_path, monkeypatch):
    from dreamference.forge.forge_serve import ForgeServe

    primary, receiver, other = (tmp_path / name for name in ("primary", "receiver", "other"))
    monkeypatch.setenv("HOME", str(primary))
    NodeIdentity.ensure()
    ForgeSettings.update_state(role=ROLE_RECORD)
    repos_root, sha = _build_repositories(tmp_path)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True))
    nodes = [{"node": name, "name": name} for name in ("receiver", "other")]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: nodes))
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(lambda cls, record, operation: ["test-transport", record["node"], operation]),
    )

    actual_run = subprocess.run
    attempts = []

    def transport(command, *args, **kwargs):
        if command[0] != "test-transport":
            return actual_run(command, *args, **kwargs)
        _, target, operation = command
        attempts.append(target)
        verb, name = operation.split()
        with monkeypatch.context() as remote:
            remote.setenv("HOME", str(tmp_path / target))
            remote.setattr("sys.stdin", SimpleNamespace(buffer=kwargs["stdin"]))
            code = ForgeServe.serve(verb, [name])
        return subprocess.CompletedProcess(command, code, "", "")

    monkeypatch.setattr(subprocess, "run", transport)
    assert ForgeBackup.run() == 0
    assert attempts == ["receiver"]
    assert ForgeBackup.status()["sent_to"] == ["receiver"]
    assert not other.exists()

    monkeypatch.setenv("HOME", str(receiver))
    assert ForgeSettings.role() is None
    assert ForgeBackup.check() == 0
    restored = tmp_path / "restored"
    ForgeBackup.unpack(ForgeBackup.latest(), restored)
    heads = ForgeBackup.repository_refs(restored / "git" / "repositories")
    assert heads is not None and heads["owner/demo"]["refs/heads/main"] == sha

    monkeypatch.setenv("HOME", str(primary))
    nodes.pop(0)
    assert ForgeBackup.run() == 0
    assert attempts == ["receiver", "other"], "a node that left the fleet is replaced"
    assert ForgeBackup.status()["sent_to"] == ["other"]


def test_single_node_folder_backup_warns_about_the_same_disk(tmp_path, monkeypatch, capsys):
    import argparse

    from dreamference.admin.runner import AdminRunner
    from dreamference.forge.forge_command import ForgeCommand
    from dreamference.forge.forge_service import ForgeService

    ForgeSettings.update_state(role=ROLE_RECORD)
    NodeIdentity.ensure()
    repos_root, _ = _build_repositories(tmp_path)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True))
    backup_dir = tmp_path / "external"
    backup_dir.mkdir()
    assert any("no backup destination" in line.lower() for line in ForgeCommand.record_lines())
    assert AdminRunner._forge_backup_fields(ROLE_RECORD)["destinationWarning"] == "missing"
    parser = argparse.ArgumentParser()
    ForgeCommand.add_parser(parser.add_subparsers())
    args = parser.parse_args(["forge", "on", "--backup-dir", str(backup_dir)])
    monkeypatch.setattr(ForgeService, "on", classmethod(lambda cls: 0))
    assert ForgeCommand.dispatch(args) == 0
    assert ForgeBackup.run() == 0
    assert len(list(backup_dir.glob("forge-*"))) == 1
    assert "same disk" in capsys.readouterr().out.lower()
    assert any("same disk" in line.lower() for line in ForgeCommand.record_lines())
    fields = AdminRunner._forge_backup_fields(ROLE_RECORD)
    assert fields["destinationWarning"] == "same_disk" and fields["savedToFolder"] is True


@pytest.mark.parametrize("secrets", [None, "not json"])
def test_a_set_without_its_secrets_does_not_restore(secrets, tmp_path, repositories, capsys):  # noqa: F811
    data = ForgeSettings.data_dir()
    data.mkdir(parents=True)
    (data / "old").write_text("before", encoding="utf-8")
    folder = tmp_path / "sets" / NAME
    make_set(folder, repositories)
    if secrets is None:
        (folder / "secrets.json").unlink()
    else:
        (folder / "secrets.json").write_text(secrets, encoding="utf-8")
    # Else the push hook's denylist stays behind, and this node's old tokens face the set's forge.
    assert ForgeBackup.install_data(folder) == (None, None)
    assert (data / "old").read_text(encoding="utf-8") == "before"
    assert "secrets" in capsys.readouterr().out


# -- restoring a set's secrets [key]


def test_a_set_without_readable_secrets_writes_nothing(tmp_path):
    (tmp_path / "secrets.json").write_text("not json", encoding="utf-8")
    ForgeBackup.restore_secrets(tmp_path)
    assert not ForgeSettings.secrets_dir().exists() or not any(
        ForgeSettings.secrets_dir().iterdir()
    )
    ForgeBackup.restore_secrets(tmp_path / "missing")


def test_restored_secrets_are_written_and_empty_ones_skipped(tmp_path):
    (tmp_path / "secrets.json").write_text(
        json.dumps({"admin-token": "tok-1", "mirror-token": "", "unknown-file": "x"}),
        encoding="utf-8",
    )
    ForgeBackup.restore_secrets(tmp_path)
    folder = ForgeSettings.secrets_dir()
    assert (folder / "admin-token").read_text(encoding="utf-8").strip() == "tok-1"
    assert not (folder / "mirror-token").exists() and not (folder / "unknown-file").exists()


def test_a_restored_denylist_is_written_private_and_never_replaces_an_existing_one(
    tmp_path, monkeypatch
):
    from dreamference.forge import forge_backup

    target = tmp_path / "conf" / "denylist"
    monkeypatch.setattr(forge_backup, "DENYLIST", str(target))
    (tmp_path / "secrets.json").write_text(
        json.dumps({"anonymity-denylist": "alpha\n"}), encoding="utf-8"
    )
    ForgeBackup.restore_secrets(tmp_path)
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert target.read_text() == "alpha\n" and is_private_path(target)
    else:
        assert target.read_text() == "alpha\n" and (target.stat().st_mode & 0o777) == 0o600
    (tmp_path / "secrets.json").write_text(json.dumps({"anonymity-denylist": "beta\n"}))
    ForgeBackup.restore_secrets(tmp_path)
    assert target.read_text(encoding="utf-8") == "alpha\n", "this node's own list wins"


def test_forge_backup_take_reports_a_failed_dump_and_returns_none(monkeypatch, capsys):
    monkeypatch.setattr(ForgeBackup, "repository_refs", classmethod(lambda cls, root: {}))
    monkeypatch.setattr(
        ForgeContainer,
        "forgejo",
        classmethod(
            lambda cls, arguments, timeout=0: subprocess.CompletedProcess(
                arguments, 1, "", "no space left"
            )
        ),
    )
    assert ForgeBackup.take() is None
    assert "forgejo dump failed: no space left" in capsys.readouterr().out


@pytest.mark.parametrize("run", ["take", "check", "receive", "copy"])
def test_the_scratch_folders_of_a_killed_run_go_after_a_day(
    tmp_path,
    monkeypatch,
    run,
    repositories,  # noqa: F811
):
    monkeypatch.setattr(
        ForgeContainer,
        "forgejo",
        classmethod(lambda cls, argv, timeout=0: subprocess.CompletedProcess(argv, 1, "", "")),
    )
    share, received, chosen = (
        ForgeSettings.share_dir(),
        ForgeBackup.received_dir(),
        tmp_path / "usb",
    )
    source = tmp_path / NAME
    make_set(source, repositories)
    chosen.mkdir()
    ForgeBackup._mark_folder(chosen)
    local = [share / "forge-restore-a1", share / "forge-check-b2"]
    stale = {
        "take": local,
        "check": local,
        "receive": [*local, received / ".receiving-c3"],
        "copy": [chosen / ".forge-backup-d4"],
    }[run]
    # A swap may still need these two; the last is not a scratch folder at all.
    kept = [
        share / "data.before-20151027-063000",
        share / "data.restoring-1445927400",
        received / NAME,
    ]
    for folder in (*stale, *kept):
        folder.mkdir(parents=True)
        (folder / "part").write_text("x", encoding="utf-8")

    def go(name):
        if run == "take":
            ForgeBackup.take()
        elif run == "check":
            ForgeBackup.check(tmp_path / "no-set")
        elif run == "receive":
            ForgeBackup.receive(name, io.BytesIO(b"no tar"))
        else:
            ForgeBackup.copy_to_folder(source, chosen)
            shutil.rmtree(chosen / NAME)

    go(NAME)
    assert all(folder.is_dir() for folder in (*stale, *kept)), "a run of today may still use them"
    later = time.time() + 2 * 86400
    monkeypatch.setattr(time, "time", lambda: later)
    go(NAME)
    assert [folder.name for folder in stale if folder.exists()] == []
    assert all((folder / "part").is_file() for folder in kept)


def test_failed_forge_dump_removes_its_partial_archive(monkeypatch, tmp_path):
    monkeypatch.setattr(ForgeSettings, "data_dir", classmethod(lambda cls: tmp_path))

    def fail_dump(cls, arguments, timeout=0):
        name = Path(arguments[arguments.index("--file") + 1]).name
        (tmp_path / "dumps" / name).write_bytes(b"partial dump")
        return subprocess.CompletedProcess(arguments, 1, "", "no space left")

    monkeypatch.setattr(ForgeContainer, "forgejo", classmethod(fail_dump))

    assert ForgeBackup.take() is None
    assert list((tmp_path / "dumps").iterdir()) == []


def test_forge_backup_rebuild_database_runs_the_sql_and_reports_a_failure(tmp_path):
    good = tmp_path / "good.sql"
    good.write_text(
        "CREATE TABLE t (a TEXT); INSERT INTO t VALUES (unistr('x'));", encoding="utf-8"
    )
    database = tmp_path / "forgejo.db"
    ForgeBackup.rebuild_database(good, database)
    with sqlite3.connect(database) as check:
        assert check.execute("SELECT a FROM t").fetchall() == [("x",)]

    bad = tmp_path / "bad.sql"
    bad.write_text("THIS IS NOT SQL;", encoding="utf-8")
    with pytest.raises(RuntimeError, match="the database could not be rebuilt"):
        ForgeBackup.rebuild_database(bad, tmp_path / "other.db")


def test_forge_backup_host_name_is_the_short_name_without_the_domain(monkeypatch):
    monkeypatch.setattr("socket.gethostname", lambda: "puffin-box.example.lan")
    assert ForgeBackup.host_name() == "puffin-box"
    monkeypatch.setattr("socket.gethostname", lambda: "plain")
    assert ForgeBackup.host_name() == "plain"


def test_forge_backup_unistr_passes_none_through_and_decodes_escapes():
    assert ForgeBackup.unistr(None) is None
    assert ForgeBackup.unistr("a\\0041\\u0042\\+000043\\U00000044\\\\") == "aABCD\\"


def test_the_backup_and_the_tick_never_make_a_node_id(tmp_path):
    assert NodeIdentity.read() is None
    with pytest.raises(RuntimeError, match="no node id"):
        ForgeBackup.node_id()
    assert NodeIdentity.read() is None
    made = NodeIdentity.ensure()
    assert ForgeBackup.node_id() == made


# -- backup, restore, clone round trip ------------------------------------------------------------


def _build_repositories(tmp_path: Path) -> tuple[Path, str]:
    """A real repositories folder with one committed repository, and that commit's sha."""
    work = tmp_path / "w"
    subprocess.run(["git", "init", "-q", "-b", "main", str(work)], check=True)
    (work / "hello.txt").write_text("hello forge")
    subprocess.run(["git", "-C", str(work), "add", "hello.txt"], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            str(work),
            "-c",
            "user.name=d",
            "-c",
            "user.email=d@example.com",
            "commit",
            "-q",
            "-m",
            "one",
        ],
        check=True,
    )
    sha = subprocess.check_output(["git", "-C", str(work), "rev-parse", "HEAD"], text=True).strip()
    root = ForgeSettings.data_dir() / "git" / "repositories"
    (root / "owner").mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["git", "clone", "-q", "--bare", str(work), str(root / "owner" / "demo.git")],
        check=True,
    )
    return root, sha


def _commit_to(repository: Path, ref: str, tree: str = "refs/heads/main^{tree}") -> None:
    """Point a ref of a bare repository at a new commit of `tree` (`--empty`: of no files)."""
    git = ["git", "-C", str(repository), "-c", "user.name=d", "-c", "user.email=d@example.com"]
    if tree == "--empty":
        made = subprocess.check_output([*git, "mktree"], stdin=subprocess.DEVNULL, text=True)
        tree = made.strip()
    made = subprocess.check_output([*git, "commit-tree", tree, "-m", "two"], text=True)
    subprocess.run([*git, "update-ref", ref, made.strip()], check=True)


def _add_member(archive: tarfile.TarFile, name: str, data: bytes) -> None:
    info = tarfile.TarInfo(name)
    info.size = len(data)
    archive.addfile(info, io.BytesIO(data))


def _fake_dump(repos_root: Path, include_repos: bool, sql: bytes = FORGE_SQL):
    """A stand-in for `forgejo dump`, writing the members as `make_set` does."""

    def dump(cls, arguments, timeout=0):
        target = ForgeSettings.data_dir() / "dumps" / Path(arguments[-1]).name
        target.parent.mkdir(parents=True, exist_ok=True)
        dump_stream = io.BytesIO()
        with tarfile.open(fileobj=dump_stream, mode="w:gz") as archive:
            if include_repos:
                archive.add(repos_root, arcname="repos")
            info = tarfile.TarInfo("forgejo-db.sql")
            info.size = len(sql)
            archive.addfile(info, io.BytesIO(sql))
            ini = b"[security]\nSECRET_KEY = kept\n"
            info = tarfile.TarInfo("custom/conf/app.ini")
            info.size = len(ini)
            archive.addfile(info, io.BytesIO(ini))
        target.write_bytes(dump_stream.getvalue())
        return subprocess.CompletedProcess(arguments, 0, "", "")

    return classmethod(dump)


@pytest.mark.parametrize("with_snapshot", [True, False])
def test_backup_keeps_the_previous_set_when_a_repository_is_added_after_the_ref_scan(
    tmp_path, monkeypatch, capsys, with_snapshot
):
    """Without a snapshot a restore rebuilds the database from the dump's SQL, which names it too."""
    repos_root, _ = _build_repositories(tmp_path)
    NodeIdentity.ensure()
    previous = ForgeBackup.local_dir() / "forge-20151027-063000"
    make_set(previous, repos_root)
    source = _live_database()
    snapshot = ForgeBackup.snapshot_database

    def snapshot_after_create(source_path, target):
        with sqlite3.connect(source) as live:
            live.execute("INSERT INTO repository (owner_id, lower_name) VALUES (1, 'new')")
        live.close()
        return with_snapshot and snapshot(source_path, target)

    created = b"INSERT INTO repository (owner_id, lower_name) VALUES (1, 'new');\n"
    sql = FORGE_SQL if with_snapshot else FORGE_SQL + created
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True, sql))
    monkeypatch.setattr(ForgeBackup, "snapshot_database", staticmethod(snapshot_after_create))
    ForgeSettings.update_state(role=ROLE_RECORD)

    assert ForgeBackup.run() == 1
    assert ForgeBackup.latest() == previous
    assert "owner/new" in capsys.readouterr().out
    assert ForgeBackup.check(previous) == 0


@pytest.mark.parametrize("with_snapshot", [False, True])
def test_a_repository_still_being_migrated_blocks_neither_backup_nor_restore(
    tmp_path, monkeypatch, with_snapshot
):
    # Forgejo keeps the row of a queued, running or failed migration at status 1, without Git data.
    migrating = "INSERT INTO repository (owner_id, lower_name, status) VALUES (1, 'moving', 1);"
    repos_root, _ = _build_repositories(tmp_path)
    NodeIdentity.ensure()
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True))
    ForgeSettings.update_state(role=ROLE_RECORD)
    if with_snapshot:
        with sqlite3.connect(_live_database()) as live:
            live.execute(migrating)
        live.close()
        external = tmp_path / "external"
        external.mkdir()
        ForgeBackup.configure(folder=external)
        assert ForgeBackup.run() == 0
        folder = ForgeBackup.latest()
        assert (folder / "forgejo.db").is_file()
    else:  # A set from before the snapshot: the database is rebuilt from the dump's SQL.
        folder = tmp_path / "sets" / NAME
        make_set(folder, repos_root, sql=FORGE_SQL + migrating.encode())

    assert ForgeBackup.check(folder) == 0
    manifest, _ = ForgeBackup.install_data(folder)
    assert manifest and set(manifest["refs"]) == {"owner/demo"}
    with sqlite3.connect(ForgeSettings.data_dir() / DATABASE_RELATIVE) as restored:
        assert restored.execute("SELECT count(*) FROM repository").fetchone() == (2,)
    restored.close()


@pytest.mark.parametrize("phase", ["staged", "publishing"])
def test_direct_take_preserves_its_files_during_disk_pressure(tmp_path, monkeypatch, phase):
    from dreamference.forge.forge_service import ForgeService
    from dreamference.forge.forge_storage import ForgeStorage

    repos_root, _ = _build_repositories(tmp_path)
    NodeIdentity.ensure()
    previous = ForgeBackup.local_dir() / "forge-20991231-235959"
    make_set(previous, repos_root)
    artifact = ForgeSettings.data_dir() / "data" / "actions_artifacts" / "can-prune"
    artifact.parent.mkdir(parents=True)
    artifact.write_bytes(b"artifact")
    monkeypatch.setattr(ForgeStorage, "free_gb", lambda: 0.0)
    monkeypatch.setattr(ForgeStorage, "night_running", lambda: False)

    def prune_while_writing(path):
        os.utime(path, (1_000_000, 1_000_000))
        ForgeService.housekeeping()
        assert path.is_file(), f"Housekeeping removed the backup's {phase} dump"
        assert not artifact.exists(), "Housekeeping skipped unrelated artefacts"
        assert ForgeBackup.check(previous) == 0

    dump = _fake_dump(repos_root, True).__get__(None, ForgeContainer)

    def write_dump(cls, arguments, timeout=0):
        result = dump(arguments, timeout=timeout)
        if phase == "staged":
            path = ForgeSettings.data_dir() / "dumps" / Path(arguments[-1]).name
            prune_while_writing(path)
        return result

    snapshot = ForgeBackup.snapshot_database

    def snapshot_database(source, target):
        if phase == "publishing":
            assert target.parent.name < previous.name
            prune_while_writing(target.parent / "dump.tar.gz")
        return snapshot(source, target)

    monkeypatch.setattr(ForgeContainer, "forgejo", classmethod(write_dump))
    monkeypatch.setattr(ForgeBackup, "snapshot_database", staticmethod(snapshot_database))

    written = ForgeBackup.take()

    assert written is not None
    assert ForgeBackup.check(written) == 0


def test_a_backup_that_breaks_off_after_the_dump_leaves_no_set(tmp_path, monkeypatch):
    repos_root, _ = _build_repositories(tmp_path)
    previous = ForgeBackup.local_dir() / NAME
    make_set(previous, repos_root)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True))
    # Nothing made a node id here, so the manifest cannot be written.
    with pytest.raises(RuntimeError, match="no node id"):
        ForgeBackup.take()
    assert [item.name for item in ForgeBackup.local_dir().iterdir()] == [NAME]
    assert list((ForgeSettings.data_dir() / "dumps").iterdir()) == []
    assert ForgeBackup.check(previous) == 0


def test_a_backup_round_trips_a_repository_with_a_commit(tmp_path, monkeypatch):
    repos_root, sha = _build_repositories(tmp_path)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True))
    monkeypatch.setattr(ForgeBackup, "node_id", classmethod(lambda cls: "node"))
    folder = ForgeBackup.take()
    assert folder is not None
    assert (folder / "bundles" / "owner__demo.bundle").is_file()
    restored = tmp_path / "elsewhere"
    manifest = ForgeBackup.unpack(folder, restored)
    assert ForgeBackup.compare(manifest, restored / "git" / "repositories") == []
    sources = {
        "clone1": restored / "git" / "repositories" / "owner" / "demo.git",
        "clone2": folder / "bundles" / "owner__demo.bundle",
    }
    for name, source in sources.items():
        clone = tmp_path / name
        subprocess.run(["git", "clone", "-q", str(source), str(clone)], check=True)
        assert (clone / "hello.txt").read_text() == "hello forge"
        head = subprocess.check_output(["git", "-C", str(clone), "rev-parse", "HEAD"], text=True)
        assert head.strip() == sha


def test_backup_and_restore_take_readable_history_with_format_errors(tmp_path, monkeypatch):
    repos, parent = _build_repositories(tmp_path)
    repository = repos / "owner" / "demo.git"
    git = ["git", "-C", str(repository)]
    tree = subprocess.check_output([*git, "rev-parse", "HEAD^{tree}"], text=True).strip()
    commit = (
        f"tree {tree}\nparent {parent}\n"
        "author d <d@example.com> 1250000000 +051800\n"
        "committer d <d@example.com> 1250000000 +0000\n\nImported commit\n"
    )
    sha = subprocess.check_output(
        [*git, "hash-object", "-t", "commit", "-w", "--literally", "--stdin"],
        input=commit,
        text=True,
    ).strip()
    subprocess.run([*git, "update-ref", "refs/heads/main", sha], check=True)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos, True))
    NodeIdentity.ensure()
    ForgeSettings.update_state(role=ROLE_RECORD)
    destination = tmp_path / "backup"
    destination.mkdir()
    ForgeBackup.configure(folder=destination)

    assert ForgeBackup.run() == 0
    folder = ForgeBackup.latest()
    assert folder is not None
    assert ForgeBackup.check(destination / folder.name) == 0
    manifest, _ = ForgeBackup.install_data(folder)
    assert manifest is not None
    assert subprocess.check_output([*git, "cat-file", "-p", sha], text=True) == commit


def test_a_backup_takes_a_shallow_repository(tmp_path, monkeypatch):
    repos, parent = _build_repositories(tmp_path)
    repository = repos / "owner" / "demo.git"
    source = tmp_path / "source.git"
    repository.rename(source)
    git = ["git", "-C", str(source), "-c", "user.name=d", "-c", "user.email=d@example.com"]
    commit = subprocess.check_output(
        [*git, "commit-tree", "HEAD^{tree}", "-p", parent, "-m", "two"], text=True
    ).strip()
    subprocess.run([*git, "update-ref", "refs/heads/main", commit], check=True)
    subprocess.run(
        ["git", "clone", "-q", "--bare", "--depth=1", source.as_uri(), str(repository)],
        check=True,
    )
    assert (repository / "shallow").read_text().strip() == commit
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos, True))
    NodeIdentity.ensure()

    folder = ForgeBackup.take()
    assert folder is not None
    assert ForgeBackup.check(folder) == 0
    manifest, _ = ForgeBackup.install_data(folder)
    assert manifest is not None
    assert (repository / "shallow").read_text().strip() == commit


def test_restore_check_refuses_repository_with_empty_objects(tmp_path, capsys):
    repos, _ = _build_repositories(tmp_path)
    objects = repos / "owner" / "demo.git" / "objects"
    shutil.rmtree(objects)
    objects.mkdir()
    folder = tmp_path / "sets" / NAME
    make_set(folder, repos)

    assert ForgeBackup.check(folder) == 1
    assert "unreadable Git objects in owner/demo" in capsys.readouterr().out


def _damage_repository_objects(repo: Path, sha: str, fault: str, source: Path) -> None:
    if fault == "borrowed":
        repo.rename(source)
        subprocess.run(
            ["git", "clone", "-q", "--bare", "--shared", str(source), str(repo)], check=True
        )
        return
    if fault == "pack":
        subprocess.run(["git", "-C", str(repo), "repack", "-a", "-d", "-q"], check=True)
        object_file = next((repo / "objects" / "pack").glob("*.pack"))
    else:
        object_file = repo / "objects" / sha[:2] / sha[2:]
    object_file.unlink()
    if fault != "missing":
        object_file.touch()


@pytest.mark.parametrize("fault", ["missing", "loose", "pack", "borrowed"])
@pytest.mark.parametrize("operation", ["check", "install"])
def test_restore_refuses_unreadable_repository_objects(tmp_path, capsys, fault, operation):
    repos, sha = _build_repositories(tmp_path)
    _damage_repository_objects(repos / "owner" / "demo.git", sha, fault, tmp_path / "source.git")
    folder = tmp_path / "sets" / NAME
    make_set(folder, repos)
    keep = ForgeSettings.data_dir() / "keep"
    keep.touch()

    if operation == "check":
        assert ForgeBackup.check(folder) == 1
    else:
        assert ForgeBackup.install_data(folder) == (None, None)
    output = capsys.readouterr().out
    assert "owner/demo" in output
    if fault == "missing":
        assert re.search(rf"unreadable Git objects in owner/demo: error: [^\n]+{sha}", output)
    assert keep.is_file()


@pytest.mark.parametrize("fault", ["loose", "pack", "borrowed"])
@pytest.mark.parametrize("with_snapshot", [True, False])
def test_backup_keeps_the_previous_set_when_objects_are_unreadable(
    tmp_path, monkeypatch, capsys, fault, with_snapshot
):
    repos, sha = _build_repositories(tmp_path)
    previous = ForgeBackup.local_dir() / "forge-20151027-063000"
    make_set(previous, repos)
    NodeIdentity.ensure()
    if with_snapshot:
        _live_database()
    archived = tmp_path / "archived"
    shutil.copytree(repos, archived)
    _damage_repository_objects(archived / "owner" / "demo.git", sha, fault, tmp_path / "source.git")
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(archived, True))
    ForgeSettings.update_state(role=ROLE_RECORD)

    assert ForgeBackup.run() == 1
    assert ForgeBackup.latest() == previous
    assert list(ForgeBackup.local_dir().iterdir()) == [previous]
    assert list((ForgeSettings.data_dir() / "dumps").iterdir()) == []
    assert "owner/demo" in capsys.readouterr().out
    assert ForgeBackup.check(previous) == 0


@pytest.mark.parametrize("with_snapshot", [True, False])
@pytest.mark.parametrize(
    "fault",
    [
        "no repositories",
        "no database",
        "cut short",
        "no app.ini",
        "another commit",
        "a ref more",
        "no objects",
        "no refs folder",
        "an empty object folder",
        "a pack without its data",
    ],
)
def test_backup_keeps_the_previous_set_when_the_dump_would_not_restore(
    tmp_path, monkeypatch, capsys, fault, with_snapshot
):
    """The refs come from the live repositories: only the archive shows what a restore finds."""
    repos_root, _ = _build_repositories(tmp_path)
    NodeIdentity.ensure()
    previous = ForgeBackup.local_dir() / "forge-20151027-063000"
    make_set(previous, repos_root)
    if with_snapshot:
        _live_database()
    whole = _fake_dump(repos_root, fault != "no repositories").__func__

    def dump(cls, arguments, timeout=0):
        done = whole(cls, arguments, timeout)
        target = ForgeSettings.data_dir() / "dumps" / Path(arguments[-1]).name
        if fault == "cut short":
            target.write_bytes(target.read_bytes()[: target.stat().st_size // 2])
        elif fault == "no database":
            with tarfile.open(target, "w:gz") as archive:
                archive.add(repos_root, arcname="repos")
        elif fault == "no app.ini":
            with tarfile.open(target, "w:gz") as archive:
                archive.add(repos_root, arcname="repos")
                _add_member(archive, "forgejo-db.sql", FORGE_SQL)
        elif fault in left_out:
            with tarfile.open(target, "w:gz") as archive:
                archive.add(
                    repos_root,
                    arcname="repos",
                    filter=lambda member: (
                        None if re.search(left_out[fault], member.name) else member
                    ),
                )
                _add_member(archive, "forgejo-db.sql", FORGE_SQL)
                _add_member(archive, "custom/conf/app.ini", b"[security]\nSECRET_KEY = kept\n")
        return done

    # The refs are packed for these, so git still lists every one of them.
    left_out = {
        "no objects": r"demo\.git/objects(/|$)",
        "no refs folder": r"demo\.git/refs(/|$)",
        "an empty object folder": r"demo\.git/objects/.",
        "a pack without its data": r"demo\.git/objects/pack/.*\.pack$",
    }
    if fault in left_out:
        demo = ["git", "-C", str(repos_root / "owner" / "demo.git")]
        subprocess.run([*demo, "pack-refs", "--all"], check=True)
        subprocess.run([*demo, "repack", "-a", "-d", "-q"], check=True)
    if fault in {"another commit", "a ref more"}:
        # The live refs agree before and after the dump, and the dump still holds others.
        stale = tmp_path / "stale"
        shutil.copytree(repos_root, stale)
        ref = "refs/heads/main" if fault == "another commit" else "refs/heads/gone"
        _commit_to(stale / "owner" / "demo.git", ref)
        whole = _fake_dump(stale, True).__func__
    monkeypatch.setattr(ForgeContainer, "forgejo", classmethod(dump))
    ForgeSettings.update_state(role=ROLE_RECORD)

    assert ForgeBackup.run() == 1
    assert ForgeBackup.latest() == previous
    assert [item.name for item in ForgeBackup.local_dir().iterdir()] == [previous.name]
    assert list((ForgeSettings.data_dir() / "dumps").iterdir()) == []
    said = {
        "no repositories": "missing Git data for owner/demo",
        "no database": "the dump holds no database",
        "cut short": "the dump is truncated or corrupt",
        "no app.ini": "the dump holds no app.ini",
        "another commit": "owner/demo: refs/heads/main",
        "a ref more": "owner/demo: refs/heads/gone (extra)",
        "no objects": "the dump holds no objects folder for owner/demo",
        "no refs folder": "the dump holds no refs folder for owner/demo",
        "an empty object folder": "unreadable Git objects in owner/demo",
        "a pack without its data": "unreadable Git objects in owner/demo",
    }
    assert said[fault] in capsys.readouterr().out
    assert ForgeBackup.check(previous) == 0


@pytest.mark.parametrize("ini", ["custom/conf/app.ini", "app.ini"])
def test_a_backup_takes_every_dump_a_restore_takes(tmp_path, monkeypatch, ini):
    """Loose and packed refs, a repository without a commit, and one with SHA-256 objects."""
    repos_root, _ = _build_repositories(tmp_path)
    _commit_to(repos_root / "owner" / "demo.git", "refs/heads/loose")
    for name, kind in (("empty", "sha1"), ("long", "sha256")):
        folder = repos_root / "owner" / f"{name}.git"
        subprocess.run(
            ["git", "init", "-q", "--bare", f"--object-format={kind}", str(folder)], check=True
        )
    _commit_to(repos_root / "owner" / "long.git", "refs/heads/main", tree="--empty")
    NodeIdentity.ensure()
    whole = _fake_dump(repos_root, True).__func__

    def dump(cls, arguments, timeout=0):
        done = whole(cls, arguments, timeout)
        target = ForgeSettings.data_dir() / "dumps" / Path(arguments[-1]).name
        with tarfile.open(target, "w:gz") as archive:
            archive.add(repos_root, arcname="repos")
            _add_member(archive, "forgejo-db.sql", FORGE_SQL)
            _add_member(archive, ini, b"[security]\nSECRET_KEY = kept\n")
        return done

    monkeypatch.setattr(ForgeContainer, "forgejo", classmethod(dump))

    folder = ForgeBackup.take()

    assert folder is not None
    refs = json.loads((folder / "manifest.json").read_text())["refs"]
    assert {name: len(found) for name, found in refs.items()} == {
        "owner/demo": 2,
        "owner/empty": 0,
        "owner/long": 1,
    }
    assert ForgeBackup.check(folder) == 0


def test_a_backup_recovers_packed_objects_without_the_alternate_source(tmp_path, monkeypatch):
    """Both pack formats and a complete repository carrying an alternates file."""
    repos_root, sha = _build_repositories(tmp_path)
    owner = repos_root / "owner"
    subprocess.run(
        ["git", "init", "-q", "--bare", "--object-format=sha256", str(owner / "long.git")],
        check=True,
    )
    _commit_to(owner / "long.git", "refs/heads/main", tree="--empty")
    for name in ("demo", "long"):
        folder = owner / f"{name}.git"
        subprocess.run(["git", "-C", str(folder), "repack", "-a", "-d", "-q"], check=True)
        assert list((folder / "objects" / "pack").glob("*.pack"))
        # A later commit stays a file of its own beside the pack.
        _commit_to(folder, "refs/heads/loose")
    subprocess.run(
        ["git", "clone", "-q", "--bare", "--shared", str(owner / "demo.git"), str(owner / "b.git")],
        check=True,
    )
    borrower = owner / "b.git"
    subprocess.run(["git", "-C", str(borrower), "repack", "-a", "-q"], check=True)
    assert (borrower / "objects" / "info" / "alternates").is_file()
    NodeIdentity.ensure()
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True))

    folder = ForgeBackup.take()

    assert folder is not None
    refs = json.loads((folder / "manifest.json").read_text())["refs"]
    assert {name: len(found) for name, found in refs.items()} == {
        "owner/b": 2,
        "owner/demo": 2,
        "owner/long": 2,
    }
    repos_root.rename(tmp_path / "offline-source")
    assert ForgeBackup.check(folder) == 0
    manifest, _ = ForgeBackup.install_data(folder)
    assert manifest is not None
    restored = repos_root / "owner" / "b.git"
    assert not (restored / "objects" / "info" / "alternates").exists()
    commit = subprocess.check_output(["git", "-C", str(restored), "cat-file", "-p", sha], text=True)
    assert commit.endswith("\n\none\n")


def test_a_refused_backup_in_the_second_of_the_last_one_leaves_that_one(tmp_path, monkeypatch):
    repos_root, _ = _build_repositories(tmp_path)
    NodeIdentity.ensure()
    real = time.gmtime
    start = time.time()
    asked = []

    def gmtime(*when):
        if when:
            return real(*when)
        asked.append(None)
        # Two backups and one more look at the clock fall into one second.
        return real(start + max(0, len(asked) - 3))

    monkeypatch.setattr(time, "gmtime", gmtime)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, True))
    kept = ForgeBackup.take()
    assert kept is not None
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repos_root, False))

    with pytest.raises(RuntimeError, match="missing Git data"):
        ForgeBackup.take()

    assert [item.name for item in ForgeBackup.local_dir().iterdir()] == [kept.name]
    assert ForgeBackup.check(kept) == 0


def test_a_set_without_its_repository_data_fails_the_restore_check(tmp_path):
    repos_root, _ = _build_repositories(tmp_path)
    folder = tmp_path / "sets" / NAME
    empty = tmp_path / "empty"
    empty.mkdir()
    manifest = make_set(folder, empty)
    manifest["refs"] = ForgeBackup.repository_refs(repos_root)
    (folder / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    assert ForgeBackup.check(folder) == 1, "a set without its repositories passed the restore check"


# -- real Forgejo container backup and restore round trip -----------------------------------------


@pytest.fixture
def throwaway_forge(claim, monkeypatch, request):
    """A disposable Forgejo of the pinned image on free loopback ports, removed afterwards."""
    if os.environ.get("RAGON_FORGE_CONTAINER_TESTS") != "1":
        pytest.skip("set RAGON_FORGE_CONTAINER_TESTS=1 to run the throwaway Forgejo")
    name = f"ragon-forge-test-{os.getpid()}-{uuid.uuid4().hex[:8]}"
    monkeypatch.setattr(ForgeContainer, "name", name)
    monkeypatch.setattr(ForgeContainer, "network", name)
    monkeypatch.setattr(ForgeContainer, "http_port", claim())
    monkeypatch.setattr(ForgeContainer, "ssh_port", claim())
    NodeIdentity.ensure()
    ForgeSettings.update_state(role=ROLE_RECORD)
    data = ForgeSettings.make_private_dirs()
    ForgeAppIni.write(data, "forge-test", ROLE_RECORD)
    assert ForgeContainer.ensure_image() and ForgeContainer.ensure_network()
    argv = ForgeContainer.run_arguments(data, [])
    argv.insert(2, "-d")
    try:
        started = subprocess.run(argv, capture_output=True, text=True, check=False)
        assert started.returncode == 0, started.stderr
        request.node.stash[THROWAWAY_FORGE_ID] = started.stdout.strip()
        assert ForgeContainer.wait_until_answering(120)
        ready, _ = ForgeAccounts.ensure()
        assert ready
        yield data
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True, check=False)
        subprocess.run(["docker", "network", "rm", name], capture_output=True, check=False)
        subprocess.run(
            ["chmod", "-R", "u+rwX", str(ForgeSettings.share_dir())],
            capture_output=True,
            check=False,
        )


def _push_committed_repository(tmp_path: Path, repo: str = "demo") -> str:
    """Create `owner/<repo>` in the running throwaway Forgejo and push one commit."""
    assert ForgeRepositories.create(OWNER, repo, private=True)
    work = tmp_path / f"source-{repo}"
    subprocess.run(["git", "init", "-q", "-b", "main", str(work)], check=True)
    (work / "hello.txt").write_text("hello forge\n")
    subprocess.run(["git", "-C", str(work), "add", "hello.txt"], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            str(work),
            "-c",
            "user.name=d",
            "-c",
            "user.email=d@example.com",
            "commit",
            "-q",
            "-m",
            "one",
        ],
        check=True,
    )
    sha = subprocess.check_output(["git", "-C", str(work), "rev-parse", "HEAD"], text=True).strip()
    pushed = subprocess.run(
        [
            "git",
            "-C",
            str(work),
            *ForgeRepositories.forge_credential_arguments(),
            "push",
            "-q",
            ForgeRepositories.forge_url(f"{OWNER}/{repo}"),
            "main",
        ],
        env=ForgeRepositories.git_environment(ForgeAccounts.admin_token()),
        capture_output=True,
        text=True,
        check=False,
    )
    assert pushed.returncode == 0, pushed.stderr
    return sha


@pytest.mark.forge_container
def test_throwaway_forge_backup_round_trips_a_committed_repository(throwaway_forge, tmp_path):
    sha = _push_committed_repository(tmp_path)
    folder = ForgeBackup.take()
    assert folder is not None
    assert (folder / "dump.tar.gz").is_file()
    assert (folder / "bundles" / f"{OWNER}__demo.bundle").is_file()

    restored = tmp_path / "restored"
    manifest = ForgeBackup.unpack(folder, restored)
    assert manifest["refs"] == {f"{OWNER}/demo": {"refs/heads/main": sha}}
    assert ForgeBackup.compare(manifest, restored / "git" / "repositories") == []
    assert ForgeBackup.check(folder) == 0

    sources = {
        "from-restored-repo": restored / "git" / "repositories" / OWNER / "demo.git",
        "from-bundle": folder / "bundles" / f"{OWNER}__demo.bundle",
    }
    for label, source in sources.items():
        clone = tmp_path / label
        subprocess.run(["git", "clone", "-q", str(source), str(clone)], check=True)
        assert (clone / "hello.txt").read_text() == "hello forge\n"
        ref = subprocess.check_output(
            ["git", "-C", str(clone), "rev-parse", "refs/remotes/origin/main"], text=True
        ).strip()
        head = subprocess.check_output(
            ["git", "-C", str(clone), "rev-parse", "HEAD"], text=True
        ).strip()
        assert ref == sha
        assert head == sha


@pytest.mark.forge_container
def test_throwaway_forge_backup_fails_when_dump_skips_repositories(
    throwaway_forge, tmp_path, monkeypatch
):
    _push_committed_repository(tmp_path)
    real_forgejo = ForgeContainer.forgejo

    def dump_without_repositories(cls, arguments: list[str], timeout: int = 300):
        if arguments[:1] == ["dump"]:
            arguments = ["dump", "--skip-repository", *arguments[1:]]
        return real_forgejo(arguments, timeout=timeout)

    monkeypatch.setattr(ForgeContainer, "forgejo", classmethod(dump_without_repositories))
    with pytest.raises(RuntimeError, match=f"missing Git data for {OWNER}/demo"):
        ForgeBackup.take()
    assert ForgeBackup.latest() is None
