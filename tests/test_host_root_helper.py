"""The node's root helper: the one command a role node's sudoers lets its user run without a password.

`ragon-admin node provision --role` used to allow `systemctl`, `apt-get`, `apt` and `docker` with
any arguments, which is root to anyone with the node user's shell. The helper does host setup's
automated fixes and nothing else; these tests run the rendered script as the test's own user, so
every refusal is checked before it would ask for root, and nothing here runs sudo or writes /etc.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

from dreamference.admin.root_ticket import RootTicket
from dreamference.vllm_server import host_safety_setup
from dreamference.vllm_server.host_root_helper import (
    BRIDGE_UNIT_TEXT,
    DESKTOP_RELEASE_PROFILE,
    DESKTOP_RELEASE_PROFILE_PATH,
    HELPER_PATH,
    PACKAGES,
    PIN_BLOCK,
    SSH_PUBLIC_KEY,
    VERBS,
    HostRootHelper,
)
from dreamference.vllm_server.host_safety_setup import HostSafetySetup
from tests.test_admin_root import Box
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
    sample = {
        "sysctl": ["vm.min_free_kbytes"],
        "mdns-service": ["on"],
        "bridge-unit": ["install", "work"],
        "desktop-profile": ["load"],
        "package": ["install", "socat"],
        "power": ["reboot"],
        "overlay-client": ["install", "0" * 64],
        "primary-key": ["set", "ssh-ed25519 AAAA"],
    }
    result = helper(verb, *sample.get(verb, []))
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
PROFILE = 'abi <abi/4.0>,\nprofile ragon-desktop-dev "/opt/ragon/ragon" flags=(unconfined) {\n  userns,\n}\n'
TICKET_KEY = (
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID9fepZtRT+cn9Roml1KUiajE3qErFfCPwUzhS4S6WsK admin-ticket"
)
INVALID_TICKET_KEY_BLOBS = (
    "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTY=",  # Algorithm only.
    TICKET_KEY.replace("ssh-ed25519", "ecdsa-sha2-nistp256"),  # Mismatched algorithm.
)
# What `ssh-keygen -lf` prints for the two keys.
TICKET_PRINT = "SHA256:N1oMmtO8qZzuB5q2ztMRtwwnTAMOg3Q/MoQsm3Mdw6U"
RELEASE_PRINT = "SHA256:jJFz+58pRIsOwhybW+1STmSODE+gA2rz9OnqIsVxukI"


# `sh -n` and `visudo -cf` is a recorder: nothing here runs sudo or writes /etc.


@pytest.fixture
def helper_root(tmp_path, monkeypatch):
    sbin, sudoers_d = tmp_path / "sbin", tmp_path / "sudoers.d"
    for folder in (sbin, sudoers_d):
        folder.mkdir(mode=0o755)
        folder.chmod(0o755)
    monkeypatch.setattr(HostRootHelper, "helper_path", str(sbin / "ragon-node-root"))
    monkeypatch.setattr(HostRootHelper, "sudoers_path", str(sudoers_d / "ragon-agents"))
    monkeypatch.setattr(HostRootHelper, "root_uid", os.getuid())
    monkeypatch.setattr(HostRootHelper, "root_gid", os.getgid())
    monkeypatch.setattr(HostRootHelper, "trust_root", str(tmp_path))
    calls, answers = [], {}

    def recorder(argv, **kwargs):
        calls.append(list(argv))
        assert "input" not in kwargs, "nothing is ever typed into a root command"
        code = answers.get(argv[0], 0)
        return subprocess.CompletedProcess(argv, code, "", "" if code == 0 else "parse error\n")

    monkeypatch.setattr(subprocess, "run", recorder)
    return {"sbin": sbin, "sudoers.d": sudoers_d, "calls": calls, "answers": answers}


@pytest.fixture
def install_root(helper_root, monkeypatch):
    monkeypatch.setattr(HostRootHelper, "desktop_profile", classmethod(lambda cls: PROFILE))
    return helper_root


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
    assert helper.read_text() == HostRootHelper.render(None, PROFILE)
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
    # What is lost is said: host setup's root steps, and that a role run puts it back.
    assert "Host setup's root steps" in lines[2] and "node provision --role" in lines[2]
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
        "safe": True,
        "current": True,
        "pins": {
            "release_keys": [RELEASE_PRINT],
            "ticket_key": None,
            "desktop_profile": "sha256:" + hashlib.sha256(PROFILE.encode()).hexdigest(),
            "packages": "sha256:"
            + hashlib.sha256("".join(f"{name}\n" for name in PACKAGES).encode()).hexdigest(),
        },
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
    helper.chmod(0o755)
    assert _cli(["status"], monkeypatch, euid=1000) == 0
    out = capsys.readouterr().out
    assert "differs from this release" in out and "Verbs: probe, sysctl." in out


@pytest.mark.parametrize(
    ("pinned_profile", "current_profile", "current"),
    [
        (PROFILE, PROFILE + "\n", True),
        ("", "", True),
        (PROFILE, PROFILE.replace("userns", "audit userns"), False),
        (PROFILE, "", False),
        ("", PROFILE, False),
    ],
)
def test_status_checks_the_pinned_profile_against_the_current_desktop_profile(
    helper_root, monkeypatch, pinned_profile, current_profile, current
):
    helper = helper_root["sbin"] / "ragon-node-root"
    helper.write_text(HostRootHelper.render(desktop_profile=pinned_profile))
    helper.chmod(0o755)
    monkeypatch.setattr(HostRootHelper, "desktop_profile", classmethod(lambda cls: current_profile))

    state = HostRootHelper.status()

    assert state["safe"] is True and state["works"] is True
    assert state["current"] is current
    expected_pin = "sha256:" + hashlib.sha256(pinned_profile.encode()).hexdigest()
    assert state["pins"]["desktop_profile"] == (expected_pin if pinned_profile else None)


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
    # --ticket-key names a public key file; nothing takes a secret.
    assert options == {"-h", "--help", "--json", "--ticket-key"}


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


# A6-B1: a copy whose text matches is kept only when it is safe; the folder chain is checked to the top.


def test_a_matching_helper_others_may_write_is_rewritten_before_the_drop_in_is_written(
    install_root, monkeypatch, capsys
):
    helper = install_root["sbin"] / "ragon-node-root"
    drop_in = install_root["sudoers.d"] / "ragon-agents"
    helper.write_text(HostRootHelper.render(None, PROFILE))
    helper.chmod(0o666)
    state = HostRootHelper.status()
    assert state["installed"] is True and state["safe"] is False and state["current"] is False
    assert _cli(["status"], monkeypatch, euid=1000) in (0, 1)
    assert "Unsafe" in capsys.readouterr().out
    install_root["calls"].clear()
    assert _cli(["install"], monkeypatch) == 0
    assert helper.stat().st_mode & 0o7777 == 0o755
    assert drop_in.stat().st_mode & 0o7777 == 0o440
    assert next(call[:-1] for call in install_root["calls"]) == ["/bin/sh", "-n"]
    assert HostRootHelper.status()["safe"] is True


def test_a_matching_drop_in_with_a_wrong_mode_is_rewritten(install_root, monkeypatch):
    from dreamference.node.node_role_provisioner import NodeRoleProvisioner

    drop_in = install_root["sudoers.d"] / "ragon-agents"
    drop_in.write_text(NodeRoleProvisioner.render_sudoers("agent"))
    drop_in.chmod(0o644)
    assert _cli(["install"], monkeypatch) == 0
    assert drop_in.stat().st_mode & 0o7777 == 0o440


@pytest.mark.parametrize("folder", ["sbin", "parent"])
def test_a_matching_helper_in_a_folder_chain_others_may_write_gets_no_drop_in(
    tmp_path, install_root, monkeypatch, capsys, folder
):
    # The reviewer's case: the rendered text, mode 0666, in a folder others may write.
    helper = install_root["sbin"] / "ragon-node-root"
    helper.write_text(HostRootHelper.render(None, PROFILE))
    helper.chmod(0o666)
    if folder == "sbin":
        install_root["sbin"].chmod(0o777)
    else:
        # A folder above the helper's own: sudo checks none of them, install checks all.
        monkeypatch.setattr(HostRootHelper, "trust_root", str(tmp_path.parent))
        tmp_path.chmod(0o777)
    try:
        assert _cli(["install"], monkeypatch) == 1
        out = capsys.readouterr().out
        assert "can be written by others than root" in out
        assert list(install_root["sudoers.d"].iterdir()) == []
        assert helper.stat().st_mode & 0o7777 == 0o666
        assert HostRootHelper.status()["safe"] is False
        assert HostRootHelper.status()["current"] is False
    finally:
        tmp_path.chmod(0o700)
        install_root["sbin"].chmod(0o755)


def test_a_folder_on_the_way_not_owned_by_root_is_refused(install_root, monkeypatch, capsys):
    monkeypatch.setattr(HostRootHelper, "root_uid", os.getuid() + 1)
    assert _cli(["install"], monkeypatch) == 1
    assert "is not a folder owned by root" in capsys.readouterr().out
    assert list(install_root["sbin"].iterdir()) == []


# Spec §6.2 rule 1: install pins the content the verbs may trust; status shows fingerprints.


@pytest.fixture
def desktop_release_binary(helper_root, tmp_path, monkeypatch):
    binary = tmp_path / "usr/lib/ragon/Ragon"
    binary.parent.mkdir(parents=True)
    for folder in (binary.parent, binary.parent.parent, tmp_path / "usr"):
        folder.chmod(0o755)
    monkeypatch.setattr(HostRootHelper, "desktop_release_binary", binary)
    return binary


def test_install_pins_the_system_package_desktop_profile(
    helper_root, desktop_release_binary, monkeypatch, capsys
):
    desktop_release_binary.touch()
    desktop_release_binary.chmod(0o755)

    assert _cli(["install"], monkeypatch) == 0
    text = (helper_root["sbin"] / "ragon-node-root").read_text()
    profile = HostRootHelper.installed_pins(text)["desktop_profile"]
    assert 'profile ragon "/usr/lib/ragon/Ragon" flags=(unconfined)' in profile
    assert "  userns," in profile
    assert "  include if exists <local/ragon>" in profile
    assert "apparmor_parser -r /etc/apparmor.d/ragon\n" in text
    assert "No desktop profile was pinned" not in capsys.readouterr().out


@pytest.mark.parametrize("layout", ["checkout", "per-user release"])
def test_install_reports_no_desktop_profile_without_a_system_package(
    layout, helper_root, desktop_release_binary, tmp_path, monkeypatch, capsys
):
    from dreamference.chat import desktop_runner

    source = tmp_path / "desktop/electron"
    user_app = tmp_path / "local/share/dreamference/ragon/app/Ragon"
    binary = source / "node_modules/electron/dist/electron" if layout == "checkout" else user_app
    binary.parent.mkdir(parents=True)
    binary.touch(mode=0o755)
    monkeypatch.setattr(desktop_runner, "ELECTRON_DIR", source)

    # Replace a previously pinned checkout profile, then report its absence on a no-op reinstall.
    helper = helper_root["sbin"] / "ragon-node-root"
    helper.write_text(HostRootHelper.render(desktop_profile=PROFILE))
    helper.chmod(0o755)
    for _ in range(2):
        assert _cli(["install"], monkeypatch) == 0
        assert HostRootHelper.installed_pins(helper.read_text())["desktop_profile"] == ""
        assert "No desktop profile was pinned" in capsys.readouterr().out


@pytest.mark.parametrize(
    "unsafe", ["writable binary", "writable parent", "symlink", "non-executable"]
)
def test_desktop_profile_refuses_an_unsafe_system_package_path(
    unsafe, desktop_release_binary, tmp_path
):
    binary = desktop_release_binary
    if unsafe == "symlink":
        target = tmp_path / "other"
        target.touch(mode=0o755)
        binary.symlink_to(target)
    else:
        binary.touch()
        binary.chmod(0o755)
        if unsafe == "writable parent":
            binary.parent.parent.chmod(0o775)
        elif unsafe == "writable binary":
            binary.chmod(0o775)
        else:
            binary.chmod(0o644)

    assert HostRootHelper.desktop_profile() == ""


@pytest.mark.parametrize(
    "variant",
    [
        DESKTOP_RELEASE_PROFILE.rstrip("\n"),
        DESKTOP_RELEASE_PROFILE + "\n",
    ],
)
def test_render_normalizes_the_release_desktop_profile_trailing_newlines(variant):
    expected = HostRootHelper.render(desktop_profile=DESKTOP_RELEASE_PROFILE)
    rendered = HostRootHelper.render(desktop_profile=variant)
    assert rendered == expected
    assert f"apparmor_parser -r {DESKTOP_RELEASE_PROFILE_PATH}\n" in rendered
    assert HostRootHelper.installed_pins(rendered)["desktop_profile"] == DESKTOP_RELEASE_PROFILE
    assert "ragon-desktop-dev\n" in HostRootHelper.render(desktop_profile=PROFILE.rstrip("\n"))


def test_install_pins_the_release_keys_the_package_list_the_profile_and_the_ticket_key(
    install_root, monkeypatch, tmp_path, capsys
):
    from dreamference.hardware.adapter_signature import RELEASE_KEYS

    key_file = tmp_path / "admin-ticket.pub"
    key_file.write_text(TICKET_KEY + "\n")
    assert _cli(["install", "--ticket-key", str(key_file)], monkeypatch) == 0
    text = (install_root["sbin"] / "ragon-node-root").read_text()
    pinned = HostRootHelper.installed_pins(text)
    assert pinned == {
        "release_keys": "".join(f"{key}\n" for key in RELEASE_KEYS),
        "ticket_key": TICKET_KEY + "\n",
        "desktop_profile": PROFILE,
        "packages": "".join(f"{name}\n" for name in PACKAGES),
        "node_id": "",
        "mdns_service": "",
        "bridge_unit": BRIDGE_UNIT_TEXT,
    }
    capsys.readouterr()
    assert _cli(["status"], monkeypatch, euid=1000) == 0
    out = capsys.readouterr().out
    assert f"Pinned release keys: {RELEASE_PRINT}." in out
    assert f"Pinned primary ticket key: {TICKET_PRINT}." in out
    assert "Pinned desktop profile: sha256:" in out and "Pinned package list: sha256:" in out
    assert "Version: current." in out
    # A second install without --ticket-key keeps the pinned key and writes nothing.
    install_root["calls"].clear()
    assert _cli(["install"], monkeypatch) == 0
    assert install_root["calls"] == []
    assert HostRootHelper.status()["pins"]["ticket_key"] == TICKET_PRINT


def test_the_pinned_blocks_print_exactly_the_pinned_text_under_sh(tmp_path):
    text = HostRootHelper.render(TICKET_KEY, PROFILE)
    functions = "\n".join(match.group(0) for match in PIN_BLOCK.finditer(text))
    for name, wanted in HostRootHelper.pins(TICKET_KEY, PROFILE).items():
        out = subprocess.run(
            ["sh", "-c", f"{functions}\npinned_{name}"],
            capture_output=True,
            text=True,
            timeout=10,
            check=True,
        ).stdout
        assert out == wanted
    assert subprocess.run(["sh", "-n"], input=text, text=True, check=False).returncode == 0


@pytest.mark.parametrize(
    "bad",
    [
        "not a key",
        TICKET_KEY + "\nssh-ed25519 AAAA second",
        "ssh-rsa AAAAB3NzaC1yc2E= old",
        TICKET_KEY.replace("admin-ticket", "x'; reboot #"),
        *INVALID_TICKET_KEY_BLOBS,
    ],
)
def test_a_ticket_key_that_is_not_one_public_key_line_is_refused(
    install_root, monkeypatch, tmp_path, capsys, bad
):
    key_file = tmp_path / "bad.pub"
    key_file.write_text(bad)
    assert _cli(["install", "--ticket-key", str(key_file)], monkeypatch) == 1
    assert "not one OpenSSH public key line" in capsys.readouterr().out
    assert list(install_root["sbin"].iterdir()) == []


def test_a_profile_holding_the_end_marker_is_refused():
    from dreamference.vllm_server.host_root_helper import PIN_END
    from dreamference.vllm_server.host_root_helper_refusal import HelperRefusedError

    with pytest.raises(HelperRefusedError) as refused:
        HostRootHelper.render(None, f"x\n{PIN_END}\nrm -rf /\n")
    assert refused.value.key == "pin_text"


def test_install_warns_of_a_nopasswd_all_grant_elsewhere_and_leaves_it(
    install_root, monkeypatch, capsys
):
    other = install_root["sudoers.d"] / "90-cloud-init-users"
    other.write_text("agent ALL=(ALL) NOPASSWD:ALL\n# x ALL=(ALL) NOPASSWD: ALL\n")
    assert _cli(["install"], monkeypatch) == 0
    out = capsys.readouterr().out
    assert f"Warning: {other} grants NOPASSWD: ALL" in out
    assert other.exists()


def test_every_refusal_install_raises_has_a_message_line():
    import inspect

    from dreamference.cli import host_root_helper_cmds
    from dreamference.vllm_server import host_root_helper

    keys = set(
        re.findall(r'HelperRefusedError\(\s*"([a-z_]+)"', inspect.getsource(host_root_helper))
    )
    assert keys and {f"refused.{key}" for key in keys} <= set(host_root_helper_cmds.MESSAGES)


# Admin row A22: the node id and the service file are pinned too; a bad key shows as unreadable.


def test_install_pins_the_node_id_and_the_service_file_and_keeps_them_on_the_next_run(
    install_root,
):
    HostRootHelper.install("agent", ticket_key=TICKET_KEY, node_id="node-a")
    pinned = HostRootHelper.installed_pins((install_root["sbin"] / "ragon-node-root").read_text())
    assert pinned["node_id"] == "node-a\n"
    assert "node=node-a" in pinned["mdns_service"] and "state=stopped" in pinned["mdns_service"]
    assert HostRootHelper.install("agent") == []
    assert HostRootHelper.status()["current"] is True


def test_a_node_id_that_is_not_one_is_refused_before_anything_is_written(install_root):
    with pytest.raises(ValueError, match="not a node id"):
        HostRootHelper.install("agent", node_id="a b; rm")
    assert list(install_root["sbin"].iterdir()) == []


def test_a_malformed_key_in_the_installed_copy_shows_as_unreadable_not_as_a_traceback():
    # The charset matches but the length is not a whole base64 block.
    bad = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI"
    shown = HostRootHelper.fingerprints({"ticket_key": bad + "\n", "release_keys": bad + "\n"})
    assert shown["ticket_key"] == "unreadable" and shown["release_keys"] == ["unreadable"]


def test_the_helper_s_key_pattern_for_grep_is_the_one_python_checks_with(helper):
    for line in (TICKET_KEY, "ecdsa-sha2-nistp256 AAAAB3Nz=", "ssh-rsa AAAA", "x y"):
        result = helper("primary-key", "set", line)
        assert result.returncode == (1 if SSH_PUBLIC_KEY.fullmatch(line) else 2)


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")
@pytest.mark.parametrize("bad", INVALID_TICKET_KEY_BLOBS)
def test_signed_rotation_rejects_an_invalid_public_key_and_keeps_the_old_pin(
    tmp_path, monkeypatch, bad
):
    box = Box(tmp_path, monkeypatch)
    before = box.script_path.read_text()

    result = box.verb("primary-key", ["set", bad])

    assert result.returncode == 1
    assert "invalid replacement ticket key" in result.stderr
    assert box.script_path.read_text() == before
    rotation = box.verb("primary-key", ["set", box.other_pub], job="job-2")
    assert rotation.returncode == 0, rotation.stderr
    assert box.pinned("ticket_key") == box.other_pub + "\n"


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")
@pytest.mark.parametrize(
    ("key_type", "bits", "allowed"),
    [
        ("ed25519", 256, True),
        ("ecdsa", 256, True),
        ("ecdsa", 384, True),
        ("ecdsa", 521, True),
        ("rsa", 2048, False),
    ],
)
def test_ticket_key_policy_matches_the_helper_allowed_signers(
    tmp_path, monkeypatch, key_type, bits, allowed
):
    box = Box(tmp_path, monkeypatch)
    key_path = tmp_path / "test-key"
    subprocess.run(
        [
            "ssh-keygen",
            "-q",
            "-t",
            key_type,
            "-b",
            str(bits),
            "-N",
            "",
            "-C",
            "ticket",
            "-f",
            str(key_path),
        ],
        check=True,
        stdin=subprocess.DEVNULL,
    )
    public_key = key_path.with_suffix(".pub").read_text().strip()
    if allowed:
        box.render(public_key)
    else:
        with pytest.raises(ValueError, match="ticket_key"):
            box.render(public_key)
        # Exercise verification with an unsupported key already present in the installed copy.
        text = box.script_path.read_text().replace(box.ticket_pub, public_key)
        box.script_path.write_text(text)

    args = ["install", "socat"]
    ticket = RootTicket.issue(str(key_path), "job-1", "node-a", "package", args)
    result = box.run("package", *args, stdin=ticket)

    if allowed:
        assert result.returncode == 0, result.stderr
        assert box.system_calls() == ["apt-get install -y socat"]
    else:
        assert result.returncode == 1
        assert "invalid pinned ticket key" in result.stderr
        assert box.system_calls() == []


# Admin row R2-F1: status survives a malformed pinned key and an unreadable ancestor folder.


def test_status_reports_unsafe_when_an_ancestor_folder_cannot_be_read(
    install_root, monkeypatch, capsys
):
    helper = install_root["sbin"] / "ragon-node-root"
    helper.write_text(HostRootHelper.render(None, PROFILE))
    helper.chmod(0o755)

    def refuse(cls, directory):
        raise PermissionError(13, "Permission denied")

    monkeypatch.setattr(HostRootHelper, "_trusted_directory", classmethod(refuse))
    state = HostRootHelper.status()
    assert state["installed"] is True and state["safe"] is False and state["current"] is False
    assert _cli(["status"], monkeypatch, euid=1000) in (0, 1)
    assert "Traceback" not in capsys.readouterr().out
    assert _cli(["status", "--json"], monkeypatch, euid=1000) in (0, 1)
    assert '"safe": false' in capsys.readouterr().out


def test_status_json_survives_a_pinned_key_of_invalid_length(install_root, monkeypatch, capsys):
    helper = install_root["sbin"] / "ragon-node-root"
    bad = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI"
    monkeypatch.setattr(
        HostRootHelper,
        "installed_pins",
        classmethod(lambda cls, text: {"ticket_key": bad, "release_keys": bad}),
    )
    helper.write_text(HostRootHelper.render(None, PROFILE))
    helper.chmod(0o755)
    state = HostRootHelper.status()
    assert state["pins"]["ticket_key"] == "unreadable"
    assert _cli(["status", "--json"], monkeypatch, euid=1000) in (0, 1)
    assert "unreadable" in capsys.readouterr().out
