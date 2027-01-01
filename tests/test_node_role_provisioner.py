"""`ragon-admin node provision --role`: the role's steps, against stand-in machines.

Every machine is a `StandIn` behind a stand-in session (tests/test_fleet_provision.py); no ssh,
sudo or docker command runs.
"""

import base64
import json
import os
import re
import shlex
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.forge.forge_settings import ForgeSettings
from dreamference.node import node_provisioner
from dreamference.node.fleet_probe import FORGE_RUNNING_COMMAND
from dreamference.node.fleet_session import FleetSession
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_provisioner import NodeProvisioner
from dreamference.node.node_role_provisioner import (
    DOCKER_DAEMON_JSON,
    SSHD_DROPIN,
    SSHD_DROPIN_PATH,
    SSHD_KEY_ONLY,
    SUDOERS_PATH,
    NodeRoleProvisioner,
)
from dreamference.node.node_serve import NodeServe
from dreamference.vllm_server.host_root_helper import (
    DESKTOP_RELEASE_PROFILE,
    HELPER_PATH,
    HostRootHelper,
)
from tests.test_fleet_provision import SECRET, FakeSession, StandIn, fleet  # noqa: F401

PUBLIC_KEY = "ssh-ed25519 AAAAmainkey <user>@<main>"
ADMIN = "/home/user/.local/share/dreamference/venv/bin/ragon-admin"


class RoleSession(FakeSession):
    """A stand-in session that also keeps the files the role's steps read and write."""

    def __init__(self, host, user, run_dir, ssh_port=22, log_path=None):
        super().__init__(host, user, run_dir, ssh_port, log_path)
        self.identity = None
        files = self.machine.__dict__.setdefault("files", {})
        self.files = files

    def key_login_works(self):
        self.machine.commands.append("key login")
        return (
            self.machine.__dict__.get("key_login", [True]).pop(0)
            if self.machine.__dict__.get("key_login")
            else True
        )

    def run(self, script, input_text=None, terminal=False, secret_input=False, timeout=None):
        if "authorized_keys" in script and input_text:
            self.files["authorized_keys"] = self.files.get("authorized_keys", "") + input_text
        found = {
            "grep -qF": lambda: "AAAAmainkey" in self.files.get("authorized_keys", ""),
            "smoke-*.json": lambda: "smoke" in self.files,
            "test -d": lambda: "night" in self.files,
            "command -v cmake": lambda: "cmake" in self.files,
            "docker inspect --type container": lambda: "forge" in self.files,
        }
        for marker, check in found.items():
            if marker in script and "dgx-release" not in script:
                self.machine.commands.append(script)
                return subprocess.CompletedProcess(script, 0 if check() else 1, "", "")
        answers = {
            f"if [ -e {DOCKER_DAEMON_JSON} ]": lambda: self.files.get(DOCKER_DAEMON_JSON, ""),
            "readlink": lambda: f"{ADMIN}\n{ADMIN}\n",
            "df -Pk": lambda: "900",
            "nvcc": lambda: "Cuda compilation tools, release 13.0, V13.0.88",
        }
        for marker, answer in answers.items():
            if marker in script and "dgx-release" not in script:  # not the probe
                return subprocess.CompletedProcess(script, 0, answer(), "")
        made = {
            "mkdir -p $HOME/.local/share/dreamference/swe-bench": "night",
            "swe-bench smoke": "smoke",
            "forge on": "forge",
        }
        self.files.update({name: True for marker, name in made.items() if marker in script})
        return super().run(script, input_text, terminal, secret_input, timeout)

    def sudo(self, line, password):
        if line.startswith("stat "):
            self.machine.commands.append(f"sudo {line}")
            path = line.split()[-1]
            meta = self.machine.__dict__.get("meta", {}).get(path)
            mode = 0o440 if path == SUDOERS_PATH else 0o755
            default = f"regular file|0|{mode:o}\n"
            if path in (HELPER_DIR, SUDOERS_DIR, "/usr/local", "/etc", "/usr", "/"):
                default = "directory|0|755\n"
            found = path in self.files or default.startswith("directory")
            return subprocess.CompletedProcess(
                line, 0 if found else 1, (meta or default) if found else "", ""
            )
        if line.startswith("cat "):
            self.machine.commands.append(f"sudo {line}")
            path = line.split()[1]
            return subprocess.CompletedProcess(
                line, 0 if path in self.files else 1, self.files.get(path, ""), ""
            )
        if line == f"sh -c {shlex.quote(SSHD_KEY_ONLY)}":
            self.machine.commands.append(f"sudo {line}")
            return subprocess.CompletedProcess(
                line, 0 if SSHD_DROPIN_PATH in self.files else 1, "", ""
            )
        if line.startswith("grep -lE"):
            self.machine.commands.append(f"sudo {line}")
            return subprocess.CompletedProcess(
                line, 0, self.machine.__dict__.get("leftover", ""), ""
            )
        written = re.search(r"echo (\S+) \| base64 -d.* \"\$f\" (\S+);", line)
        if written:
            self.files[written.group(2)] = base64.b64decode(written.group(1)).decode()
        if "cmake ninja-build" in line:
            self.files["cmake"] = True
        return super().sudo(line, password)


