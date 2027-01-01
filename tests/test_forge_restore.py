"""One command restores the forge on any node that holds its nightly backup.

A role an earlier version stored, a lost primary and another machine's advertisement do not block a
restore the operator asked for. Nothing takes over by itself, and an old first node that still
answers stops the restore. systemd, docker and the network are stand-ins; the backup set, its
restore and the stored state are real.
"""

import errno
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_forge import make_set, repositories  # noqa: F401  (a fixture)
from test_forge_service import finished_setup  # noqa: F401  (a fixture)

from dreamference.forge import ForgeBackup, ForgeContainer, ForgeRepositories, ForgeSettings
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_service import TIMERS, ForgeService
from dreamference.forge.forge_settings import UNIT
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_primary_only import NodePrimaryOnly

NAME = "forge-20151027-063000"
OLD = "old-first-node"


@pytest.fixture
def machine(monkeypatch):
    """A node whose systemd and container obey, with nobody else on the network."""
    seen = {"systemctl": [], "advertised": []}
    NodeIdentity.ensure()

    def systemctl(cls, *arguments):
        seen["systemctl"].append(arguments)
        return subprocess.CompletedProcess(arguments, 0, "", "")

    def nobody(address, timeout=None, **_):
        raise TimeoutError("no route")

    monkeypatch.setattr(ForgeService, "systemctl", classmethod(systemctl))
    monkeypatch.setattr(ForgeService, "install_units", classmethod(lambda cls: None))
    monkeypatch.setattr(
        ForgeService, "advertise", classmethod(lambda cls, role: seen["advertised"].append(role))
    )
    monkeypatch.setattr(ForgeContainer, "wait_until_answering", classmethod(lambda cls, s=0: True))
    monkeypatch.setattr(ForgeContainer, "foreign_refusal", classmethod(lambda cls: ""))
    monkeypatch.setattr(ForgeContainer, "stopped", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(
        ForgeContainer,
        "forgejo",
        classmethod(lambda cls, argv, timeout=300: subprocess.CompletedProcess(argv, 0, "", "")),
    )
    monkeypatch.setattr(ForgeRepositories, "install_hooks", classmethod(lambda cls, **k: None))
    monkeypatch.setattr("socket.create_connection", nobody)
    return seen


@pytest.fixture
def person(monkeypatch, capsys):
    """Somebody at a terminal who answers yes; the questions are kept."""
    asked = []
    monkeypatch.setattr(sys, "stdin", SimpleNamespace(isatty=lambda: True))
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True, raising=False)
    monkeypatch.setattr("builtins.input", lambda prompt="": asked.append(prompt) or "y")
    return asked


def hold_a_set(repositories, node=OLD):  # noqa: F811
    folder = ForgeBackup.received_dir() / NAME
    manifest = make_set(folder, repositories)
    (folder / "manifest.json").write_text(json.dumps({**manifest, "node": node}), encoding="utf-8")


def paired_with(monkeypatch, primary):
    monkeypatch.setattr(NodePrimaryOnly, "primary", classmethod(lambda cls: primary))


def test_a_former_mirror_restores_and_starts_again_on_request(
    machine,
    person,
    repositories,  # noqa: F811
    capsys,
):
    hold_a_set(repositories)
    ForgeSettings.update_state(role="mirror", record_node=OLD)
    assert ForgeMove.promote(None) == 0, capsys.readouterr().out
    assert ForgeSettings.role() == "record" and "record_node" not in ForgeSettings.state()
    assert machine["advertised"] == ["record"]
    assert ForgeService.primary_refusal() is None


