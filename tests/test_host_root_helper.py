"""The node's root helper: the one command a role node's sudoers lets its user run without a password.

`ragon-admin node provision --role` used to allow `systemctl`, `apt-get`, `apt` and `docker` with
any arguments, which is root to anyone with the node user's shell. The helper does host setup's
automated fixes and nothing else; these tests run the rendered script as the test's own user, so
every refusal is checked before it would ask for root, and nothing here runs sudo or writes /etc.
"""

import json
import os
import subprocess
from pathlib import Path

import pytest

from dreamference.vllm_server import host_safety_setup
from dreamference.vllm_server.host_root_helper import HELPER_PATH, VERBS, HostRootHelper
from dreamference.vllm_server.host_safety_setup import HostSafetySetup
from tests.test_release_install import host as release_host  # noqa: F401

pytestmark = pytest.mark.skipif(os.geteuid() == 0, reason="the helper would really run as root")


@pytest.fixture
def machine(request):
    """The host stubs of the release install tests: what host setup reads, set per test."""
    return request.getfixturevalue("release_host")


@pytest.fixture
def helper(tmp_path):
    path = tmp_path / "ragon-node-root"
    path.write_text(HostRootHelper.render())

    def run(*argv):
        return subprocess.run(
            ["sh", str(path), *argv], capture_output=True, text=True, timeout=10, check=False
        )

    return run


def test_the_helper_is_a_plain_shell_script_with_its_own_path(tmp_path):
    text = HostRootHelper.render()
    assert text.startswith("#!/bin/sh\n")
    assert "\nset -eu\n" in text and "\nPATH=/usr/sbin:/usr/bin:/sbin:/bin\n" in text
    path = tmp_path / "helper"
    path.write_text(text)
    assert subprocess.run(["sh", "-n", str(path)], check=False).returncode == 0
    assert HELPER_PATH == "/usr/local/sbin/ragon-node-root"


@pytest.mark.parametrize(
    "argv",
    [
        [],
        ["unknown"],
        ["sh"],
        ["sysstat", "extra"],
        ["swap", "/etc/passwd"],
        ["sysctl"],
        ["sysctl", "kernel.core_pattern"],
        ["sysctl", "vm.min_free_kbytes", "1"],
        ["sysctl", "vm.min_free_kbytes=1"],
        ["docker-group", "root"],
        ["bwrap-profile", "/tmp/x"],
    ],
)
def test_the_helper_refuses_what_it_does_not_know_before_it_asks_for_root(helper, argv):
    result = helper(*argv)
    assert result.returncode == 2, result.stderr
    assert "usage:" in result.stderr and "must run as root" not in result.stderr


@pytest.mark.parametrize("verb", VERBS)
def test_every_verb_it_knows_needs_root(helper, verb):
    argv = [verb, "vm.min_free_kbytes"] if verb == "sysctl" else [verb]
    result = helper(*argv)
    assert result.returncode == 1 and "must run as root" in result.stderr, result.stderr


def test_every_fix_host_setup_hands_the_helper_is_a_verb_it_knows(machine, helper, monkeypatch):
    machine.update(
        sar=False,
        oom_problem="no handler",
        earlyoom=None,
        swap_gb=8.0,
        areas=[{"name": "/swap.img", "type": "file", "size_gb": 8.0, "used_gb": 0.5}],
        sysctl={"vm.min_free_kbytes": 45_056, "vm.watermark_scale_factor": 10},
        docker_access=False,
    )
    steps = HostSafetySetup.steps()
    handed = [argv for step in steps for argv in step.get("helper", [])]
    assert ["sysstat"] in handed and ["earlyoom"] in handed and ["swap"] in handed
    assert ["sysctl", "vm.min_free_kbytes"] in handed and ["docker-group"] in handed
    for argv in handed:
        result = helper(*argv)
        assert result.returncode == 1 and "must run as root" in result.stderr, (argv, result.stderr)


