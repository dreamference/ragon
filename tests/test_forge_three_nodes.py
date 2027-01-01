"""Three stand-in nodes: a nightly backup on one of them, the first node lost, one restore (#4463).

`runs/4463.sh` runs this file. Each node has its own home folder; git, the backup set, the receiver
and the restore are real. systemd, docker and the network are stand-ins.
"""

import argparse
import json
import shutil
import subprocess
from types import SimpleNamespace

import pytest
from test_forge_backup import _build_repositories, _fake_dump
from test_forge_restore import machine  # noqa: F401  (a fixture)

from dreamference.forge import ForgeBackup, ForgeContainer, ForgeSettings
from dreamference.forge.forge_command import ForgeCommand
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_serve import ForgeServe
from dreamference.forge.forge_service import PRIMARY_ONLY, ForgeService
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_primary_only import NodePrimaryOnly

PEERS = ("second", "third")


@pytest.fixture
def three(tmp_path, monkeypatch, machine):  # noqa: F811
    """The nodes `first`, `second` and `third`; `at` changes which one the code runs on."""
    ids = {}

    def at(name):
        monkeypatch.setenv("HOME", str(tmp_path / name))
        monkeypatch.setattr(
            NodePrimaryOnly,
            "primary",
            classmethod(lambda cls: None if name == "first" else ids["first"]),
        )

    for name in ("first", *PEERS):
        at(name)
        ids[name] = NodeIdentity.ensure()
    fleet = SimpleNamespace(at=at, ids=ids, up=True, seen=machine, root=tmp_path)
    peers = [{"node": name, "name": name} for name in PEERS]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: list(peers)))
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
        verb, name = operation.split()
        with monkeypatch.context() as remote:
            remote.setenv("HOME", str(tmp_path / target))
            remote.setattr("sys.stdin", SimpleNamespace(buffer=kwargs["stdin"]))
            code = ForgeServe.serve(verb, [name])
        return subprocess.CompletedProcess(command, code, "", "")

    def connect(address, timeout=None, **_):
        if fleet.up:
            return SimpleNamespace(close=int)
        raise TimeoutError("no route")

    monkeypatch.setattr(subprocess, "run", transport)
    monkeypatch.setattr("socket.create_connection", connect)
    announced = [{"node": ids["first"], "name": "first", "role": "record", "address": "192.0.2.7"}]
    monkeypatch.setattr(
        NodeBrowser, "browse_service", classmethod(lambda cls, kind, timeout=6: announced)
    )
    return fleet


def test_the_backup_of_the_first_node_is_restored_on_the_node_that_holds_it(
    three, monkeypatch, capsys
):
    three.at("first")
    ForgeSettings.update_state(role="record")
    repositories, sha = _build_repositories(three.root)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repositories, True))
    assert ForgeBackup.run() == 0, capsys.readouterr().out
    assert ForgeBackup.status()["sent_to"] == ["second"], "one other node holds the backup"

    three.at("third")
    assert ForgeBackup.latest() is None, "no second copy"
    three.at("second")
    assert ForgeMove.promote(None, yes=True) == 1, "the first node still answers"
    assert "still answers" in capsys.readouterr().out and ForgeSettings.role() is None

    three.up = False
    for name in PEERS:
        three.at(name)
        assert ForgeService.tick() == 0
        assert ForgeSettings.role() is None, "nothing takes over by itself"
    assert three.seen["advertised"] == []
    assert ForgeMove.promote(None, yes=True) == 1, "the third node holds nothing to restore"

    three.at("second")
    assert ForgeMove.promote(None, yes=True) == 0, capsys.readouterr().out
    heads = ForgeBackup.repository_refs(ForgeSettings.data_dir() / "git" / "repositories")
    assert heads is not None and heads["owner/demo"]["refs/heads/main"] == sha
    assert ForgeSettings.role() == "record" and three.seen["advertised"] == ["record"]
    assert ForgeService.primary_refusal() is None, "it starts again after a reboot"
    three.at("first")
    assert (ForgeSettings.data_dir() / "git" / "repositories").is_dir(), "nothing was deleted"


