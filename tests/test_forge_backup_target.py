"""Where the nightly backup goes, and what the operator is told about it (#4463).

Each stand-in node has its own home folder; the transport hands the stream to the real receiver.
"""

import errno
import io
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.config.file_lock import FileLock
from dreamference.forge import ForgeBackup, ForgeContainer, ForgeSettings
from dreamference.forge.forge_service import ForgeService
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_primary_only import NodePrimaryOnly

NAME = "forge-20151027-063000"


@pytest.fixture
def fleet(tmp_path, monkeypatch):
    """The first node with paired stand-ins; `state` says which are down or advisor machines."""
    from dreamference.forge.forge_serve import ForgeServe

    state = SimpleNamespace(nodes=[], down=set(), advisors=set(), attempts=[], homes=tmp_path)
    monkeypatch.setenv("HOME", str(tmp_path / "first"))
    NodeIdentity.ensure()
    ForgeSettings.update_state(role="record")
    folder = tmp_path / "sets" / NAME
    folder.mkdir(parents=True)
    (folder / "manifest.json").write_text(json.dumps({"set": NAME, "refs": {}}), encoding="utf-8")
    monkeypatch.setattr(ForgeBackup, "take", classmethod(lambda cls: folder))
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: list(state.nodes)))
    monkeypatch.setattr(
        NodePairing,
        "ssh_command",
        classmethod(lambda cls, record, operation: ["test-transport", record["node"], operation]),
    )
    actual_run = subprocess.run

    def transport(command, *args, **kwargs):
        if command[0] != "test-transport":
            return actual_run(command, *args, **kwargs)
        _, target, operation = command
        state.attempts.append(target)
        if target in state.down:
            kwargs["stdin"].read()
            return subprocess.CompletedProcess(command, 255, "", "ssh: connect: no route to host")
        verb, name = operation.split()
        errors: list[str] = []
        with monkeypatch.context() as remote:
            remote.setenv("HOME", str(tmp_path / target))
            remote.setattr("sys.stdin", SimpleNamespace(buffer=kwargs["stdin"]))
            remote.setattr("sys.stderr", SimpleNamespace(write=errors.append, flush=int))
            remote.setattr(
                AdvisorServeOnly,
                "on",
                classmethod(lambda cls, root=None: target in state.advisors),
            )
            code = ForgeServe.serve(verb, [name])
        kwargs["stdin"].read()
        return subprocess.CompletedProcess(command, code, "", "".join(errors))

    monkeypatch.setattr(subprocess, "run", transport)
    return state


def nodes(*names: str) -> list[dict[str, str]]:
    return [{"node": name, "name": name} for name in names]


def test_an_advisor_machine_is_never_the_backup_node(fleet):
    fleet.nodes = nodes("a-advisor", "b-plain", "c-plain")
    fleet.advisors = {"a-advisor"}
    assert ForgeBackup.run() == 0
    assert ForgeBackup.status()["sent_to"] == ["b-plain"]
    assert not (fleet.homes / "c-plain").exists(), "one destination only"
    fleet.attempts.clear()
    assert ForgeBackup.run() == 0
    assert fleet.attempts == ["b-plain"], "it stays the same while it works"


def test_a_node_that_is_down_is_not_chosen_first_but_a_chosen_one_is_kept(fleet):
    fleet.nodes = nodes("a-down", "b-plain")
    fleet.down = {"a-down"}
    assert ForgeBackup.run() == 0
    assert ForgeBackup.status()["sent_to"] == ["b-plain"]
    fleet.down = {"b-plain"}
    fleet.attempts.clear()
    assert ForgeBackup.run() == 1
    assert fleet.attempts == ["b-plain"], "a chosen node that is down for a night stays chosen"