def test_host_setup_runs_its_fixes_through_the_helper_when_that_is_all_sudo_allows(
    machine, monkeypatch, capsys
):
    machine["sysctl"]["vm.watermark_scale_factor"] = 10
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: False, raising=False)
    monkeypatch.setattr(HostSafetySetup, "helper_works", classmethod(lambda cls: True))
    ran = []

    def fake_run(command, **kwargs):
        ran.append(command)
        machine["sysctl"]["vm.watermark_scale_factor"] = 200
        return subprocess.CompletedProcess(command, 0, "done\n")

    monkeypatch.setattr(host_safety_setup.subprocess, "run", fake_run)
    assert HostSafetySetup.setup(yes=True) is True
    assert ran == [["sudo", "-n", HELPER_PATH, "sysctl", "vm.watermark_scale_factor"]]


def test_a_fix_the_helper_does_not_do_is_left_for_a_terminal(machine, monkeypatch, capsys):
    monkeypatch.setattr(
        HostSafetySetup,
        "_wifi_step",
        classmethod(lambda cls: {"name": "wifi", "why": "it sleeps", "commands": [["nmcli", "x"]]}),
    )
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: False, raising=False)
    monkeypatch.setattr(HostSafetySetup, "helper_works", classmethod(lambda cls: True))
    monkeypatch.setattr(
        host_safety_setup.subprocess, "run", lambda *a, **k: pytest.fail("nothing may run")
    )
    assert HostSafetySetup.setup(yes=True) is False
    assert "ragon-admin host setup` in a terminal" in capsys.readouterr().out


def test_only_host_setup_falls_back_to_the_helper(monkeypatch):
    monkeypatch.setattr(host_safety_setup.sys.stdin, "isatty", lambda: False, raising=False)
    monkeypatch.setattr(HostSafetySetup, "helper_works", classmethod(lambda cls: True))
    assert HostSafetySetup.root_mode(yes=True) is None
    assert HostSafetySetup.root_mode(yes=True, helper=True) == "helper"
    monkeypatch.setattr(HostSafetySetup, "passwordless_sudo", classmethod(lambda cls: True))
    assert HostSafetySetup.root_mode(yes=True, helper=True) == "sudo -n"


# T13 of the Admin spec (row A6): `ragon-admin host root-helper install|remove|status`. The files go
# into the test's own folders, owned by the test's user in place of root, and every `sudo -n`,
# `sh -n` and `visudo -cf` is a recorder: nothing here runs sudo or writes /etc.


@pytest.fixture
def install_root(tmp_path, monkeypatch):

    sbin, sudoers_d = tmp_path / "sbin", tmp_path / "sudoers.d"
    for folder in (sbin, sudoers_d):
        folder.mkdir(mode=0o755)
        folder.chmod(0o755)
    monkeypatch.setattr(HostRootHelper, "helper_path", str(sbin / "ragon-node-root"))
    monkeypatch.setattr(HostRootHelper, "sudoers_path", str(sudoers_d / "ragon-agents"))
    monkeypatch.setattr(HostRootHelper, "root_uid", os.getuid())
    monkeypatch.setattr(HostRootHelper, "root_gid", os.getgid())
    calls, answers = [], {}

    def recorder(argv, **kwargs):
        calls.append(list(argv))
        assert "input" not in kwargs, "nothing is ever typed into a root command"
        code = answers.get(argv[0], 0)
        return subprocess.CompletedProcess(argv, code, "", "" if code == 0 else "parse error\n")

    monkeypatch.setattr(subprocess, "run", recorder)
    return {"sbin": sbin, "sudoers.d": sudoers_d, "calls": calls, "answers": answers}


def _cli(argv, monkeypatch, euid=0, sudo_user="agent", platform="linux"):
    import argparse
    import sys

    from dreamference.cli.host_root_helper_cmds import HostRootHelperCommand

    monkeypatch.setattr(os, "geteuid", lambda: euid)
    monkeypatch.setattr(sys, "platform", platform)
    if sudo_user is None:
        monkeypatch.delenv("SUDO_USER", raising=False)
    else:
        monkeypatch.setenv("SUDO_USER", sudo_user)
    parser = argparse.ArgumentParser()
    HostRootHelperCommand.add_parser(parser.add_subparsers(dest="host_command"))
    return HostRootHelperCommand.run(parser.parse_args(["root-helper", *argv]))