# Copies from the other machine's home, as `scp [-P PORT] -rp HOST.local:PATTERN FOLDER/` does; the
# machine's SSH listens on SSHD_PORT alone.
SCP = """#!/bin/bash
port=22
[[ "$1" == -P ]] && { port=$2; shift 2; }
[[ $port == "${SSHD_PORT:-22}" ]] || { echo "connect to host second.local port $port: refused" >&2; exit 1; }
[[ "$1" == -rp && "$2" == worker@second.local:* ]] || exit 2
[[ "${FAILS:-}" != copy ]] || { echo "lost connection" >&2; exit 1; }
cp -rp "$FLEET"/second/${2#worker@second.local:} "$3"
"""
# The only thing asked of the other machine is that it goes off.
SSH = """#!/bin/bash
port=22
[[ "$1" == -p ]] && { port=$2; shift 2; }
[[ $port == "${SSHD_PORT:-22}" ]] || { echo "connect to host second.local port $port: refused" >&2; exit 255; }
[[ "${FAILS:-}" != shutdown ]] || { echo "sudo: a password is required" >&2; exit 1; }
[[ "$*" == "-t worker@second.local sudo shutdown -h now" ]] && touch "$FLEET/second-is-off"
"""
# Says that the last command was reached; the test then runs the real one.
RAGON_ADMIN = """#!/bin/bash
[[ "$*" == "forge promote" ]] && touch "$FLEET/promote-was-run"
"""
NO_WAIT = "#!/bin/bash\n"


@pytest.fixture
def moved(three, monkeypatch):
    """An updated fleet whose forge 0.9.12 had moved from `first` to `second`; both are on.

    Returns:
        tuple: The fleet, and the commit in the backup that `second` took last.
    """
    monkeypatch.setattr(ForgeService, "host_name", classmethod(lambda cls: "second"))
    here = {"node": three.ids["second"], "name": "second", "address": "192.0.2.8", "user": "worker"}
    monkeypatch.setattr("getpass.getuser", lambda: "worker")  # the account on `second`

    def connect(address, timeout=None, **_):
        """Only the machine that was turned off stops answering."""
        if address[0] == here["address"] and (three.root / "second-is-off").exists():
            raise TimeoutError("no route")
        return SimpleNamespace(close=int)

    monkeypatch.setattr("socket.create_connection", connect)
    first = {"node": three.ids["first"], "name": "first", "address": "192.0.2.7"}
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: [first, here]))
    monkeypatch.setattr(NodeBrowser, "browse_service", classmethod(lambda cls, kind, timeout=6: []))
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: [here]))
    three.at("second")
    repositories, sha = _build_repositories(three.root)
    monkeypatch.setattr(ForgeContainer, "forgejo", _fake_dump(repositories, True))
    assert ForgeBackup.take() is not None
    ForgeSettings.update_state(
        role="record", became_record_at=1, previous_record=three.ids["first"]
    )
    three.at("first")
    ForgeSettings.update_state(role="mirror", record_node=three.ids["second"], record_name="second")
    stand_ins = {"scp": SCP, "ssh": SSH, "ragon-admin": RAGON_ADMIN, "sleep": NO_WAIT}
    for name, script in stand_ins.items():
        program = three.root / "programs" / name
        program.parent.mkdir(exist_ok=True)
        program.write_text(script, encoding="utf-8")
        program.chmod(0o755)
    monkeypatch.setenv("PATH", str(three.root / "programs"), prepend=":")
    monkeypatch.setenv("FLEET", str(three.root))
    return three, sha


def run_forge(*words):
    """Run `ragon-admin forge WORDS` as the command line does."""
    parser = argparse.ArgumentParser()
    ForgeCommand.add_parser(parser.add_subparsers())
    return ForgeCommand.dispatch(parser.parse_args(["forge", *words]))


def confirm(monkeypatch):
    """Put somebody at the terminal who says yes; returns what was asked."""
    asked = []
    monkeypatch.setattr("sys.stdin", SimpleNamespace(isatty=lambda: True))
    monkeypatch.setattr("builtins.input", lambda text: asked.append(text) or "y")
    return asked


def commands_in(said):
    """The commands a message names, each on an indented line of its own."""
    return [line.strip() for line in said.splitlines() if line.startswith("   ")]


def paste(commands):
    """Run a message's commands as a terminal does that they are pasted into."""
    return subprocess.run(
        ["bash", "-c", "\n".join(commands)], capture_output=True, text=True, check=False
    )