def test_a_chosen_node_that_became_an_advisor_machine_is_replaced(fleet, capsys):
    fleet.nodes = nodes("a-first", "b-plain")
    assert ForgeBackup.run() == 0
    fleet.advisors = {"a-first"}
    assert ForgeBackup.run() == 0
    assert ForgeBackup.status()["sent_to"] == ["b-plain"]
    assert "a-first" in capsys.readouterr().out
    assert ForgeBackup.configured_destination() == ("node", "b-plain")


def test_a_chosen_node_that_left_the_fleet_is_replaced(fleet):
    fleet.nodes = nodes("a-first", "b-plain")
    assert ForgeBackup.run() == 0
    fleet.nodes = []
    assert ForgeBackup.run() == 1
    assert "no longer paired" in ForgeBackup.status()["error"]
    fleet.nodes = nodes("b-plain")
    assert ForgeBackup.run() == 0
    assert ForgeBackup.status()["sent_to"] == ["b-plain"]
    assert ForgeBackup.configured_destination() == ("node", "b-plain")


def test_only_advisor_machines_leave_the_backup_here_and_nothing_is_chosen(fleet):
    fleet.nodes = nodes("a-advisor")
    fleet.advisors = {"a-advisor"}
    assert ForgeBackup.run() == 1
    assert ForgeBackup.status()["ok"] is False
    assert ForgeBackup.configured_destination() == ("", "")


# -- the question at set-up ------------------------------------------------------------------------


@pytest.fixture
def single(monkeypatch, tmp_path, capsys):
    """A first node alone, with a person at its terminal; `answers` are typed in order.

    `capsys` puts a new stdout in place for each phase of a test, so the class of its stdout is
    made a terminal, not the one object this fixture sees.
    """
    from dreamference.cli import dreamference_cli_controller as controller
    from dreamference.node.node_advertiser import NodeAdvertiser

    state = SimpleNamespace(answers=[], prompts=[], events=[], paired=[], terminal=True)

    def answer(prompt=""):
        state.prompts.append(prompt)
        state.events.append("asked")
        return state.answers.pop(0)

    NodeIdentity.ensure()
    tty = SimpleNamespace(isatty=lambda: state.terminal)
    monkeypatch.setattr(sys, "stdin", tty)
    monkeypatch.setattr(type(sys.stdout), "isatty", lambda self: state.terminal)
    monkeypatch.delenv("SSH_ORIGINAL_COMMAND", raising=False)
    monkeypatch.setattr("builtins.input", answer)
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: state.paired))
    monkeypatch.setattr(NodeAdvertiser, "enable", classmethod(lambda cls, **k: True))
    monkeypatch.setattr(controller, "_start_node_monitor", lambda: None)
    monkeypatch.setattr(
        ForgeService,
        "setup",
        classmethod(lambda cls, **k: state.events.append("setup") or True),
    )

    def enable(*flags):
        with pytest.raises(SystemExit) as ended:
            controller.DreamferenceCLIController.run_cli(["node", "enable", *flags])
        assert ended.value.code == 0

    state.enable = enable
    return state


def test_set_up_asks_a_single_node_once_for_a_place_outside_the_main_disk(single, tmp_path, capsys):
    disk = tmp_path / "usb-disk"
    disk.mkdir()
    single.answers = [str(tmp_path / "missing"), str(disk)]
    single.enable()
    assert single.events == ["asked", "asked", "setup"], "a wrong path is asked again"
    assert "USB disk" in capsys.readouterr().out + "".join(single.prompts)
    assert ForgeBackup.configured_destination() == ("folder", str(disk.resolve()))
    single.enable()
    assert single.events[3:] == ["setup"]


def test_an_empty_answer_keeps_the_same_disk_and_is_not_asked_again(single, capsys):
    single.answers = [""]
    single.enable()
    single.enable()
    assert single.events == ["asked", "setup", "setup"]
    assert ForgeBackup.configured_destination() == ("", "")
    assert "disk failure" in capsys.readouterr().out