def test_forge_provision_probe_checks_the_account_data_mount(tmp_path):
    docker = tmp_path / "docker"
    docker.write_text('#!/bin/sh\nprintf "true %s\n" "$FIXTURE_MOUNT"\n')
    docker.chmod(0o755)
    home = tmp_path / "second account"
    (home / ".local/share/dreamference/forge/data").mkdir(parents=True)
    env = dict(os.environ, HOME=str(home), PATH=f"{tmp_path}:{os.environ['PATH']}")

    for account, expected in ((home, 0), (tmp_path / "first account", 1)):
        env["FIXTURE_MOUNT"] = str(account / ".local/share/dreamference/forge/data")
        probe = subprocess.run(["sh", "-c", FORGE_RUNNING_COMMAND], env=env, check=False)
        assert probe.returncode == expected


@pytest.fixture
def role_fleet(request, monkeypatch, tmp_path):
    harness = request.getfixturevalue("fleet")
    key = tmp_path / "id_ed25519"
    key.write_text("private\n", encoding="utf-8")
    (tmp_path / "id_ed25519.pub").write_text(PUBLIC_KEY + "\n", encoding="utf-8")
    monkeypatch.setattr(node_provisioner, "FleetSession", RoleSession)
    monkeypatch.setattr(NodePairing, "ssh_config", classmethod(lambda cls, host: (None, key)))
    monkeypatch.setattr(
        NodePairing, "paired", classmethod(lambda cls: list(harness["paired"].values()))
    )
    synced = []
    from dreamference.forge.forge_mirrors import ForgeMirrors

    monkeypatch.setattr(
        ForgeMirrors, "sync", classmethod(lambda cls, quiet=False: synced.append(quiet) or 0)
    )
    # This machine holds the forge of record, which the new one is told.
    NodeIdentity.ensure()
    plan = {"record_node": NodeIdentity.read(), "token": "t", "repositories": []}
    monkeypatch.setattr(ForgeMirrors, "fetch_plan", classmethod(lambda cls: plan))
    ForgeSettings.update_state(role="record")
    return {**harness, "synced": synced}


def provision(role="night", dry_run=False):
    options = {
        "user": "user",
        "role": role,
        "dry_run": dry_run,
        "model": "qwen3.8-27b-nvfp4-dflash2",
    }
    return NodeProvisioner(["new-node"], options).run()


def test_daemon_json_is_merged_never_overwritten():
    merged = json.loads(
        NodeRoleProvisioner.merge_daemon_json(
            json.dumps(
                {
                    "log-driver": "journald",
                    "runtimes": {"runc": {"path": "runc"}},
                    "max-download-attempts": 5,
                }
            )
        )
    )
    assert merged["log-driver"] == "journald" and merged["runtimes"]["runc"] == {"path": "runc"}
    assert merged["runtimes"]["nvidia"] == {"args": [], "path": "nvidia-container-runtime"}
    assert merged["max-download-attempts"] == 100
    assert NodeRoleProvisioner.merge_daemon_json(json.dumps(merged)) is None  # already there
    assert json.loads(NodeRoleProvisioner.merge_daemon_json(""))["max-download-attempts"] == 100
    with pytest.raises(ValueError):
        NodeRoleProvisioner.merge_daemon_json("[1]")
    with pytest.raises(ValueError):
        NodeRoleProvisioner.merge_daemon_json("{not json")