def test_a_restored_forge_that_starts_late_is_the_forge_with_its_timers(
    machine,
    person,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    hold_a_set(repositories)
    monkeypatch.setattr(ForgeContainer, "wait_until_answering", classmethod(lambda cls, s=0: False))
    assert ForgeMove.promote(None) == 1, "it does not answer yet"
    assert ForgeSettings.role() == "record", "the set is in place"
    assert ("enable", "--now", *TIMERS) in machine["systemctl"], "its nightly backup is on"
    said = capsys.readouterr().out
    assert "this node is the forge now" in said and "did not start" in said
    assert machine["advertised"] == [], "its push hooks are not in place yet"
    assert "not announced" in said and "`ragon-admin forge on`" in said


@pytest.mark.parametrize("broken", ["timers", "container", "refs"])
def test_a_restored_forge_that_runs_is_the_forge_whatever_fails_after_its_start(
    machine,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
    broken,
):
    hold_a_set(repositories)
    if broken == "timers":
        obey = ForgeService.systemctl
        monkeypatch.setattr(
            ForgeService,
            "systemctl",
            classmethod(
                lambda cls, *a: (
                    subprocess.CompletedProcess(a, 1, "", "") if TIMERS[0] in a else obey(*a)
                )
            ),
        )
    elif broken == "container":
        monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: False))
    else:
        # The set is whole when it is unpacked; a ref differs once the forge runs on it.
        found = iter([[], ["a/b refs/heads/main"]])
        monkeypatch.setattr(ForgeBackup, "compare", classmethod(lambda cls, m, d: next(found)))
    assert ForgeMove.promote(None, yes=True) == 1
    assert ForgeSettings.role() == "record" and ForgeSettings.enabled()
    said = capsys.readouterr().out
    why = {"timers": "timers did not start", "container": "does not run", "refs": "1 refs differ"}
    assert why[broken] in said
    assert "is in place and this node is the forge now" in said and "Restore failed" not in said
    assert "`ragon-admin forge on`" in said and machine["advertised"] == []