def test_turning_the_forge_on_asks_too(single):
    import argparse

    from dreamference.forge.forge_command import ForgeCommand

    single.answers = [""]
    parser = argparse.ArgumentParser()
    ForgeCommand.add_parser(parser.add_subparsers())
    ForgeCommand.dispatch(parser.parse_args(["forge", "on"]))
    assert single.events[:1] == ["asked"]


@pytest.mark.parametrize("case", ["yes", "no terminal", "no forge", "paired", "secondary"])
def test_nobody_is_asked_when_it_is_unattended_or_not_a_single_node(single, monkeypatch, case):
    single.answers = [""]
    if case == "no terminal":
        single.terminal = False
    if case == "paired":
        single.paired = nodes("node-b")
    if case == "secondary":
        monkeypatch.setattr(NodePrimaryOnly, "primary", classmethod(lambda cls: "first"))
        monkeypatch.setattr(NodePrimaryOnly, "on", classmethod(lambda cls: True))
    single.enable(*{"yes": ["--yes"], "no forge": ["--no-forge"]}.get(case, []))
    assert "asked" not in single.events


# -- what the status says --------------------------------------------------------------------------


def test_the_status_says_plainly_that_a_disk_failure_loses_the_backup(tmp_path):
    from dreamference.forge.forge_command import ForgeCommand

    ForgeSettings.update_state(role="record")
    ForgeSettings.data_dir().mkdir(parents=True, exist_ok=True)
    code, said = ForgeBackup.destination_warning()
    assert code == "missing" and "does not protect against a disk failure" in said
    folder = tmp_path / "same"
    folder.mkdir()
    ForgeBackup.configure(folder=folder)
    code, said = ForgeBackup.destination_warning()
    assert code == "same_disk" and "does not protect against a disk failure" in said
    assert any("does not protect" in line for line in ForgeCommand.record_lines())


def test_the_admin_page_knows_a_backup_that_did_not_arrive(fleet):
    fleet.nodes = nodes("b-plain")
    fleet.down = {"b-plain"}
    assert ForgeBackup.run() == 1
    assert AdminRunner._forge_backup_fields("record")["errorCode"] == "incomplete_copies"


@pytest.mark.parametrize(
    "fault",
    [
        OSError("no space left on device"),
        sqlite3.OperationalError("database is locked"),
        subprocess.TimeoutExpired("dump", 1),
        RuntimeError("this machine has no node id"),
    ],
)
def test_a_dump_that_breaks_off_replaces_the_last_success(monkeypatch, capsys, fault):
    def broken(cls, arguments, timeout=0):
        raise fault

    ForgeSettings.update_state(role="record")
    ForgeBackup.write_status({"ok": True, "set": NAME, "sent_to": ["node-b"], "error": ""})
    monkeypatch.setattr(ForgeContainer, "forgejo", classmethod(broken))
    assert ForgeBackup.run() == 1
    status = ForgeBackup.status()
    assert status["ok"] is False and status["error"] == "the dump failed"
    assert str(fault)[:12] in capsys.readouterr().out


def test_a_failure_that_cannot_be_written_leaves_no_old_success(monkeypatch):
    ForgeSettings.update_state(role="record")
    ForgeBackup.write_status({"ok": True, "set": NAME, "sent_to": ["node-b"], "error": ""})
    monkeypatch.setattr(ForgeBackup, "take", classmethod(lambda cls: None))
    actual = ForgeSettings.write_secret

    def full_disk(cls, name, value):
        if name == "backup-status.json":
            raise OSError("no space left on device")
        return actual(name, value)

    monkeypatch.setattr(ForgeSettings, "write_secret", classmethod(full_disk))
    assert ForgeBackup.run() == 1
    assert ForgeBackup.status() is None


# -- a backup folder that is not the chosen one any more -------------------------------------------