def test_the_sudoers_drop_in_allows_only_the_root_helper():
    # Originally it allowed systemctl, apt-get, apt and docker with any arguments, and
    # `ragon-admin` from paths the user can write: root to anyone with the node user's shell.
    text = NodeRoleProvisioner.render_sudoers("user")
    rules = [line for line in text.splitlines() if line.strip() and not line.startswith("#")]
    assert rules == [f"user ALL=(root) NOPASSWD: {HELPER_PATH}"]
    for word in ("systemctl", "apt", "docker", "ragon-admin", "Cmnd_Alias"):
        assert word not in text
    for user in ("user1 ALL", "user1,ALL", "User", ""):
        with pytest.raises(ValueError):
            NodeRoleProvisioner.render_sudoers(user)


def test_an_old_sudoers_rule_is_replaced_by_the_helper_rule(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {
        SUDOERS_PATH: "Cmnd_Alias RAGON_AGENTS = /usr/bin/systemctl, /usr/bin/apt-get\n"
        "user ALL=(root) NOPASSWD: RAGON_AGENTS\n"
    }
    assert provision() == 0
    assert machine.files[SUDOERS_PATH] == NodeRoleProvisioner.render_sudoers("user")
    assert machine.files[HELPER_PATH] == HostRootHelper.render()


def test_a_role_run_provisions_a_fresh_machine_in_order(role_fleet, capsys):
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision() == 0
    assert role_fleet["asked"] == ["Password for user on new-node: "]  # once, by getpass
    commands = machine.commands
    files = machine.files
    assert PUBLIC_KEY in files["authorized_keys"]
    merged = json.loads(files[DOCKER_DAEMON_JSON])
    assert merged["max-download-attempts"] == 100 and "nvidia" in merged["runtimes"]
    assert files[SUDOERS_PATH] == NodeRoleProvisioner.render_sudoers("user")
    assert files[HELPER_PATH] == HostRootHelper.render()
    assert files[SSHD_DROPIN_PATH] == SSHD_DROPIN
    markers = (
        "authorized_keys",
        "install.sh",
        "node prepare",
        "restart docker",
        f'-m 0755 "$f" {HELPER_PATH}',
        "visudo -cf",
        "node enable",
        "key login",
        "sshd -t",
        "swe-bench setup",
        "swe-bench smoke",
        "audit egress",
        "sudo -k",
    )
    order = [next((i for i, c in enumerate(commands) if marker in c), -1) for marker in markers]
    assert -1 not in order and order == sorted(order), list(zip(markers, order, strict=True))
    # Docker restarts only when no model container runs; sudoers is checked before it is installed.
    sudoers = next(c for c in commands if "visudo" in c)
    script = sudoers.split("sh -c ", 1)[1]
    assert script.index("visudo -cf") < script.index("install -o root")
    assert any("dreamference-vllm-" in c and "systemctl restart docker" in c for c in commands)
    assert role_fleet["synced"] == [] and not any("forge on" in c for c in commands)
    # The password went to sudo's standard input only: never into a command line.
    assert not any(SECRET in c for c in commands)
    assert ("sudo", "new-node", SECRET) in FakeSession.order
    assert "readiness" in capsys.readouterr().out


def test_a_second_run_changes_nothing(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision() == 0
    first = len(machine.commands)
    assert provision() == 0
    again = machine.commands[first:]
    changes = (
        "base64 -d",
        "cat >>",
        "install.sh",
        "ragon-admin swe-bench",
        "forge on",
        "apt-get",
        "key login",
    )
    assert not [c for c in again if any(change in c for change in changes)]


def test_no_forge_is_started_while_nobody_knows_the_record(role_fleet, monkeypatch):
    ForgeSettings.update_state(role=None)
    monkeypatch.setattr(NodeBrowser, "browse_service", classmethod(lambda cls, kind: []))
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision() == 0
    assert any("--no-forge" in c for c in machine.commands)
    assert not any("forge on" in c or "forge follow" in c for c in machine.commands)


def test_a_running_second_record_is_left_alone(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {"forge": True}
    machine.state.update(advertised="1", forge_state="1", forge_role="record")
    assert provision() == 0
    assert not any("forge on" in c or "forge follow" in c for c in machine.commands)


def test_a_dry_run_changes_nothing(role_fleet, capsys):
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision(dry_run=True) == 0
    writes = [
        c
        for c in machine.commands
        if re.search(
            r"base64 -d|cat >>|install\.sh|mkdir|ragon-admin swe-bench|forge on|apt-get", c
        )
    ]
    assert writes == [] and "key login" not in machine.commands
    assert role_fleet["synced"] == []
    out = capsys.readouterr().out
    assert "would: authorise id_ed25519.pub" in out and "key-only SSH" in out and "readiness" in out


def test_password_ssh_stays_on_unless_a_separate_key_login_works(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.key_login = [False]
    assert provision() == 1
    assert SSHD_DROPIN_PATH not in machine.files
    assert not any("sshd -t" in c for c in machine.commands)
    # The key works before the reload but not after: password SSH is put back.
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.key_login = [True, False]
    assert provision() == 1
    assert any(f"rm -f {SSHD_DROPIN_PATH} && systemctl reload ssh" in c for c in machine.commands)


def test_a_leftover_nopasswd_all_is_reported_never_removed(role_fleet, capsys):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.leftover = "/etc/sudoers.d/90-old\n"
    assert provision() == 0
    assert "/etc/sudoers.d/90-old grants NOPASSWD: ALL" in capsys.readouterr().out
    assert not any("90-old" in c for c in machine.commands if not c.startswith("sudo grep"))


def test_the_engine_role_installs_build_tools_and_reports_cuda(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision(role="engine") == 0
    assert any("apt-get" in c and "cmake ninja-build" in c for c in machine.commands)
    assert not any("swe-bench" in c for c in machine.commands)


def test_the_root_and_key_commands_of_a_real_session(tmp_path, monkeypatch):
    calls = []
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **kwargs: (
            calls.append((argv, kwargs.get("input")))
            or subprocess.CompletedProcess(argv, 0, "", "")
        ),
    )
    session = FleetSession(
        "new-node", "user", tmp_path, log_path=tmp_path / "log", identity=tmp_path / "id_ed25519"
    )
    session.sudo("true", SECRET)
    argv, given = calls[-1]
    assert SECRET not in " ".join(argv) and given == SECRET + "\n"
    assert SECRET not in (tmp_path / "log").read_text(encoding="utf-8")
    assert session.key_login_works()
    argv = calls[-1][0]
    for option in (
        "ControlPath=none",
        "BatchMode=yes",
        "PreferredAuthentications=publickey",
        "IdentitiesOnly=yes",
    ):
        assert option in argv
    assert argv[argv.index("-i") + 1] == str(tmp_path / "id_ed25519")


def test_the_command_line_hands_the_role_to_the_provisioner(monkeypatch):
    from dreamference.cli import main

    seen = []
    monkeypatch.setattr(NodeProvisioner, "run", lambda self: seen.append(self.options) or 0)
    monkeypatch.setattr(NodeProvisioner, "configured_model", classmethod(lambda cls: "m"))
    monkeypatch.setattr(
        "sys.argv",
        ["ragon-admin", "node", "provision", "new-node", "--role", "engine", "--dry-run"],
    )
    with pytest.raises(SystemExit) as exit_info:
        main()
    assert exit_info.value.code == 0
    assert seen[0]["role"] == "engine" and seen[0]["dry_run"] is True


def test_a_main_node_with_no_default_key_makes_one_instead_of_failing(
    role_fleet, tmp_path, monkeypatch
):
    (tmp_path / "id_ed25519.pub").unlink()
    (tmp_path / "id_ed25519").unlink()
    made = []

    def keygen(command, **kwargs):
        made.append(command)
        (tmp_path / "id_ed25519.pub").write_text(PUBLIC_KEY + "\n", encoding="utf-8")
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(subprocess, "run", keygen)
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision() == 0
    assert made and made[0][:4] == ["ssh-keygen", "-q", "-t", "ed25519"]
    assert PUBLIC_KEY in machine.files["authorized_keys"]


def test_a_dry_run_names_the_key_it_would_make_and_makes_none(role_fleet, tmp_path, capsys):
    (tmp_path / "id_ed25519.pub").unlink()
    (tmp_path / "id_ed25519").unlink()
    FakeSession.machines["new-node"] = StandIn()
    assert provision(dry_run=True) == 0
    assert not (tmp_path / "id_ed25519").exists()
    assert "would: make id_ed25519.pub on this machine" in capsys.readouterr().out


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="executes remote Linux SSH POSIX /bin/sh authorized_keys command",
)
def test_the_key_is_appended_on_a_line_of_its_own_when_the_file_has_no_final_newline(
    role_fleet, tmp_path
):
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision() == 0
    append = next(c for c in machine.commands if "cat >> ~/.ssh/authorized_keys" in c)
    (tmp_path / ".ssh").mkdir(exist_ok=True)
    keys = tmp_path / ".ssh" / "authorized_keys"
    keys.write_text("ssh-ed25519 AAAAmine owner@laptop", encoding="utf-8")
    subprocess.run(
        ["/bin/sh", "-c", append],
        input=PUBLIC_KEY + "\n",
        env={"PATH": "/usr/bin:/bin", "HOME": str(tmp_path)},
        text=True,
        check=True,
    )
    assert keys.read_text(encoding="utf-8").splitlines() == [
        "ssh-ed25519 AAAAmine owner@laptop",
        PUBLIC_KEY,
    ]


@pytest.mark.skipif(sys.platform == "win32", reason="runs the command of a POSIX machine")
def test_the_key_is_appended_only_while_nobody_else_changes_the_file(role_fleet):
    """#1443: a pairing there that read the file before wrote it back without the role's key."""
    machine = FakeSession.machines["new-node"] = StandIn()
    assert provision() == 0
    append = next(c for c in machine.commands if "cat >> ~/.ssh/authorized_keys" in c)
    keys = NodeServe.authorized_keys()
    keys.parent.mkdir(mode=0o700, exist_ok=True)
    keys.write_text("", encoding="utf-8")
    env = {"PATH": "/usr/bin:/bin", "HOME": str(Path.home())}
    with NodeServe.keys_lock():
        running = subprocess.Popen(
            ["/bin/sh", "-c", append], stdin=subprocess.PIPE, env=env, text=True
        )
        running.stdin.write(PUBLIC_KEY + "\n")
        running.stdin.close()
        with pytest.raises(subprocess.TimeoutExpired):
            running.wait(0.7)
        assert keys.read_text(encoding="utf-8") == ""
    assert running.wait(20) == 0
    assert keys.read_text(encoding="utf-8") == PUBLIC_KEY + "\n"


@pytest.mark.parametrize(
    "meta",
    ["regular file|1000|755\n", "regular file|0|775\n", "symbolic link|0|755\n"],
    ids=["owner", "mode", "symlink"],
)
def test_an_unsafe_matching_helper_is_rewritten(role_fleet, meta):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {
        HELPER_PATH: HostRootHelper.render(
            node_id="node-a", mdns_service=HostRootHelper.mdns_service_text("node-a")
        )
    }
    machine.meta = {HELPER_PATH: meta}
    assert provision() == 0
    assert any(HELPER_PATH in c and "base64 -d" in c for c in machine.commands)
    assert machine.files[HELPER_PATH] == HostRootHelper.render()


@pytest.mark.parametrize(
    "meta",
    ["regular file|1000|440\n", "regular file|0|644\n", "symbolic link|0|440\n"],
    ids=["owner", "mode", "symlink"],
)
def test_an_unsafe_matching_sudoers_dropin_is_rewritten(role_fleet, meta):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {SUDOERS_PATH: NodeRoleProvisioner.render_sudoers("user")}
    machine.meta = {SUDOERS_PATH: meta}
    assert provision() == 0
    assert any(SUDOERS_PATH in c and "base64 -d" in c for c in machine.commands)


def test_a_stale_helper_content_is_rewritten(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {HELPER_PATH: "old\n"}
    assert provision() == 0
    assert machine.files[HELPER_PATH] == HostRootHelper.render()


def test_a_safe_matching_helper_is_kept(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {HELPER_PATH: HostRootHelper.render()}
    assert provision() == 0
    assert not any(HELPER_PATH in c and "base64 -d" in c for c in machine.commands)


HELPER_DIR = "/usr/local/sbin"
SUDOERS_DIR = "/etc/sudoers.d"


@pytest.mark.parametrize(
    ("folder", "meta"),
    [
        (HELPER_DIR, "directory|1000|755\n"),
        ("/usr/local", "directory|0|775\n"),
        ("/usr", "symbolic link|0|777\n"),
        ("/", "directory|0|757\n"),
    ],
    ids=["user-owned", "group-writable", "symlinked", "root-world-writable"],
)
def test_a_helper_below_an_untrusted_folder_is_neither_kept_nor_written(role_fleet, folder, meta):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {HELPER_PATH: HostRootHelper.render()}
    machine.meta = {folder: meta}
    assert provision() != 0
    assert not any(HELPER_PATH in c and "base64 -d" in c for c in machine.commands)


def test_a_dropin_below_an_untrusted_folder_is_neither_kept_nor_written(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {SUDOERS_PATH: NodeRoleProvisioner.render_sudoers("user")}
    machine.meta = {SUDOERS_DIR: "directory|0|777\n"}
    assert provision() != 0
    assert not any(SUDOERS_PATH in c and "base64 -d" in c for c in machine.commands)


def test_trusted_folders_leave_the_helper_and_dropin_to_the_file_checks(role_fleet):
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {HELPER_PATH: HostRootHelper.render()}
    assert provision() == 0
    assert any(f"stat -c '%F|%u|%a' -- {HELPER_DIR}" in c for c in machine.commands)
    assert not any(HELPER_PATH in c and "base64 -d" in c for c in machine.commands)


def test_a_pinned_node_keeps_its_pins_after_a_role_run(role_fleet):
    ticket = "ssh-ed25519 AAAAticketkeyticketkeyticketkey admin-ticket"
    pinned = HostRootHelper.render(
        ticket,
        DESKTOP_RELEASE_PROFILE,
        node_id="node-a",
        mdns_service=HostRootHelper.mdns_service_text("node-a"),
    )
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {HELPER_PATH: pinned}
    assert provision() == 0
    assert machine.files[HELPER_PATH] == pinned
    assert not any(HELPER_PATH in c and "base64 -d" in c for c in machine.commands)


def test_a_stale_pinned_helper_is_rewritten_with_its_pins(role_fleet):
    ticket = "ssh-ed25519 AAAAticketkeyticketkeyticketkey admin-ticket"
    node_id = "node-a"
    mdns_service = HostRootHelper.mdns_service_text(node_id) + "<!-- installed service -->\n"
    pinned = HostRootHelper.render(ticket, DESKTOP_RELEASE_PROFILE, node_id, mdns_service)
    stale = pinned.replace("set -", "set -e\n#", 1)
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {HELPER_PATH: stale}
    assert provision() == 0
    assert machine.files[HELPER_PATH] == pinned
    assert any(HELPER_PATH in c and "base64 -d" in c for c in machine.commands)


@pytest.mark.parametrize(
    ("pinned_profile", "expected_profile"),
    [
        (
            'profile ragon-desktop-dev "/opt/checkout/electron" flags=(unconfined) {\n  userns,\n}\n',
            "",
        ),
        (DESKTOP_RELEASE_PROFILE, DESKTOP_RELEASE_PROFILE),
    ],
)
def test_a_role_run_keeps_only_the_release_desktop_profile_pin(
    role_fleet, pinned_profile, expected_profile
):
    ticket = "ssh-ed25519 AAAAticketkeyticketkeyticketkey admin-ticket"
    machine = FakeSession.machines["new-node"] = StandIn()
    machine.files = {HELPER_PATH: HostRootHelper.render(ticket, pinned_profile)}
    assert provision() == 0
    assert machine.files[HELPER_PATH] == HostRootHelper.render(ticket, expected_profile)
    now = HostRootHelper.installed_pins(machine.files[HELPER_PATH])
    assert now["ticket_key"].strip() == ticket
    assert now["desktop_profile"] == expected_profile


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6980: no step looks at the bridges"
)
def test_a_provisioned_secondary_keeps_no_signal_bridge(role_fleet, monkeypatch):
    """BRIDGES_ON_PRIMARY 6.2: Signal's unit takes root, which only the provisioning has."""
    machine = FakeSession.machines["new-node"] = StandIn()
    run_admin = RoleSession.run_admin

    def remote(session, arguments, **options):
        answer = run_admin(session, arguments, **options)
        if arguments == ["server", "migrate-secondary-bridges"]:
            answer.stdout = (
                "SIGNAL-UNIT ragon-signal.service\n"
                "SIGNAL-UNIT ragon-signal@backup.service\n"
                "SIGNAL-UNIT unrelated.service\n"
            )
        return answer

    monkeypatch.setattr(RoleSession, "run_admin", remote)
    assert provision() == 0
    assert (
        "sudo systemctl disable --now -- ragon-signal.service ragon-signal@backup.service"
        in machine.commands
    ), machine.commands