def test_the_install_path_names_the_drop_in_the_role_run_names():
    from dreamference.node.node_role_provisioner import SUDOERS_PATH as ROLE_SUDOERS
    from dreamference.vllm_server.host_root_helper import SUDOERS_PATH

    assert SUDOERS_PATH == ROLE_SUDOERS == HostRootHelper.sudoers_path
    assert HostRootHelper.helper_path == HELPER_PATH


def test_install_writes_the_helper_then_the_drop_in_each_checked_before_it_is_in_place(
    install_root, monkeypatch, capsys
):
    from dreamference.node.node_role_provisioner import NodeRoleProvisioner

    assert _cli(["install"], monkeypatch) == 0
    helper = install_root["sbin"] / "ragon-node-root"
    drop_in = install_root["sudoers.d"] / "ragon-agents"
    assert helper.read_text() == HostRootHelper.render()
    assert helper.stat().st_mode & 0o7777 == 0o755
    assert drop_in.read_text() == NodeRoleProvisioner.render_sudoers("agent")
    assert drop_in.stat().st_mode & 0o7777 == 0o440
    # The checks ran on the staged copies, the helper's first; nothing staged is left behind.
    assert [call[:-1] for call in install_root["calls"]] == [
        ["/bin/sh", "-n"],
        ["/usr/sbin/visudo", "-cf"],
    ]
    assert all(Path(call[-1]).name.startswith(".") for call in install_root["calls"])
    assert sorted(p.name for p in install_root["sudoers.d"].iterdir()) == ["ragon-agents"]
    assert "Installed" in capsys.readouterr().out
    # A second run finds both as rendered and writes nothing.
    install_root["calls"].clear()
    assert _cli(["install"], monkeypatch) == 0
    assert install_root["calls"] == []
    assert "already installed" in capsys.readouterr().out


def test_a_drop_in_visudo_refuses_is_never_put_in_place(install_root, monkeypatch, capsys):
    install_root["answers"]["/usr/sbin/visudo"] = 1
    assert _cli(["install"], monkeypatch) == 1
    assert list(install_root["sudoers.d"].iterdir()) == []
    assert "visudo -cf refused" in capsys.readouterr().out


def test_install_replaces_an_older_drop_in_at_the_same_path(install_root, monkeypatch):
    drop_in = install_root["sudoers.d"] / "ragon-agents"
    drop_in.write_text("agent ALL=(root) NOPASSWD: /usr/bin/systemctl\n")
    assert _cli(["install"], monkeypatch) == 0
    assert "systemctl" not in drop_in.read_text()


@pytest.mark.parametrize(
    ("euid", "sudo_user", "said"),
    [
        (1000, "agent", "sudo ragon-admin host root-helper install"),
        (0, None, "node's own account"),
        (0, "root", "node's own account"),
        (0, "agent ALL=(ALL) ALL", "Nothing more was changed"),
    ],
)
def test_install_is_refused_without_root_or_without_the_nodes_user(
    install_root, monkeypatch, capsys, euid, sudo_user, said
):
    assert _cli(["install"], monkeypatch, euid=euid, sudo_user=sudo_user) == 1
    assert said in capsys.readouterr().out
    assert list(install_root["sbin"].iterdir()) == []
    assert list(install_root["sudoers.d"].iterdir()) == []


def test_install_is_refused_on_a_system_that_is_not_linux(install_root, monkeypatch, capsys):
    assert _cli(["install"], monkeypatch, platform="darwin") == 1
    assert "Linux" in capsys.readouterr().out
    assert install_root["calls"] == []