def test_a_forge_that_0_9_12_moved_is_handed_over_by_the_commands_every_refusal_names(
    moved, monkeypatch, capsys
):
    fleet, sha = moved
    said = {}
    fleet.at("second")
    ForgeService.rebind()
    said["the update on the node it was moved to"] = capsys.readouterr().out
    assert ForgeMove.promote(None, yes=True) == 1
    said["promote there"] = capsys.readouterr().out
    assert ForgeService.on(show_password=False) == 1
    said["on, there"] = capsys.readouterr().out
    assert run_forge("move", "here") == 2
    said["move there"] = capsys.readouterr().out
    said["status there"] = "\n".join(ForgeCommand.header_lines({}, "record", False))
    fleet.at("first")
    assert ForgeService.on(show_password=False) == 1
    said["on, on the primary"] = capsys.readouterr().out
    assert ForgeMove.promote(None, yes=True) == 1
    said["promote on the primary"] = capsys.readouterr().out
    said["status on the primary"] = "\n".join(ForgeCommand.header_lines({}, "mirror", False))
    assert ForgeSettings.role() == "mirror", "both machines answer, so nothing was restored"

    named = {where: commands_in(text) for where, text in said.items()}
    commands = named["promote on the primary"]
    assert commands and named == dict.fromkeys(said, commands)
    ran = paste(commands)
    assert ran.returncode == 0, ran.stderr
    assert (fleet.root / "second-is-off").exists() and (fleet.root / "promote-was-run").exists()
    assert commands[-1] == "ragon-admin forge promote"
    capsys.readouterr()
    asked = confirm(monkeypatch)
    assert run_forge("promote") == 0, capsys.readouterr().out
    assert len(asked) == 1 and "instead of second" in asked[0]
    assert ForgeSettings.role() == "record" and ForgeService.primary_refusal() is None
    heads = ForgeBackup.repository_refs(ForgeSettings.data_dir() / "git" / "repositories")
    assert heads is not None and heads["owner/demo"]["refs/heads/main"] == sha

    fleet.at("second")
    assert ForgeService.primary_refusal(), "it is no second forge when it is on again"
    assert ForgeBackup.latest() is not None, "nothing was deleted there"


def test_no_other_paired_machine_is_told_to_hand_its_forge_over(moved, capsys):
    fleet, _ = moved
    fleet.at("third")
    ForgeSettings.update_state(role="record")  # the forge of its own, from before it was paired
    ForgeService.rebind()
    assert "stopped" in capsys.readouterr().out
    assert ForgeCommand.header_lines({}, "record", False)[1:] == [f"💡 {PRIMARY_ONLY}"]
    # A former secondary has no word on the machine that it copied from.
    fleet.at("first")
    ForgeSettings.update_state(record_node=fleet.ids["third"])
    assert ForgeMove.promote(None, yes=True) == 1
    assert "holds no backup set" in capsys.readouterr().out
    assert ForgeCommand.header_lines({}, "mirror", False)[1:] == [f"💡 {PRIMARY_ONLY}"]


def test_the_hand_over_restores_the_set_of_the_node_the_forge_was_moved_to(
    moved, monkeypatch, capsys
):
    fleet, sha = moved
    fleet.at("second")
    copied = ForgeBackup.latest()
    assert copied is not None
    fleet.at("first")
    # The primary's own set has a newer name, and lies in a folder outside its disk.
    external = fleet.root / "external"
    external.mkdir()
    ForgeBackup.configure(folder=external)
    newer = external / "forge-29991231-063000"
    shutil.copytree(copied, newer)
    manifest = json.loads((newer / "manifest.json").read_text())
    (newer / "manifest.json").write_text(json.dumps({**manifest, "node": fleet.ids["first"]}))
    assert ForgeBackup.latest() == newer

    (fleet.root / "second-is-off").touch()  # it went off before its set was copied
    assert ForgeMove.promote(None, yes=True) == 1
    said = capsys.readouterr().out
    assert "no backup set of second" in said and len(commands_in(said)) == 3
    assert ForgeSettings.role() == "mirror", "the primary's own old set is not the moved forge"

    assert paste([commands_in(said)[0].removesuffix(" &&")]).returncode == 0
    (fleet.root / "second-is-off").unlink()
    assert ForgeMove.promote(None, yes=True) == 1, "the node the set came from still answers"
    capsys.readouterr()
    (fleet.root / "second-is-off").touch()
    asked = confirm(monkeypatch)
    assert run_forge("promote") == 0, capsys.readouterr().out
    assert copied.name in asked[0] and newer.name not in asked[0]
    heads = ForgeBackup.repository_refs(ForgeSettings.data_dir() / "git" / "repositories")
    assert heads is not None and heads["owner/demo"]["refs/heads/main"] == sha