@pytest.mark.parametrize("case", ["unmounted", "replaced"])
def test_an_unmounted_or_replaced_backup_folder_is_refused(fleet, case):
    disk, away = fleet.homes / "usb-disk", fleet.homes / "unplugged"
    disk.mkdir()
    ForgeBackup.configure(folder=disk)
    disk.rename(away)
    # Unmounting leaves the empty mount point; another disk there is some forge's backup folder too.
    disk.mkdir()
    if case == "replaced":
        (disk / ".ragon-forge-backup-id").write_text("another-disk\n", encoding="utf-8")
        (disk / "forge-20151001-063000").mkdir()
    before = sorted(disk.iterdir())
    assert ForgeBackup.run() == 1
    assert sorted(disk.iterdir()) == before, "nothing is written there"
    status = ForgeBackup.status()
    assert status["ok"] is False and status["saved_to_folder"] is False
    assert "unmounted or replaced" in status["error"]
    assert AdminRunner._forge_backup_fields("record")["destinationWarning"] == "unavailable"
    for item in before:
        item.rmdir() if item.is_dir() else item.unlink()
    disk.rmdir()
    away.rename(disk)
    assert ForgeBackup.run() == 0, "the chosen disk is back"
    assert (disk / NAME / "manifest.json").is_file()


# -- a destination with no room for one more set --------------------------------------------------

# What the retention keeps on the day before NAME: seven daily sets and four weekly ones.
KEPT = [
    f"forge-{day}-063000"
    for day in (
        *("20151026", "20151025", "20151024", "20151023", "20151022", "20151021", "20151020"),
        *("20151018", "20151011", "20151004", "20150927"),
    )
]


def full_destination(fleet, monkeypatch, kind: str, sets: list[str]) -> Path:
    """A chosen destination that holds `sets` and has no room for one more."""
    if kind == "folder":
        root = fleet.homes / "usb-disk"
        root.mkdir()
        ForgeBackup.configure(folder=root)
    else:
        fleet.nodes = nodes("b-plain")
        root = fleet.homes / "b-plain" / ".local/share/dreamference/forge/backups"
        root.mkdir(parents=True)
    for name in sets:
        (root / name).mkdir()
        (root / name / "manifest.json").write_text("{}", encoding="utf-8")

    def short_of_space(actual):
        def write(*args, **kwargs):
            if len(list(root.glob("forge-*"))) >= len(sets):
                raise OSError(errno.ENOSPC, "No space left on device")
            return actual(*args, **kwargs)

        return write

    monkeypatch.setattr(shutil, "copytree", short_of_space(shutil.copytree))
    monkeypatch.setattr(tarfile.TarFile, "extractall", short_of_space(tarfile.TarFile.extractall))
    return root


@pytest.mark.parametrize("kind", ["folder", "node"])
def test_a_full_destination_makes_room_for_the_new_set(fleet, monkeypatch, kind):
    assert ForgeBackup.kept(KEPT) == KEPT, "no set here is one too many before the new one"
    root = full_destination(fleet, monkeypatch, kind, KEPT)
    assert ForgeBackup.run() == 0, ForgeBackup.status()
    held = sorted(item.name for item in root.glob("forge-*"))
    assert held == sorted([NAME, *KEPT[:-1]])


@pytest.mark.parametrize("kind", ["folder", "node"])
def test_the_newest_set_stays_until_the_new_one_is_in_place(fleet, monkeypatch, kind):
    today = "forge-20151027-010000"
    root = full_destination(fleet, monkeypatch, kind, [today])
    assert ForgeBackup.run() == 1, "the disk has no room, and nothing here may go for it"
    assert [item.name for item in root.glob("forge-*")] == [today]


# -- a node short of space -------------------------------------------------------------------------


def local_set(name: str, complete: bool = True) -> Path:
    folder = ForgeBackup.local_dir() / name
    (folder / "bundles").mkdir(parents=True)
    (folder / "dump.tar.gz").write_bytes(b"x" * 40)
    if complete:
        (folder / "manifest.json").write_text("{}", encoding="utf-8")
    return folder