def test_install_refuses_a_folder_others_may_write_or_a_link_in_place_of_the_helper(
    install_root, monkeypatch, tmp_path
):
    install_root["sbin"].chmod(0o777)
    assert _cli(["install"], monkeypatch) == 1
    install_root["sbin"].chmod(0o755)
    (install_root["sbin"] / "ragon-node-root").symlink_to(tmp_path / "elsewhere")
    assert _cli(["install"], monkeypatch) == 1
    assert not (tmp_path / "elsewhere").exists()
    assert list(install_root["sudoers.d"].iterdir()) == []


def test_remove_takes_the_grant_away_before_the_helper(install_root, monkeypatch, capsys):
    assert _cli(["install"], monkeypatch) == 0
    capsys.readouterr()
    assert _cli(["remove"], monkeypatch) == 0
    lines = capsys.readouterr().out.splitlines()
    assert lines[0].endswith("ragon-agents.") and lines[1].endswith("ragon-node-root.")
    assert list(install_root["sbin"].iterdir()) == list(install_root["sudoers.d"].iterdir()) == []
    assert _cli(["remove"], monkeypatch) == 0
    assert "No root helper" in capsys.readouterr().out
    assert _cli(["remove"], monkeypatch, euid=1000) == 1
    assert "sudo ragon-admin host root-helper remove" in capsys.readouterr().out


def test_status_without_a_helper_shows_the_manual_step_and_runs_no_sudo(
    install_root, monkeypatch, capsys
):
    assert _cli(["status"], monkeypatch, euid=1000) == 1
    out = capsys.readouterr().out
    assert "not installed" in out and "sudo ragon-admin host root-helper install" in out
    assert install_root["calls"] == []
    assert _cli(["status", "--json"], monkeypatch, euid=1000) == 1
    state = json.loads(capsys.readouterr().out)
    assert state["installed"] is False and state["works"] is False and state["verbs"] == []


def test_status_with_the_helper_probes_it_through_sudo_n_and_lists_its_verbs(
    install_root, monkeypatch, capsys
):
    assert _cli(["install"], monkeypatch) == 0
    install_root["calls"].clear()
    capsys.readouterr()
    assert _cli(["status", "--json"], monkeypatch, euid=1000) == 0
    state = json.loads(capsys.readouterr().out)
    helper = str(install_root["sbin"] / "ragon-node-root")
    assert install_root["calls"] == [["sudo", "-n", helper, "probe"]]
    assert state == {
        "path": helper,
        "installed": True,
        "current": True,
        "verbs": list(VERBS),
        "sudoers": True,
        "works": True,
    }
    # sudo would ask for a password: the helper is there but does not work, and says so.
    install_root["answers"]["sudo"] = 1
    assert _cli(["status"], monkeypatch, euid=1000) == 1
    out = capsys.readouterr().out
    assert "installed" in out and "without a password: no" in out


def test_status_says_when_the_installed_helper_is_from_another_release(
    install_root, monkeypatch, capsys
):
    helper = install_root["sbin"] / "ragon-node-root"
    helper.write_text('#!/bin/sh\necho "usage: ragon-node-root probe|sysctl NAME" >&2\n')
    assert _cli(["status"], monkeypatch, euid=1000) == 0
    out = capsys.readouterr().out
    assert "differs from this release" in out and "Verbs: probe, sysctl." in out


def test_no_root_helper_command_has_a_field_that_could_carry_a_password():
    import argparse

    from dreamference.cli.host_root_helper_cmds import HostRootHelperCommand

    parser = argparse.ArgumentParser()
    group = HostRootHelperCommand.add_parser(parser.add_subparsers())
    commands = next(a for a in group._actions if isinstance(a, argparse._SubParsersAction))
    options = {
        option
        for sub in commands.choices.values()
        for action in sub._actions
        for option in action.option_strings
    }
    assert options == {"-h", "--help", "--json"}


def test_ragon_admin_host_has_the_root_helper_group():
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    args = DreamferenceCLIController.build_parser().parse_args(
        ["host", "root-helper", "status", "--json"]
    )
    assert (args.host_command, args.root_helper_command, args.json) == (
        "root-helper",
        "status",
        True,
    )