def test_the_hand_over_uses_the_ssh_port_that_the_node_is_paired_on(moved, monkeypatch, capsys):
    fleet, sha = moved
    for record in NodePairing.paired():
        record["ssh_port"] = 2222
    monkeypatch.setenv("SSHD_PORT", "2222")
    fleet.at("first")
    assert ForgeMove.promote(None, yes=True) == 1
    commands = commands_in(capsys.readouterr().out)
    assert len(commands) == 3
    ran = paste(commands)
    assert ran.returncode == 0 and not ran.stderr, ran.stderr
    assert (fleet.root / "promote-was-run").exists()
    confirm(monkeypatch)
    assert run_forge("promote") == 0, capsys.readouterr().out
    heads = ForgeBackup.repository_refs(ForgeSettings.data_dir() / "git" / "repositories")
    assert heads is not None and heads["owner/demo"]["refs/heads/main"] == sha


@pytest.mark.parametrize("step", ["copy", "shutdown"])
def test_the_hand_over_stops_at_the_step_that_fails(moved, monkeypatch, capsys, step):
    """An older complete set of the same node is here, which a `promote` would restore."""
    fleet, _ = moved
    fleet.at("second")
    older = ForgeBackup.latest()
    fleet.at("first")
    shutil.copytree(older, ForgeBackup.received_dir() / older.name)
    assert ForgeMove.promote(None, yes=True) == 1
    commands = commands_in(capsys.readouterr().out)
    monkeypatch.setenv("FAILS", step)
    paste(commands)
    confirm(monkeypatch)
    if (fleet.root / "promote-was-run").exists():
        run_forge("promote")
    assert ForgeSettings.role() == "mirror", "an older set was restored"
    assert not (fleet.root / "second-is-off").exists(), "the node with the newest set went off"
    assert not (fleet.root / "promote-was-run").exists()


@pytest.mark.parametrize("command", ["promote", "on"])
def test_a_node_that_answers_on_its_paired_ssh_port_alone_is_not_off(
    moved, monkeypatch, capsys, command
):
    fleet, _ = moved
    fleet.at("second")
    newest = ForgeBackup.latest()
    fleet.at("first")
    shutil.copytree(newest, ForgeBackup.received_dir() / newest.name)
    # The pairing remembers an address; only the one that the network says now is asked.
    paired = [{**NodePairing.paired()[0], "address": "192.0.2.99", "ssh_port": 2222}]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: paired))
    asked = []

    def connect(address, timeout=None, **_):
        asked.append(address)
        if address == ("192.0.2.8", 2222):
            return SimpleNamespace(close=int)
        raise TimeoutError("no route")

    monkeypatch.setattr("socket.create_connection", connect)
    if command == "promote":
        assert ForgeMove.promote(None, yes=True) == 1
    else:
        assert ForgeService.on(show_password=False) == 1
    assert "second" in (said := capsys.readouterr().out) and "still answers" in said
    assert ForgeSettings.role() == "mirror"
    assert {host for host, _ in asked} == {"192.0.2.8"}


def test_the_node_the_forge_was_moved_to_says_where_another_ssh_port_is_named(moved, capsys):
    fleet, _ = moved
    fleet.at("second")  # it has no record of the port that the primary reaches it on
    assert ForgeMove.promote(None, yes=True) == 1
    said = capsys.readouterr().out
    first = said.index(commands_in(said)[0])
    assert "another SSH port than 22" in said[:first]
    assert "`ragon-admin forge status` on the primary" in said[:first]


def test_the_hand_over_says_what_access_it_needs_and_that_forge_on_is_not_part_of_it(moved, capsys):
    fleet, _ = moved
    for where in ("first", "second"):
        fleet.at(where)
        assert ForgeMove.promote(None, yes=True) == 1
        said = capsys.readouterr().out
        before = said[: said.index(commands_in(said)[0])]
        assert "your own SSH login" in before and "sudo" in before, where
        assert "Do not run `ragon-admin forge on`" in before, where


def test_a_set_that_is_still_being_copied_is_not_restored(moved, capsys):
    """The copy comes before the node goes off, and until then a second `promote` is refused."""
    fleet, _ = moved
    fleet.at("second")
    source = ForgeBackup.latest()
    fleet.at("first")
    partly = ForgeBackup.received_dir() / source.name
    partly.mkdir(parents=True)
    shutil.copy(source / "manifest.json", partly)
    assert ForgeBackup.latest(fleet.ids["second"]) == partly, "its manifest came first"
    assert ForgeMove.promote(None, yes=True) == 1
    assert "second still answers" in capsys.readouterr().out
    # The machine goes off in the middle of the copy: the set is looked at before anything changes.
    (fleet.root / "second-is-off").touch()
    assert ForgeMove.promote(None, yes=True) == 1
    assert "Restore failed" in capsys.readouterr().out
    assert ForgeSettings.role() == "mirror"