@pytest.mark.parametrize("started_name", ["forge-20151025-063000", "forge-20151028-063000"])
def test_a_low_disk_never_takes_the_newest_backup_apart(monkeypatch, started_name):
    from dreamference.forge.forge_storage import ForgeStorage

    monkeypatch.setattr("dreamference.forge.forge_storage.GB", 1)
    old, newest = local_set("forge-20151026-063000"), local_set(NAME)
    started = local_set(started_name, complete=False)
    loose = ForgeBackup.local_dir() / "left-over.zip"
    loose.write_bytes(b"x")
    said = "\n".join(ForgeStorage.prune(free_gb=0, night=False))
    assert not old.exists() and not loose.exists(), "an older set goes as a whole"
    assert (newest / "dump.tar.gz").is_file() and (newest / "manifest.json").is_file()
    assert (started / "dump.tar.gz").is_file(), "a set being written is left alone"
    assert "forge move" not in said and "Still below" in said


@pytest.mark.skipif(os.name == "nt", reason="Windows cannot flush a file opened for reading")
@pytest.mark.parametrize("destination", ["folder", "node"])
def test_a_published_set_is_flushed_before_retention(tmp_path, monkeypatch, destination):
    source = tmp_path / NAME
    (source / "bundles").mkdir(parents=True)
    (source / "bundles" / "repo.bundle").write_bytes(b"bundle")
    (source / "manifest.json").write_text("{}", encoding="utf-8")
    root = tmp_path / "external" if destination == "folder" else ForgeBackup.received_dir()
    older = root / "forge-20151027-060000"
    older.mkdir(parents=True)
    (older / "manifest.json").write_text("{}", encoding="utf-8")
    if destination == "folder":
        ForgeBackup.configure(folder=root)

    target = root / NAME
    staged_flushes = set()
    order = []
    actual_flush, actual_keep = ForgeBackup._flush, ForgeBackup.keep

    def flush(path):
        actual_flush(path)
        relative = path.relative_to(root)
        if relative.parts[1:2] == (NAME,):
            staged_flushes.add(Path(*relative.parts[2:]).as_posix())
        if path == root:
            assert target.is_dir()
            order.append("published directory flushed")

    def watch_publish(rename):
        def publish(path, to):
            if to == target:
                order.append(("publish", staged_flushes.copy()))
            return rename(path, to)

        return publish

    def keep(cls, folder):
        order.append("retention")
        actual_keep(folder)

    monkeypatch.setattr(ForgeBackup, "_flush", staticmethod(flush))
    monkeypatch.setattr(ForgeBackup, "keep", classmethod(keep))
    monkeypatch.setattr(Path, "rename", watch_publish(Path.rename))
    monkeypatch.setattr(Path, "replace", watch_publish(Path.replace))
    if destination == "folder":
        ForgeBackup.copy_to_folder(source, root)
    else:
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode="w") as archive:
            archive.add(source, arcname=NAME)
        stream.seek(0)
        assert ForgeBackup.receive(NAME, stream) == 0

    assert not older.exists()
    assert (target / "bundles" / "repo.bundle").read_bytes() == b"bundle"
    assert order == [
        ("publish", {".", "manifest.json", "bundles", "bundles/repo.bundle"}),
        "published directory flushed",
        "retention",
    ]


def packed(name: str) -> io.BytesIO:
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as archive:
        for member, data in (("manifest.json", b"{}"), ("note", b"second")):
            info = tarfile.TarInfo(f"{name}/{member}")
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    stream.seek(0)
    return stream


def held_set(name: str) -> Path:
    folder = ForgeBackup.received_dir() / name
    folder.mkdir(parents=True)
    (folder / "manifest.json").write_text("{}", encoding="utf-8")
    (folder / "note").write_text("first", encoding="utf-8")
    return folder


def in_a_child(work) -> int:
    child = os.fork()
    if not child:
        code = 99
        try:
            code = work()
        finally:
            os._exit(code)
    return child