def test_a_forge_switched_off_while_it_is_restored_is_not_called_the_forge(
    machine,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    hold_a_set(repositories)

    def switched_off(cls, seconds=0):
        ForgeSettings.set_enabled(False)
        return True

    monkeypatch.setattr(ForgeContainer, "wait_until_answering", classmethod(switched_off))
    assert ForgeMove.promote(None, yes=True) == 1
    said = capsys.readouterr().out
    assert "switched off" in said and "this node is the forge now" not in said
    assert machine["systemctl"][-1][:2] == ("disable", "--now"), "its timers stay off"


@pytest.mark.parametrize("refused", ["admin-token", "state.json"])
def test_a_restore_that_cannot_write_its_settings_puts_the_node_back(
    machine,
    person,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
    refused,
):
    hold_a_set(repositories)
    secrets = {"owner-password": "of-the-set", "admin-token": "of-the-set"}
    held = ForgeBackup.received_dir() / NAME / "secrets.json"
    held.write_text(json.dumps(secrets), encoding="utf-8")
    ForgeSettings.update_state(role="mirror", record_node=OLD)
    ForgeSettings.set_enabled(False)
    ForgeSettings.write_secret("owner-password", "of-this-node")
    data = ForgeSettings.data_dir()
    data.mkdir(parents=True)
    (data / "old").write_text("before", encoding="utf-8")
    state = ForgeSettings.state()
    actual = ForgeSettings.write_secret

    def full_disk(cls, name, value):
        if name == refused:
            raise OSError(errno.ENOSPC, "No space left on device")
        return actual(name, value)

    monkeypatch.setattr(ForgeSettings, "write_secret", classmethod(full_disk))
    assert ForgeMove.promote(None) == 1
    assert "No space left on device" in capsys.readouterr().out
    assert [item.name for item in data.iterdir()] == ["old"], "the old data is back"
    assert [item.name for item in data.parent.glob("data.*")] == []
    assert ForgeSettings.state() == state and not ForgeSettings.enabled()
    assert ForgeSettings.read_secret("owner-password") == "of-this-node"
    assert ForgeSettings.read_secret("admin-token") is None
    assert machine["systemctl"][-1] == ("start", UNIT), "the forge of before runs again"
    assert machine["advertised"] == []


@pytest.mark.parametrize("during", ["stop", "unpack", "swap", "state"])
def test_a_restore_that_is_interrupted_puts_the_node_back(
    machine,
    repositories,  # noqa: F811
    monkeypatch,
    during,
):
    hold_a_set(repositories)
    ForgeSettings.update_state(role="mirror", record_node=OLD)
    ForgeSettings.write_secret("owner-password", "of-this-node")
    data = ForgeSettings.data_dir()
    data.mkdir(parents=True)
    (data / "old").write_text("before", encoding="utf-8")
    state = ForgeSettings.state()

    def interrupted(*_, **__):
        raise KeyboardInterrupt

    owner, step = {
        "stop": (ForgeContainer, "stopped"),
        "unpack": (ForgeBackup, "compare"),  # the unpacked set is whole and not in place yet
        "swap": (ForgeBackup, "restore_secrets"),
        "state": (ForgeSettings, "update_state"),
    }[during]
    monkeypatch.setattr(owner, step, classmethod(interrupted))
    with pytest.raises(KeyboardInterrupt):
        ForgeMove.promote(None, yes=True)
    assert [item.name for item in data.iterdir()] == ["old"], "the data of before is in place"
    assert [item.name for item in data.parent.glob("data.*")] == []
    assert ForgeSettings.state() == state
    assert ForgeSettings.read_secret("owner-password") == "of-this-node"
    assert machine["systemctl"][-1] == ("start", UNIT), "the forge of before runs again"


def test_a_restore_that_is_interrupted_while_it_waits_starts_nothing(
    machine,
    repositories,  # noqa: F811
    monkeypatch,
):
    hold_a_set(repositories)

    def interrupted(cls):
        raise KeyboardInterrupt

    monkeypatch.setattr(ForgeSettings, "state_lock", classmethod(interrupted))
    with pytest.raises(KeyboardInterrupt):
        ForgeMove.promote(None, yes=True)
    assert machine["systemctl"] == [], "whoever holds the lock may be moving the data"


def test_turning_the_forge_on_by_hand_starts_a_former_mirror(finished_setup, monkeypatch, capsys):  # noqa: F811
    monkeypatch.setattr(ForgeContainer, "fetch_refusal", classmethod(lambda cls: None))
    ForgeSettings.update_state(role="mirror", record_node=OLD, record_name="first")
    ForgeService.start_units()
    assert ForgeSettings.role() == "mirror" and finished_setup["hooks"] == [], "never by itself"
    assert ForgeService.on(show_password=False) == 0, capsys.readouterr().out
    assert ForgeSettings.role() == "record" and "record_node" not in ForgeSettings.state()
    assert finished_setup["advertised"][-1] == "record"


def test_turning_the_forge_on_is_refused_while_the_old_first_node_answers(
    finished_setup,  # noqa: F811
    monkeypatch,
    capsys,
):
    monkeypatch.setattr(ForgeContainer, "fetch_refusal", classmethod(lambda cls: None))
    monkeypatch.setattr(
        NodeBrowser,
        "browse_service",
        classmethod(
            lambda cls, kind, timeout=6: [{"node": OLD, "role": "record", "address": "192.0.2.7"}]
        ),
    )
    monkeypatch.setattr("socket.create_connection", lambda *a, **k: SimpleNamespace(close=int))
    ForgeSettings.update_state(role="mirror", record_node=OLD, record_name="first")
    assert ForgeService.on(show_password=False) == 1
    assert "first" in capsys.readouterr().out and ForgeSettings.role() == "mirror"
    assert finished_setup["hooks"] == []


def test_the_paired_node_that_holds_the_backup_restores_and_stays_the_forge(
    machine,
    person,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    hold_a_set(repositories)
    paired_with(monkeypatch, OLD)
    assert ForgeMove.promote(None) == 0, capsys.readouterr().out
    assert len(person) == 1 and OLD in person[0], "asked once, naming the old first node"
    assert ForgeSettings.role() == "record" and ForgeSettings.enabled()
    assert ForgeSettings.state()["previous_record"] == OLD
    machine["systemctl"].clear()

    def host_docker(cls, arguments, timeout):
        assert arguments[:3] == ["inspect", "--type", "container"]
        return subprocess.CompletedProcess(
            arguments, 0, "host-container\ntrue\n/foreign/data\n", ""
        )

    monkeypatch.setattr(ForgeContainer, "docker", classmethod(host_docker))
    ForgeService.rebind()
    ForgeService.start_units()
    assert not any("disable" in call for call in machine["systemctl"]), "it is not retired again"
    paired_with(monkeypatch, "")
    assert ForgeService.primary_refusal() is None, "a damaged key does not stop the only forge"
    paired_with(monkeypatch, "another-primary")
    assert ForgeService.primary_refusal(), "a new pairing makes it a plain paired node"


def test_a_restore_is_refused_while_the_old_first_node_answers(
    machine,
    person,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    hold_a_set(repositories)
    found = [{"node": OLD, "name": "workshop", "role": "record", "address": "192.0.2.7"}]
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: found))
    for alive in (lambda *a, **k: SimpleNamespace(close=int), refuses_the_port):
        monkeypatch.setattr("socket.create_connection", alive)
        assert ForgeMove.promote(None) == 1
        said = capsys.readouterr().out
        assert "workshop" in said and "still answers" in said
    assert person == [] and ForgeSettings.role() is None and machine["systemctl"] == []


def refuses_the_port(*_, **__):
    raise ConnectionRefusedError("the machine is up, the port is closed")


def test_a_stale_advertisement_and_another_fleet_do_not_stop_a_restore(
    machine,
    person,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    hold_a_set(repositories)
    stale = {"node": OLD, "name": "workshop", "role": "record", "address": "192.0.2.7"}
    other = {"node": "stranger", "name": "x", "role": "record", "address": "192.0.2.8"}
    monkeypatch.setattr(
        NodeBrowser, "browse_service", classmethod(lambda cls, kind, timeout=6: [other, stale])
    )

    def connect(address, timeout=None, **_):
        if address[0] == "192.0.2.8":
            return SimpleNamespace(close=int)
        raise TimeoutError("no route")

    monkeypatch.setattr("socket.create_connection", connect)
    assert ForgeMove.promote(None) == 0, capsys.readouterr().out
    assert len(person) == 1 and "workshop" in person[0]


def test_a_restore_needs_a_yes_and_an_unattended_one_needs_the_flag(
    machine,
    person,
    repositories,  # noqa: F811
    monkeypatch,
    capsys,
):
    import argparse

    from dreamference.forge.forge_command import ForgeCommand

    hold_a_set(repositories)
    monkeypatch.setattr("builtins.input", lambda prompt="": "")
    assert ForgeMove.promote(None) == 1 and ForgeSettings.role() is None
    monkeypatch.setattr(sys, "stdin", SimpleNamespace(isatty=lambda: False))
    monkeypatch.setattr("builtins.input", lambda prompt="": pytest.fail("it must not block"))
    capsys.readouterr()
    assert ForgeMove.promote(None) == 1 and ForgeSettings.role() is None
    assert "--yes" in capsys.readouterr().out and machine["systemctl"] == []
    parser = argparse.ArgumentParser()
    ForgeCommand.add_parser(parser.add_subparsers())
    assert ForgeCommand.dispatch(parser.parse_args(["forge", "promote", "--yes"])) == 0
    assert ForgeSettings.role() == "record"


def test_a_paired_node_without_a_backup_points_to_the_node_that_holds_one(
    machine,
    person,
    monkeypatch,
    capsys,
):
    paired_with(monkeypatch, OLD)
    assert ForgeMove.promote(None) == 1
    said = capsys.readouterr().out
    assert "holds no backup set" in said and "ragon-admin forge promote" in said
    assert person == [] and machine["systemctl"] == []


def test_the_admin_page_restores_without_a_second_question():
    from dreamference.admin.runner import ALWAYS_ON

    assert ALWAYS_ON["forge.promote"] == ("yes",)


def test_a_primary_that_sees_another_forge_sets_its_own_up(finished_setup, monkeypatch):  # noqa: F811
    seen = [{"node": "secondary", "name": "b", "role": "record", "address": "192.0.2.9"}]
    monkeypatch.setattr(
        NodeBrowser, "browse_service", classmethod(lambda cls, kind, timeout=6: seen)
    )
    assert not NodePrimaryOnly.on()
    assert ForgeService.setup(show_password=False) is True
    assert ForgeSettings.role() == "record" and finished_setup["advertised"] == ["record"]


def test_an_update_tells_once_that_the_copy_stopped_and_stays(machine, monkeypatch, capsys):
    data = ForgeSettings.data_dir() / "git"
    data.mkdir(parents=True)
    ForgeSettings.update_state(role="mirror", record_node=OLD)
    paired_with(monkeypatch, OLD)
    assert ForgeService.tick() == 0
    assert "stopped" not in capsys.readouterr().out, "the timer's output reaches nobody"
    ForgeService.rebind()
    said = capsys.readouterr().out
    assert "stopped" in said and "Nothing was deleted" in said and data.is_dir()
    ForgeService.rebind()
    assert "Nothing was deleted" not in capsys.readouterr().out


# -- a restore that a power cut or a kill breaks off ------------------------------------------------


requires_fork = pytest.mark.xfail(
    sys.platform == "win32",
    raises=AttributeError,
    strict=True,
    reason="bug #7258: native Windows has no os.fork",
)


# The exit code of a process that ends as in a power cut, without any clean-up.
CUT = 137


@pytest.fixture
def broken_off(machine, repositories, monkeypatch):  # noqa: F811
    """Break the restore off in this node's forge, then start its unit; see what the start finds."""
    hold_a_set(repositories)
    ForgeSettings.update_state(role="record")
    ForgeSettings.write_secret("owner-password", "of-this-node")
    data = ForgeSettings.data_dir()
    (data / "git" / "repositories").mkdir(parents=True)
    (data / "old").write_text("before", encoding="utf-8")
    monkeypatch.setattr(ForgeContainer, "prepare_start", lambda: None)
    monkeypatch.setattr(ForgeContainer, "ensure_network", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeContainer, "ensure_image", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeService, "run_arguments", classmethod(lambda cls: ["docker"]))

    def found():
        return {
            "old": (data / "old").is_file(),
            "restored": (data / "git" / "repositories" / "owner" / "demo.git").is_dir(),
            "password": ForgeSettings.read_secret("owner-password"),
        }

    def cut(at):
        replace, write_secret = Path.replace, ForgeSettings.write_secret

        def rename(self, target):
            moved = {"data": "before the renames", "data.restoring": "between the renames"}
            if moved.get(self.name.split("-")[0]) == at:
                os._exit(CUT)
            return replace(self, target)

        def write(cls, name, value):
            if at == "after the renames" and name == "owner-password":
                os._exit(CUT)
            return write_secret(name, value)

        with monkeypatch.context() as patch:
            patch.setattr(Path, "replace", rename)
            patch.setattr(ForgeSettings, "write_secret", classmethod(write))
            # A process of its own: an exception would still run the clean-up of a Ctrl-C.
            child = os.fork()
            if not child:
                try:
                    ForgeMove.restore_here(ForgeBackup.received_dir() / NAME, None)
                finally:
                    os._exit(1)
            assert os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) == CUT

    def start():
        starts = []
        monkeypatch.setattr("os.execvp", lambda *_: starts.append(found()))
        ForgeService.run()
        return starts

    return SimpleNamespace(cut=cut, start=start, data=data)


def beside(data, kind):
    return [item for item in data.parent.iterdir() if item.name.startswith(f"data.{kind}-")]


RESTORED = {"old": False, "restored": True, "password": "p" * 24}
FORMER = {"old": True, "restored": False, "password": "of-this-node"}


@pytest.mark.parametrize("prepared", [False, True])
@pytest.mark.parametrize("at", ["before the renames", "between the renames", "after the renames"])
@requires_fork
def test_interrupted_swap_finishes_move(broken_off, at, prepared):
    broken_off.cut(at)
    if prepared:
        # `forge on` writes its units first, which makes the data folder.
        (ForgeSettings.make_private_dirs() / "ragon").mkdir(exist_ok=True)
    assert broken_off.start() == [RESTORED]
    (aside,) = beside(broken_off.data, "before")
    assert (aside / "old").read_text(encoding="utf-8") == "before"
    assert beside(broken_off.data, "restoring") == []
    ForgeSettings.write_secret("owner-password", "changed-since")
    assert broken_off.start() == [{**RESTORED, "password": "changed-since"}], "it is done once"


@pytest.mark.parametrize(
    ("at", "former_role", "fail_recovery"),
    [
        ("before the role", None, False),
        ("before the role", "mirror", False),
        ("before enabling", None, False),
        ("before enabling", None, True),
    ],
)
@requires_fork
def test_interrupted_restore_finishes_role_and_config(
    broken_off, monkeypatch, at, former_role, fail_recovery
):
    monkeypatch.delenv("DREAMFERENCE_FORGE", raising=False)
    ForgeSettings.update_state(role=former_role)
    ForgeSettings.set_enabled(False)
    update_state = ForgeSettings.update_state

    def cut_before_role(cls, **changes):
        if changes.get("role") == "record":
            os._exit(CUT)
        return update_state(**changes)

    def cut_before_enabling(cls, enabled):
        os._exit(CUT)

    with monkeypatch.context() as patch:
        if at == "before the role":
            patch.setattr(ForgeSettings, "update_state", classmethod(cut_before_role))
        else:
            patch.setattr(ForgeSettings, "set_enabled", classmethod(cut_before_enabling))
        broken_off.cut(at)
    assert (broken_off.data / "git" / "repositories" / "owner" / "demo.git").is_dir()
    assert ForgeSettings.role() == (former_role if at == "before the role" else "record")
    assert not ForgeSettings.enabled() and ForgeBackup.swap_pending()

    if fail_recovery:

        def refused(cls, enabled):
            raise OSError(errno.EIO, "cannot persist the forge switch")

        with monkeypatch.context() as patch:
            patch.setattr(ForgeSettings, "set_enabled", classmethod(refused))
            assert broken_off.start() == []
        assert ForgeBackup.swap_pending(), "startup retired a journal with settings still pending"

    assert broken_off.start() == [RESTORED]
    assert ForgeSettings.role() == "record" and ForgeSettings.enabled()
    assert not ForgeBackup.swap_pending()


@pytest.mark.parametrize("prepared", [False, True])
@requires_fork
def test_interrupted_swap_restores_former_directory(broken_off, prepared):
    broken_off.cut("between the renames")
    for building in beside(broken_off.data, "restoring"):
        shutil.rmtree(building)
    if prepared:
        (ForgeSettings.make_private_dirs() / "ragon").mkdir(exist_ok=True)
    assert broken_off.start() == [FORMER]
    assert beside(broken_off.data, "before") == []
    assert broken_off.start() == [FORMER]


@requires_fork
def test_a_swap_that_cannot_be_settled_keeps_the_forge_stopped(broken_off, monkeypatch, capsys):
    broken_off.cut("between the renames")

    def refused(self, target):
        raise OSError(errno.EIO, "Input/output error")

    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", refused)
        assert broken_off.start() == []
    assert "Input/output error" in capsys.readouterr().err
    assert broken_off.start() == [RESTORED], "the next start tries again"


@requires_fork
def test_a_second_restore_first_settles_the_one_that_was_broken_off(broken_off, monkeypatch):
    broken_off.cut("between the renames")
    seen = []

    def watched(cls, folder, target):
        seen.append((broken_off.data / "git" / "repositories" / "owner" / "demo.git").is_dir())
        raise RuntimeError("the second set is damaged")

    monkeypatch.setattr(ForgeBackup, "unpack", classmethod(watched))
    assert ForgeBackup.install_data(ForgeBackup.received_dir() / NAME) == (None, None)
    assert seen == [True], "the forge's data folder was missing"
    assert broken_off.start() == [RESTORED]


def test_a_restore_that_was_put_back_is_not_finished_later(broken_off, monkeypatch):
    replace = Path.replace

    def refused(self, target):
        if self.name.startswith("data.restoring-"):
            raise OSError(errno.EIO, "Input/output error")
        return replace(self, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", refused)
        result = ForgeMove.restore_here(ForgeBackup.received_dir() / NAME, None)
    assert not result["ok"] and "as it was" in result["error"]
    assert broken_off.start() == [FORMER]
    assert beside(broken_off.data, "restoring") == beside(broken_off.data, "before") == []


@pytest.mark.parametrize("prepared", [False, True])
@requires_fork
def test_interrupted_rollback_puts_former_data_back_before_start(broken_off, monkeypatch, prepared):
    data = broken_off.data
    aside = data.with_name("data.before-20151027-063000")
    data.replace(aside)
    (data / "git" / "repositories" / "owner" / "demo.git").mkdir(parents=True)
    replace = Path.replace

    def cut(path, target):
        if path == aside and target == data:
            os._exit(CUT)
        return replace(path, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", cut)
        child = os.fork()
        if not child:
            try:
                ForgeBackup.put_data_back(aside)
            finally:
                os._exit(1)
        assert os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) == CUT

    assert not data.exists(), "the rollback was interrupted between its two renames"
    if prepared:
        (ForgeSettings.make_private_dirs() / "ragon").mkdir(exist_ok=True)
    assert broken_off.start() == [FORMER]
    assert not aside.exists()
    assert broken_off.start() == [FORMER]


@pytest.mark.parametrize("fills_at", ["write_secret", "update_state"])
def test_a_rollback_works_on_a_full_disk(broken_off, monkeypatch, fills_at):
    full = []
    write_text = Path.write_text

    def fills(cls, *_, **__):
        full.append(fills_at)
        raise OSError(errno.ENOSPC, "No space left on device")

    def write(path, *args, **kwargs):
        if full:
            raise OSError(errno.ENOSPC, "No space left on device")
        return write_text(path, *args, **kwargs)

    with monkeypatch.context() as patch:
        # The set's data is in place by then; a full disk still allows renames.
        patch.setattr(ForgeSettings, fills_at, classmethod(fills))
        patch.setattr(Path, "write_text", write)
        result = ForgeMove.restore_here(ForgeBackup.received_dir() / NAME, None)
    assert full and not result["ok"] and "as it was" in result["error"]
    assert (broken_off.data / "old").is_file(), "the data of before is back"
    assert broken_off.start() == [FORMER], "the next start does not finish the failed restore"
    assert beside(broken_off.data, "before") == beside(broken_off.data, "undone") == []


@pytest.mark.parametrize("fault", [errno.ENOSPC, errno.EIO])
@pytest.mark.parametrize("fills_at", ["write_secret", "update_state"])
@requires_fork
def test_a_rollback_that_cannot_write_and_is_cut_off_is_finished(
    broken_off, monkeypatch, fills_at, fault
):
    failed = []
    write_text, replace = Path.write_text, Path.replace

    def fails(cls, *_, **__):
        failed.append(fills_at)
        raise OSError(fault, os.strerror(fault))

    def write(path, *args, **kwargs):
        if failed:
            raise OSError(fault, os.strerror(fault))
        return write_text(path, *args, **kwargs)

    def rename(path, target):
        if failed and path.name.startswith("data.before-"):
            os._exit(CUT)
        return replace(path, target)

    with monkeypatch.context() as patch:
        patch.setattr(ForgeSettings, fills_at, classmethod(fails))
        patch.setattr(Path, "write_text", write)
        patch.setattr(Path, "replace", rename)
        child = os.fork()
        if not child:
            try:
                ForgeMove.restore_here(ForgeBackup.received_dir() / NAME, None)
            finally:
                os._exit(1)
        assert os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) == CUT

    assert not broken_off.data.exists(), "the rollback was cut between its two renames"
    assert broken_off.start() == [FORMER], "the data and the settings of before are back"
    assert beside(broken_off.data, "before") == beside(broken_off.data, "undone") == []
    assert list(broken_off.data.parent.glob("restore-journal*")) == []


@pytest.fixture
def fails_late(broken_off, monkeypatch):
    """Let the restore fail at its last write, with the secrets and the role changed by then."""
    secrets = ForgeBackup.received_dir() / NAME / "secrets.json"
    secrets.write_text(
        json.dumps({"owner-password": "p" * 24, "admin-token": "of-the-set"}), encoding="utf-8"
    )
    former = ForgeSettings.state()

    def fails(cls, enabled):
        assert ForgeSettings.read_secret("admin-token") and ForgeSettings.state() != former
        raise OSError(errno.ENOSPC, "No space left on device")

    def as_before():
        assert ForgeSettings.state() == former
        assert ForgeSettings.read_secret("admin-token") is None
        for kind in ("before", "undone", "restoring"):
            assert beside(broken_off.data, kind) == []
        assert list(broken_off.data.parent.glob("restore-journal*")) == []
        assert list(ForgeSettings.secrets_dir().glob(".before-restore*")) == []

    monkeypatch.setattr(ForgeSettings, "set_enabled", classmethod(fails))
    return as_before


@pytest.mark.parametrize("put_back", [0, 1])
@requires_fork
def test_a_rollback_cut_off_among_the_settings_is_finished(
    broken_off, fails_late, monkeypatch, put_back
):
    replace = Path.replace
    done = []

    def rename(path, target):
        if path.parent.name.startswith(".before-restore"):
            if len(done) == put_back:
                os._exit(CUT)
            done.append(path)
        return replace(path, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", rename)
        child = os.fork()
        if not child:
            try:
                ForgeMove.restore_here(ForgeBackup.received_dir() / NAME, None)
            finally:
                os._exit(1)
        assert os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) == CUT

    assert broken_off.start() == [FORMER], "the data and the settings of before are back"
    fails_late()
    ForgeSettings.write_secret("owner-password", "changed-since")
    assert broken_off.start() == [{**FORMER, "password": "changed-since"}], "it is done once"


@pytest.mark.parametrize("setting", ["owner-password", "state.json"])
def test_a_setting_that_cannot_be_put_back_keeps_the_forge_stopped(
    broken_off, fails_late, monkeypatch, capsys, setting
):
    replace = Path.replace

    def refused(path, target):
        if path.parent.name.startswith(".before-restore") and Path(target).name == setting:
            raise OSError(errno.EIO, "Input/output error")
        return replace(path, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "replace", refused)
        result = ForgeMove.restore_here(ForgeBackup.received_dir() / NAME, None)
        assert broken_off.start() == [], "the former data must not run with the set's settings"
    assert not result["ok"] and "as it was" not in result["error"]
    assert "Input/output error" in capsys.readouterr().err
    assert broken_off.start() == [FORMER], "the next start puts the rest back"
    fails_late()