def exit_code(child: int) -> int:
    return os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])


@pytest.mark.skipif(not hasattr(os, "fork"), reason="needs two processes")
@pytest.mark.xfail(strict=True, reason="bug #6761: two receivers do not wait for each other")
def test_a_receiver_never_prunes_for_a_set_another_one_has_not_flushed(monkeypatch):
    older = held_set("forge-20151027-060000")
    root = older.parent
    published, tell_published = os.pipe()
    go_on, tell_go_on = os.pipe()
    waiting, tell_waiting = os.pipe()
    flush, lock = ForgeBackup._flush, FileLock.lock

    def first():
        def pause(path):
            if path == root and (root / NAME).is_dir():
                os.write(tell_published, b"1")
                os.read(go_on, 1)
            flush(path)

        monkeypatch.setattr(ForgeBackup, "_flush", staticmethod(pause))
        return ForgeBackup.receive(NAME, packed(NAME))

    def second():
        def waits(cls, handle, wait=True):
            os.write(tell_waiting, b"1")
            lock(handle, wait)

        monkeypatch.setattr(FileLock, "lock", classmethod(waits))
        # It removes what the retention drops, then stores nothing.
        code = ForgeBackup.receive("forge-20151027-070000", io.BytesIO(b"no tar"))
        os.write(tell_waiting, b"0")
        return code

    one = in_a_child(first)
    assert os.read(published, 1) == b"1"
    two = in_a_child(second)
    os.read(waiting, 1)
    # It asked for a lock or is done; one that the lock let through needs a moment to prune.
    time.sleep(0.5)
    kept = (older / "manifest.json").is_file()
    os.write(tell_go_on, b"1")
    assert (exit_code(one), exit_code(two)) == (0, 2)
    assert kept, "the older set went before the newer one was on the disk"
    assert ForgeBackup.latest().name == NAME


@pytest.mark.skipif(os.name == "nt", reason="Windows cannot flush a file opened for reading")
@pytest.mark.xfail(strict=True, reason="bug #6761: a set that was not flushed counts as stored")
def test_a_set_whose_flush_failed_is_no_reason_to_prune(monkeypatch):
    older = held_set("forge-20151027-060000")
    flush = ForgeBackup._flush

    def refused(path):
        if path == older.parent:
            raise OSError(errno.EIO, "Input/output error")
        flush(path)

    with monkeypatch.context() as patch:
        patch.setattr(ForgeBackup, "_flush", staticmethod(refused))
        assert ForgeBackup.receive(NAME, packed(NAME)) == 2
        assert ForgeBackup.receive("forge-20151027-070000", io.BytesIO(b"no tar")) == 2
        assert (older / "manifest.json").is_file()
    assert ForgeBackup.receive(NAME, packed(NAME)) == 0
    assert not older.exists()


@pytest.mark.skipif(not hasattr(os, "fork"), reason="needs a process that is killed")
@pytest.mark.parametrize("ends", ["error", "killed"])
@pytest.mark.xfail(strict=True, reason="bug #6761: a retry removes the stored copy first")
def test_a_retry_that_breaks_off_keeps_the_copy_held(monkeypatch, ends):
    target = held_set(NAME)
    replace = Path.replace

    def broken(path, to):
        if to == target and path.name == NAME:
            if ends == "killed":
                os._exit(137)
            raise OSError(errno.EIO, "Input/output error")
        return replace(path, to)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", broken)
        child = in_a_child(lambda: ForgeBackup.receive(NAME, packed(NAME)))
        assert exit_code(child) == (137 if ends == "killed" else 2)
    found = ForgeBackup.latest()
    assert found == target and (found / "note").read_text(encoding="utf-8") == "first"
    assert ForgeBackup.receive(NAME, packed(NAME)) == 0
    assert (target / "note").read_text(encoding="utf-8") == "second"
    assert [item.name for item in target.parent.iterdir() if "replaced" in item.name] == []
