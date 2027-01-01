"""`ragon-admin node provision` and `node prepare` (specs/DREAMFERENCE_RAGON_FLEET.md §14).

Nothing here reaches another machine, runs ssh, rsync or sudo, or changes this one: conftest fails
any real ssh/rsync/sudo, and every session is a stand-in that records what it was asked to do.
"""

import fnmatch
import gzip
import hashlib
import os
import shlex
import stat
import subprocess
import sys
import threading
from pathlib import Path

import pytest

from dreamference.node import fleet_session as fleet_session_module
from dreamference.node.fleet_askpass import FleetAskpass
from dreamference.node.fleet_model_plan import FleetModelPlan
from dreamference.node.fleet_probe import FleetProbe
from dreamference.node.fleet_session import REMOTE_ADMIN, FleetSession
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_prepare import FORBIDDEN, NodePrepare
from dreamference.node.node_provisioner import NodeProvisioner

ROOT = Path(__file__).resolve().parent.parent
SECRET = "correct horse battery staple"


# -- the session ---------------------------------------------------------------------------------


def test_the_host_key_is_filed_under_the_name_given_whatever_ssh_config_says(tmp_path):
    # node-b's ~/.ssh/config entry sets `HostKeyAlias gx10-3c4d`; without this option the
    # run's known-hosts file filed the key under that alias, the fingerprint printed `?` and the
    # pairing found no key to pin (the first dry run against a real machine).
    session = FleetSession("node-b", "owner", tmp_path)
    for options in (session.options(first_contact=True), session.options()):
        assert "HostKeyAlias=node-b" in options
    other_port = FleetSession("spark-1a2b.local", "owner", tmp_path, ssh_port=2222)
    assert "HostKeyAlias=spark-1a2b.local-port-2222" in other_port.options()
    assert other_port._known_host_name() == "spark-1a2b.local-port-2222"


def test_the_session_offers_only_the_keys_named_for_the_host_never_the_whole_agent(tmp_path):
    # Seven keys in an agent end a login at sshd's MaxAuthTries before its password prompt.
    for options in (
        FleetSession("spark-1a2b", "owner", tmp_path).options(first_contact=True),
        FleetSession("spark-1a2b", "owner", tmp_path).options(),
    ):
        assert "IdentitiesOnly=yes" in options


def test_session_options_keep_the_socket_private_and_forward_nothing(tmp_path):
    run_dir = FleetSession.new_run_dir()
    try:
        if os.name == "nt":
            from dreamference.node.service_key import is_private_path

            assert is_private_path(Path(run_dir))
        else:
            assert stat.S_IMODE(Path(run_dir).stat().st_mode) == 0o700
        session = FleetSession("spark-1a2b", "owner", run_dir)
        first, later = session.options(first_contact=True), session.options()
        assert f"ControlPath={Path(run_dir) / 'cm-spark-1a2b'}" in first
        assert "StrictHostKeyChecking=accept-new" in first and "StrictHostKeyChecking=yes" in later
        assert "ControlMaster=yes" in first and "ControlMaster=no" in later
        for options in (first, later):
            assert "ForwardAgent=no" in options and "ClearAllForwardings=yes" in options
            assert not any(part == "-A" or part.startswith(("-L", "-R")) for part in options)
    finally:
        Path(run_dir).rmdir()


def test_sudo_with_a_held_password_sends_it_on_stdin_and_never_logs_it(tmp_path, monkeypatch):
    seen = []

    def fake_run(command, **kwargs):
        seen.append((command, kwargs))
        return subprocess.CompletedProcess(command, 0, "done\n", "")

    monkeypatch.setattr(fleet_session_module.subprocess, "run", fake_run)
    log = tmp_path / "host.log"
    session = FleetSession("spark-1a2b", "owner", tmp_path, log_path=log)
    session.sudo("$HOME/x/ragon-admin node prepare", SECRET)
    command, kwargs = seen[0]
    assert command[-1].startswith("sudo -S -p '' ")
    assert kwargs["input"] == SECRET + "\n"
    assert SECRET not in " ".join(command)
    assert kwargs.get("env") is None or SECRET not in str(kwargs["env"])
    text = log.read_text(encoding="utf-8") + log.with_suffix(".out").read_text(encoding="utf-8")
    assert SECRET not in text and "(input: <password>)" in text


def test_sudo_without_a_password_lets_sudo_prompt_on_a_terminal(tmp_path, monkeypatch):
    seen = []
    monkeypatch.setattr(
        fleet_session_module.subprocess,
        "run",
        lambda command, **kwargs: (
            seen.append((command, kwargs)) or subprocess.CompletedProcess(command, 0, None, None)
        ),
    )
    FleetSession("h", "u", tmp_path).sudo("ragon-admin node prepare", None)
    command, kwargs = seen[0]
    assert "-t" in command and command[-1] == "sudo ragon-admin node prepare"
    assert kwargs["input"] is None and kwargs["capture_output"] is False


def test_docker_commands_after_prepare_go_through_sg(tmp_path, monkeypatch):
    seen = []
    monkeypatch.setattr(
        fleet_session_module.subprocess,
        "run",
        lambda command, **kwargs: (
            seen.append(command) or subprocess.CompletedProcess(command, 0, "", "")
        ),
    )
    FleetSession("h", "u", tmp_path).run_admin(["searxng", "start"], docker=True)
    assert seen[0][-1].startswith("sg docker -c ")
    assert "searxng start" in seen[0][-1]


def test_opening_the_master_hands_ssh_the_askpass_script_not_the_password(tmp_path, monkeypatch):
    seen = []

    def fake_run(command, **kwargs):
        seen.append((command, kwargs))
        return subprocess.CompletedProcess(command, 0)

    monkeypatch.setattr(fleet_session_module.subprocess, "run", fake_run)
    askpass = FleetAskpass(tmp_path, {"h": SECRET})
    session = FleetSession("h", "u", tmp_path)
    session.askpass_env = askpass.environment("h")
    assert session.open()
    command, kwargs = seen[0]
    assert "-f" in command and "-N" in command
    assert kwargs["env"]["SSH_ASKPASS_REQUIRE"] == "force"
    assert SECRET not in str(kwargs["env"]) and SECRET not in " ".join(command)
    # `-f` keeps the master running with what it inherited: never a pipe this process waits on.
    assert kwargs["stdout"] == subprocess.DEVNULL and kwargs.get("capture_output") is None


# -- askpass ---------------------------------------------------------------------------------------


@pytest.mark.skipif(
    sys.platform == "win32",
    reason=(
        "FleetAskpass requires POSIX AF_UNIX peer credentials "
        "(SO_PEERCRED or LOCAL_PEERCRED) and fails closed on Windows by design"
    ),
)
def test_askpass_answers_its_own_host_over_the_socket(tmp_path, monkeypatch, capsys):
    run_dir = Path(FleetSession.new_run_dir())
    askpass = FleetAskpass(run_dir, {"spark-1": SECRET})
    before = set(threading.enumerate())
    askpass.start("/usr/bin/false")
    try:
        assert stat.S_IMODE(Path(askpass.socket_path).stat().st_mode) == 0o600
        assert "node askpass" in askpass.script_path.read_text(encoding="utf-8")
        for key, value in askpass.environment("spark-1").items():
            monkeypatch.setenv(key, value)
        assert FleetAskpass.ask() == 0
        assert capsys.readouterr().out == SECRET + "\n"
        monkeypatch.setenv("RAGON_ASKPASS_HOST", "someone-else")
        assert FleetAskpass.ask() == 1
        assert capsys.readouterr().out == ""
    finally:
        askpass.stop()
        Path(run_dir).rmdir()
    # Its answering thread ends with it (one left waiting in accept() made every later fork in
    # the process warn that it was multi-threaded).
    assert set(threading.enumerate()) <= before


def test_askpass_without_a_run_prints_nothing(monkeypatch, capsys):
    monkeypatch.delenv("RAGON_ASKPASS_SOCKET", raising=False)
    assert FleetAskpass.ask() == 1
    assert capsys.readouterr().out == ""


# -- node prepare ----------------------------------------------------------------------------------


@pytest.fixture
def machine(monkeypatch):
    """A machine whose readings the test sets; nothing on the real one is read."""
    state = {
        "host": [],
        "docker": None,
        "linger": False,
        "avahi": None,
        "sandbox": None,
        "telemetry": None,
    }
    from dreamference.node import node_prepare

    monkeypatch.setattr(
        NodePrepare, "_host_steps", classmethod(lambda cls, user: list(state["host"]))
    )
    monkeypatch.setattr(NodePrepare, "_docker_step", classmethod(lambda cls, user: state["docker"]))
    monkeypatch.setattr(NodePrepare, "_avahi_step", classmethod(lambda cls, user: state["avahi"]))
    monkeypatch.setattr(NodePrepare, "_sandbox_step", classmethod(lambda cls: state["sandbox"]))
    monkeypatch.setattr(NodePrepare, "_telemetry_step", classmethod(lambda cls: state["telemetry"]))
    monkeypatch.setattr(
        node_prepare.Path,
        "exists",
        lambda self: state["linger"] if "linger" in str(self) else Path.is_file(self),
    )
    return state


def test_prepare_refuses_without_root(monkeypatch, capsys):
    monkeypatch.setattr(os, "geteuid", lambda: 1000, raising=False)
    assert NodePrepare.run() is False
    assert "sudo ragon-admin node prepare" in capsys.readouterr().out


def test_prepare_refuses_without_sudo_user(monkeypatch, capsys):
    monkeypatch.setattr(os, "geteuid", lambda: 0, raising=False)
    monkeypatch.delenv("SUDO_USER", raising=False)
    assert NodePrepare.run() is False
    assert "SUDO_USER" in capsys.readouterr().out


def test_prepare_on_a_ready_machine_changes_nothing(machine, monkeypatch):
    machine["linger"] = True
    ran = []
    monkeypatch.setattr(os, "geteuid", lambda: 0, raising=False)
    monkeypatch.setenv("SUDO_USER", "owner")
    monkeypatch.setattr(
        NodePrepare, "_execute", classmethod(lambda cls, command: ran.append(command) or True)
    )
    assert NodePrepare.steps("owner") == []
    assert NodePrepare.run() is True and ran == []


def test_prepare_runs_exactly_the_missing_steps(machine):
    machine["docker"] = {
        "name": "Docker without sudo",
        "why": "x",
        "commands": [["usermod", "-aG", "docker", "owner"]],
    }
    machine["telemetry"] = {
        "name": "NVIDIA's telemetry",
        "why": "x",
        "commands": [["systemctl", "disable", "--now", "nvidia-dgx-telemetry"]],
    }
    names = [step["name"] for step in NodePrepare.steps("owner")]
    assert names == ["Docker without sudo", "lingering", "NVIDIA's telemetry"]
    linger = NodePrepare.steps("owner")[1]
    assert linger["commands"] == [["loginctl", "enable-linger", "owner"]]


def test_the_real_steps_never_touch_ssh_the_network_accounts_or_apt(monkeypatch):
    # Every reading says "missing", so every step that has commands produces them.
    from dreamference.node import node_prepare
    from dreamference.vllm_server.sandbox_prerequisite import SandboxPrerequisite

    monkeypatch.setattr(NodePrepare, "_host_steps", classmethod(lambda cls, user: []))
    monkeypatch.setattr(
        node_prepare,
        "grp",
        type("Grp", (), {"getgrnam": staticmethod(lambda name: type("G", (), {"gr_mem": []})())})(),
    )
    monkeypatch.setattr(NodePrepare, "_primary_group", classmethod(lambda cls, user: "owner"))
    monkeypatch.setattr(NodePrepare, "_systemctl", classmethod(lambda cls, verb, unit: "enabled"))
    monkeypatch.setattr(NodePrepare, "_profile_loaded", classmethod(lambda cls: False))
    monkeypatch.setattr(
        SandboxPrerequisite,
        "fix_commands",
        classmethod(
            lambda cls: [
                ["install", "-m", "644", "/tmp/p", "/etc/apparmor.d/ragon-bwrap"],
                ["apparmor_parser", "-r", "/etc/apparmor.d/ragon-bwrap"],
            ]
        ),
    )
    monkeypatch.setattr(
        node_prepare,
        "pwd",
        type(
            "Pwd",
            (),
            {
                "getpwnam": staticmethod(
                    lambda name: type("P", (), {"pw_uid": 4242, "pw_gid": 4242})()
                )
            },
        )(),
    )
    steps = NodePrepare.steps("owner")
    names = [step["name"] for step in steps]
    assert "NVIDIA's telemetry" in names and "lingering" in names and "Docker without sudo" in names
    for step in steps:
        for command in step.get("commands", []):
            joined = " ".join(command)
            assert not any(word in joined for word in FORBIDDEN), joined


def test_prepare_refuses_a_forbidden_command_even_if_asked(monkeypatch, capsys):
    called = []
    monkeypatch.setattr(subprocess, "run", lambda *a, **k: called.append(a))
    assert NodePrepare._execute(["systemctl", "restart", "sshd"]) is False
    assert called == [] and "never runs" in capsys.readouterr().out


# -- the probe --------------------------------------------------------------------------------------


def test_the_probe_reads_and_never_writes():
    script = FleetProbe.script(
        ["models--a--b"], ["lmsysorg/sglang@sha256:abc", "dreamference-vllm:1"]
    )
    for writer in (
        "rm ",
        "mv ",
        "cp ",
        " > /",
        "usermod",
        "systemctl disable",
        "docker pull",
        "docker load",
    ):
        assert writer not in script
    assert "model:models--a--b" in script and "image:dreamference-vllm:1" in script


@pytest.mark.skipif(
    sys.platform == "win32", reason="FleetProbe.script generates a POSIX sh probe for Linux SSH"
)
def test_a_folder_or_image_name_with_shell_characters_is_only_a_name(tmp_path):
    folder, image = "m; touch PWN #", "i$(touch PWN)"
    body = FleetProbe.script([folder], [image])
    lines = [ln for ln in body.splitlines() if ln.startswith(("[ -d", "( docker"))]
    script = "\n".join(
        [
            'v() { printf \'%s=%s\\n\' "$1" "$2"; }',
            f"hub={tmp_path}",
            "docker() { return 1; }",
            "sg() { return 1; }",
            *lines,
        ]
    )

    done = subprocess.run(["sh", "-c", script], cwd=tmp_path, capture_output=True, text=True)

    assert not (tmp_path / "PWN").exists()
    assert done.stdout.splitlines() == [f"model:{folder}=0", f"image:{image}=0"]


def test_the_probe_output_is_parsed_and_judged():
    state = FleetProbe.parse(
        "dgx=1\ngpu=NVIDIA GB10\ndocker_group=1\nlinger=1\navahi_file=1\n"
        "sandbox_profile=0\nuserns_restricted=1\ntelemetry=enabled\nmodel:m1=1\nmodel:m2=0\n"
        "image:i1=0\nnoise line\n"
    )
    assert FleetProbe.is_gb10(state)
    assert not FleetProbe.prepared(state)
    assert FleetProbe.missing_models(state, ["m1", "m2"]) == ["m2"]
    assert FleetProbe.missing_images(state, ["i1"]) == ["i1"]
    state.update(sandbox_profile="1", telemetry="disabled")
    assert FleetProbe.prepared(state)
    assert not FleetProbe.is_gb10({"dgx": "0", "gpu": "NVIDIA H100"})
    assert FleetProbe.is_strix_halo({"strix": "1"})
    assert not FleetProbe.is_strix_halo({"strix": "0"})


def test_strix_halo_daemon_json_merges_attempts_without_nvidia_runtime():
    from dreamference.node.node_role_provisioner import NodeRoleProvisioner

    merged = NodeRoleProvisioner.merge_daemon_json("", nvidia_runtime=False)
    assert merged is not None and '"nvidia"' not in merged
    assert NodeRoleProvisioner.merge_daemon_json(merged, nvidia_runtime=False) is None


# -- the model plan ------------------------------------------------------------------------------


def test_registry_images_are_pulled_and_local_tags_copied():
    assert FleetModelPlan.from_registry("lmsysorg/sglang@sha256:" + "a" * 64)
    assert FleetModelPlan.from_registry("docker.io/searxng/searxng:latest")
    assert not FleetModelPlan.from_registry("dreamference-vllm-dflash:0.23.0-aeon-dense1")


def test_the_plan_for_each_offered_model(monkeypatch):
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

    monkeypatch.setattr(
        FleetModelPlan,
        "_embedding_folder",
        classmethod(lambda cls: "models--nomic-ai--nomic-embed-text-v1.5"),
    )
    for key, spec in ModelMatrixRegistry.MATRIX.items():
        if getattr(spec, "is_diffusion", False):
            continue
        plan = FleetModelPlan.plan(key)
        assert plan["folders"][0].startswith("models--")
        assert "models--nomic-ai--nomic-embed-text-v1.5" in plan["folders"]
        assert plan["image"] in plan["copy_images"] + plan["pull_images"]
        assert "docker.io/searxng/searxng:latest" in plan["pull_images"]


def test_insufficient_disk_is_refused_before_any_copy():
    assert FleetModelPlan.fits(100, 50 * 1024**3)
    assert not FleetModelPlan.fits(60, 50 * 1024**3)


def test_a_node_short_of_disk_that_has_every_model_is_not_refused():
    # Nothing to copy needs no margin: a full node that has the model can still be updated.
    assert FleetModelPlan.fits(5, 0)
    assert FleetModelPlan.fits(0, 0)


# -- discovery -------------------------------------------------------------------------------------


def avahi_line(service, name, host, address):
    return f'=;wlp1s0;IPv4;{name};{service};local;{host};{address};22;"x=1"'


def test_discovery_lists_new_gb10s_and_leaves_out_nodes_and_others(monkeypatch):
    ssh = "\n".join(
        [
            avahi_line("_ssh._tcp", "spark-1a2b", "spark-1a2b.local", "10.0.0.5"),
            avahi_line("_ssh._tcp", "gx10-1a2b", "gx10-1a2b.local", "10.0.0.2"),
            avahi_line("_ssh._tcp", "laptop", "laptop.local", "10.0.0.9"),
        ]
    )
    nodes = [{"name": "gx10-1a2b", "host": "gx10-1a2b.local", "address": "10.0.0.2"}]
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: nodes))
    monkeypatch.setattr(
        NodeBrowser,
        "browse_service",
        classmethod(lambda cls, service, timeout=6: NodeBrowser.parse(ssh, service)),
    )
    found = NodeBrowser.unprovisioned()
    assert [entry["host"] for entry in found] == ["spark-1a2b.local"]
    assert [entry["host"] for entry in NodeBrowser.unprovisioned(match="^lap")] == ["laptop.local"]


# -- pairing -----------------------------------------------------------------------------------------


def test_a_host_key_different_from_the_pinned_one_is_refused(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(
        NodePairing, "known_hosts", classmethod(lambda cls: tmp_path / "known_hosts")
    )
    assert NodePairing.pin_host_keys("abcdef12", ["ssh-ed25519 AAAAone"])
    assert NodePairing.pin_host_keys("abcdef12", ["ssh-ed25519 AAAAone"])
    assert (tmp_path / "known_hosts").read_text(encoding="utf-8").count("ragon-node-abcdef12") == 1
    assert not NodePairing.pin_host_keys("abcdef12", ["ssh-ed25519 AAAAtwo"])
    assert "differs" in capsys.readouterr().out


def test_node_add_falls_back_to_a_login_when_no_browse_finds_it(monkeypatch):
    monkeypatch.setattr(NodePairing, "discover", classmethod(lambda cls, name: None))
    called = []
    monkeypatch.setattr(
        NodePairing,
        "add_by_login",
        classmethod(lambda cls, address, user, port: called.append((address, user, port)) or True),
    )
    assert NodePairing.add("10.0.0.5", user="owner")
    assert called == [("10.0.0.5", "owner", 22)]


# -- a whole run, against stand-in machines ----------------------------------------------------------


class StandIn:
    """A machine as the provisioner sees it through its session: readings and recorded commands."""

    def __init__(self, ready=False, gb10=True):
        self.commands = []
        self.state = {
            "dgx": "1" if gb10 else "0",
            "gpu": "NVIDIA GB10" if gb10 else "x",
            "admin": "0",
            "bundle": "",
            "docker_group": "0",
            "linger": "0",
            "avahi_file": "0",
            "advertised": "0",
            "sandbox_profile": "0",
            "userns_restricted": "1",
            "telemetry": "enabled",
            "free_gb": "500",
            "hub": "/home/user/.cache/huggingface/hub",
            "node_id": "feedface1234",
        }
        self.prepare_fails = self.stop_fails = False
        self.copied = self.pulled = False
        if ready:
            self.become_ready()
            self.state["advertised"] = "1"
            self.copied = self.pulled = True

    def become_ready(self):
        self.state.update(
            admin="1",
            bundle="this-test",
            docker_group="1",
            linger="1",
            avahi_file="1",
            sandbox_profile="1",
            telemetry="disabled",
        )

    def probe_output(self, folders, images):
        lines = [f"{k}={v}" for k, v in self.state.items()]
        lines += [f"model:{f}={int(self.copied)}" for f in folders] + [
            f"image:{i}={int(self.pulled)}" for i in images
        ]
        return "\n".join(lines) + "\n"


class FakeSession:
    machines = {}  # noqa: RUF012
    order = []  # noqa: RUF012

    def __init__(self, host, user, run_dir, ssh_port=22, log_path=None):
        self.host, self.user, self.ssh_port = host, user, ssh_port
        self.machine = FakeSession.machines[host]
        self.log_path = log_path
        self.askpass_env = None

    def name_log(self, stem):
        pass

    def open(self):
        FakeSession.order.append(("open", self.host))
        return True

    def close(self):
        pass

    def host_key_fingerprint(self):
        return "abc"

    def host_key_lines(self):
        return ["ssh-ed25519 AAAAkey"]

    def run(self, script, input_text=None, terminal=False, secret_input=False, timeout=None):
        if "dgx-release" in script:
            folders = [
                line.split("v model:")[1].split()[0]
                for line in script.splitlines()
                if "v model:" in line
            ]
            images = [
                line.split("v image:")[1].split()[0]
                for line in script.splitlines()
                if "v image:" in line
            ]
            return subprocess.CompletedProcess(
                script, 0, self.machine.probe_output(folders, images), ""
            )
        self.machine.commands.append(script)
        FakeSession.order.append(("run", self.host, script))
        if "install.sh" in script:
            self.machine.state.update(admin="1", bundle="this-test")
        if "node enable" in script:
            self.machine.state.update(advertised="1")
        if "--forge-record " in script and "--forge-record unknown" not in script:
            self.machine.state.update(forge_state="1", forge_role="mirror")
        named = any(word in script for word in ("--forge-record ", "forge on ", "forge follow "))
        if named and not any(word in script for word in ("unknown", "--help")):
            # Its forge runs from here on, as the probe's live look sees it.
            self.machine.state.update(
                forge_role="mirror",
                forge_advertised="mirror",
                forge_unit="active",
                forge_container="true",
            )
        if "docker pull" in script:
            self.machine.pulled = True
        if "searxng start" in script:
            self.machine.state["searxng"] = "true"
        if "main-model set" in script:
            self.machine.state["model"] = script.split()[-1]
        if "host check" in script:
            return subprocess.CompletedProcess(
                script, 0 if self.machine.state["linger"] == "1" else 1, "", ""
            )
        return subprocess.CompletedProcess(script, 0, "", "")

    def _run_with_model_hashes(self, run, script, input_text=None, *args, **options):
        if "sha256sum" not in script:
            return run(self, script, input_text, *args, **options)
        checksums = {
            "weights.safetensors": hashlib.sha256(b"weights").hexdigest(),
            "config.json": hashlib.sha256(b"{}").hexdigest(),
            "tokenizer.json": hashlib.sha256(b"{}").hexdigest(),
            "../../refs/main": hashlib.sha256(b"revision").hexdigest(),
        }
        out = "".join(f"{checksums[name]}  {name}\n" for name in input_text.split())
        return subprocess.CompletedProcess(script, 0 if self.machine.copied else 1, out, "")

    def run_admin(self, arguments, timeout=None, docker=False):
        ran = self.run("ragon-admin " + " ".join(arguments))
        if arguments == ["server", "stop"] and self.machine.stop_fails:
            return subprocess.CompletedProcess(arguments, 1, "", "refused")
        return ran

    def sudo(self, line, password):
        self.machine.commands.append(f"sudo {line}")
        FakeSession.order.append(("sudo", self.host, password))
        if "python3-venv" in line:
            self.machine.state["venv"] = "1"
            return subprocess.CompletedProcess(line, 0, "", "")
        if self.machine.prepare_fails:
            return subprocess.CompletedProcess(line, 1, "boom", "")
        self.machine.become_ready()
        return subprocess.CompletedProcess(line, 0, "", "")

    def rsync(self, source, destination, **options):
        self.machine.commands.append(f"rsync {source} {destination}")
        if "models--" in str(source):
            self.machine.copied = True
        return subprocess.CompletedProcess([], 0, "", "")

    def pipe_into(self, producer, remote_line):
        self.machine.commands.append(f"pipe {producer}")
        return 0


@pytest.fixture
def fleet(tmp_path, monkeypatch):
    from dreamference.hardware import resolve_model_hf_repo
    from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS
    from dreamference.node import node_provisioner

    FakeSession.machines, FakeSession.order = {}, []
    run = FakeSession.run
    monkeypatch.setattr(
        FakeSession,
        "run",
        lambda self, script, *args, **options: self._run_with_model_hashes(
            run, script, *args, **options
        ),
    )
    monkeypatch.setattr(node_provisioner, "FleetSession", FakeSession)
    monkeypatch.setattr(
        FakeSession, "new_run_dir", classmethod(lambda cls: tmp_path / "run"), raising=False
    )
    monkeypatch.setattr(
        node_provisioner.FleetSession,
        "with_docker_group",
        staticmethod(lambda line: f"sg docker -c '{line}'"),
        raising=False,
    )
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    (bundle / "VERSION").write_text("this-test\n", encoding="utf-8")
    monkeypatch.setattr(
        node_provisioner.FleetBundle, "build", classmethod(lambda cls, source="this": bundle)
    )
    monkeypatch.setattr(
        FleetModelPlan,
        "plan",
        classmethod(
            lambda cls, key: {
                "folders": ["models--org--m"],
                "image": "lmsysorg/sglang@sha256:x",
                "copy_images": [],
                "pull_images": ["lmsysorg/sglang@sha256:x", "docker.io/searxng/searxng:latest"],
            }
        ),
    )
    monkeypatch.setattr(
        FleetModelPlan,
        "local_folders",
        classmethod(lambda cls, folders: [tmp_path / f for f in folders]),
    )
    monkeypatch.setattr(
        FleetModelPlan,
        "bytes_needed",
        classmethod(lambda cls, folders: 10 * 1024**3 * len(folders)),
    )
    monkeypatch.setattr(FleetModelPlan, "hub", classmethod(lambda cls: tmp_path))
    root = tmp_path / "models--org--m"
    (root / "refs").mkdir(parents=True)
    (root / "refs" / "main").write_text("revision", encoding="utf-8")
    snapshot = root / "snapshots" / "revision"
    snapshot.mkdir(parents=True)
    (snapshot / "weights.safetensors").write_bytes(b"weights")
    (snapshot / "config.json").write_text("{}", encoding="utf-8")
    (snapshot / "tokenizer.json").write_text("{}", encoding="utf-8")
    paired = {}
    monkeypatch.setattr(
        NodePairing, "find", classmethod(lambda cls, name, browse=True: paired.get(name))
    )
    monkeypatch.setattr(
        NodePairing, "find_on_record", classmethod(lambda cls, name: paired.get(name))
    )

    def pair(cls, session, held):
        record = {
            "node": session.machine.state["node_id"] + session.host,
            "name": session.host,
            "address": session.host,
            "user": session.user,
        }
        paired[record["node"]] = record
        return record

    monkeypatch.setattr(NodePairing, "pair_over_session", classmethod(pair))
    monkeypatch.setattr(NodePairing, "_save", classmethod(lambda cls, record: None))
    # These records are not on disk, so the locked update would find no pairing.
    monkeypatch.setattr(NodePairing, "_update", classmethod(lambda cls, record, *_: True))
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(
            lambda cls, record, request, capture=True, input_text=None: subprocess.CompletedProcess(
                [], 0, '{"model_port": 8000}', ""
            )
        ),
    )
    served = resolve_model_hf_repo(DEFAULT_MODEL_ALIAS)
    monkeypatch.setattr(NodeProvisioner, "_served_model", lambda self, host, port: served)
    monkeypatch.setattr(NodeProvisioner, "_verify", lambda self, host, port, model: "ok")
    monkeypatch.setattr(
        NodeProvisioner, "configured_model", classmethod(lambda cls: "qwen3.8-27b-nvfp4-dflash2")
    )
    monkeypatch.setattr(
        NodeProvisioner, "_admin_executable", classmethod(lambda cls: "/usr/bin/false")
    )
    monkeypatch.setattr(NodeProvisioner, "print_summary", lambda self: None)
    # A stand-in's name resolves as given; no real lookup (mDNS) from a test.
    monkeypatch.setattr(
        NodeProvisioner, "_resolves", classmethod(lambda cls, name: name in FakeSession.machines)
    )
    asked = []
    monkeypatch.setattr(
        node_provisioner.getpass, "getpass", lambda prompt: asked.append(prompt) or SECRET
    )
    monkeypatch.setattr(node_provisioner.getpass, "getuser", lambda: "owner")

    class Askpass:
        def __init__(self, run_dir, passwords):
            self.passwords = passwords

        def start(self, admin):
            FakeSession.order.append(("askpass",))

        def environment(self, host):
            return {"RAGON_ASKPASS_HOST": host}

        def stop(self):
            pass

    monkeypatch.setattr(node_provisioner, "FleetAskpass", Askpass)
    monkeypatch.setattr(node_provisioner.shutil, "rmtree", lambda *a, **k: None)
    return {"asked": asked, "paired": paired}


def provision(hosts, **options):
    return NodeProvisioner(hosts, options).run()


def test_one_new_machine_goes_all_the_way(fleet):
    FakeSession.machines = {"spark-1": StandIn()}
    assert provision(["spark-1"]) == 0
    commands = FakeSession.machines["spark-1"].commands
    assert any(
        "install.sh --from" in c
        and "--no-host-setup" in c
        and "--no-advertise" in c
        and "--no-model" in c
        for c in commands
    )
    assert any(c.startswith("sudo ") and "node prepare" in c for c in commands)
    assert any("node enable --no-web" in c for c in commands)
    assert any("docker pull lmsysorg/sglang@sha256:x" in c for c in commands)
    assert any("searxng start" in c for c in commands)
    # The default model needs no assignment: an unset config already means it.
    assert not any("main-model set" in c for c in commands)
    # One host: ragon-admin never asks for (or holds) a password; ssh and sudo prompt themselves.
    assert fleet["asked"] == []
    assert ("sudo", "spark-1", None) in FakeSession.order


def test_with_several_machines_every_question_comes_before_any_install(fleet):
    FakeSession.machines = {"spark-1": StandIn(), "spark-2": StandIn()}
    assert provision(["spark-1", "spark-2"]) == 0
    assert len(fleet["asked"]) == 1  # one password for all, by default
    first_install = next(
        i
        for i, entry in enumerate(FakeSession.order)
        if entry[0] == "run" and "install.sh" in entry[2]
    )
    opens = [i for i, entry in enumerate(FakeSession.order) if entry[0] == "open"]
    assert len(opens) == 2 and max(opens) < first_install
    assert ("sudo", "spark-1", SECRET) in FakeSession.order


def test_per_host_password_asks_each_machine(fleet):
    FakeSession.machines = {"spark-1": StandIn(), "spark-2": StandIn()}
    assert provision(["spark-1", "spark-2"], per_host_password=True) == 0
    assert len(fleet["asked"]) == 2


def test_a_second_run_on_a_finished_node_changes_nothing(fleet):
    FakeSession.machines = {"spark-1": StandIn()}
    assert provision(["spark-1"]) == 0
    sent = FakeSession.machines["spark-1"].commands
    copies = [c for c in sent if c.startswith("rsync ") and c.endswith("/hub/models--org--m")]
    assert len(copies) == 1
    FakeSession.machines["spark-1"].commands.clear()
    assert provision(["spark-1"]) == 0
    commands = FakeSession.machines["spark-1"].commands
    # The stand-in reports no running bridge units on this already provisioned node.
    scan = "ragon-admin server migrate-secondary-bridges"
    assert commands.count(scan) == 1
    changing = [command for command in commands if "host check" not in command and command != scan]
    assert changing == []


def test_a_new_model_without_restart_is_reported_pending(fleet):
    FakeSession.machines = {"spark-1": StandIn()}
    target = "qwen3.8-27b-minima-nvfp4-dflash2"
    provisioner = NodeProvisioner(["spark-1"], {"model": target})

    exit_code = provisioner.run()

    assert FakeSession.machines["spark-1"].state["model"] == target
    assert provisioner.results["spark-1"]["state"] == "restart pending"
    assert provisioner.results["spark-1"]["left"] == "ragon-admin node provision spark-1 --restart"
    assert exit_code == 1


def test_a_failure_stops_that_machine_only_and_the_run_reports_it(fleet, capsys):
    broken, fine = StandIn(), StandIn()
    broken.prepare_fails = True
    FakeSession.machines = {"spark-1": broken, "spark-2": fine}
    assert provision(["spark-1", "spark-2"]) == 1
    assert not any("node enable" in c for c in broken.commands)
    assert any("node enable" in c for c in fine.commands)
    assert "spark-1: node prepare" in capsys.readouterr().out


def test_a_machine_claiming_a_paired_nodes_id_does_not_take_over_its_pairing(
    fleet, tmp_path, monkeypatch, capsys
):
    # The probe's node id is the machine's own word: another machine (or a clone) that reports a
    # paired node's id must not be given that node's record and have its address rewritten.
    monkeypatch.setattr(
        NodePairing, "known_hosts", classmethod(lambda cls: tmp_path / "known_hosts")
    )
    paired = {"node": "feedface1234", "name": "spark-2", "address": "spark-2", "user": "owner"}
    fleet["paired"]["feedface1234"] = paired
    assert NodePairing.pin_host_keys("feedface1234", ["ssh-ed25519 AAAAreal"])
    FakeSession.machines = {"spark-9": StandIn()}
    assert provision(["spark-9"]) == 1
    assert paired["address"] == "spark-2"
    assert "differs" in capsys.readouterr().out


def test_a_machine_that_is_not_a_gb10_is_left_untouched(fleet):
    FakeSession.machines = {"box": StandIn(gb10=False)}
    assert provision(["box"]) == 1
    assert FakeSession.machines["box"].commands == []


def test_a_dry_run_reads_and_changes_nothing(fleet, capsys):
    FakeSession.machines = {"spark-1": StandIn()}
    assert provision(["spark-1"], dry_run=True) == 0
    assert FakeSession.machines["spark-1"].commands == []
    out = capsys.readouterr().out
    assert "would change" in out and "node prepare" in out


def test_another_model_is_assigned_there(fleet, vllm_recipes, monkeypatch):
    FakeSession.machines = {"spark-1": StandIn()}
    target = "test-vllm-nvfp4"
    monkeypatch.setattr(NodeProvisioner, "_served_model", lambda self, host, port: target)
    assert provision(["spark-1"], model=target) == 0
    assert any(
        "main-model set test-vllm-nvfp4" in c for c in FakeSession.machines["spark-1"].commands
    )


def test_web_is_off_unless_asked(fleet):
    FakeSession.machines = {"spark-1": StandIn()}
    provision(["spark-1"], web=True)
    commands = FakeSession.machines["spark-1"].commands
    assert any(c.endswith("node enable --no-forge") for c in commands)
    # The web UI is `ragon web`, which `node enable` puts on the LAN; nothing else is installed (ASK §19).
    assert not any(
        word in c for c in commands for word in ("chat start", "configure", "ragon start")
    )


def test_a_dry_run_with_web_names_ragon_web(fleet, capsys):
    FakeSession.machines = {"spark-1": StandIn()}
    assert provision(["spark-1"], dry_run=True, web=True) == 0
    out = capsys.readouterr().out
    assert "ragon web" in out and "--no-web" not in out and "chat start" not in out


def test_python3_venv_is_installed_as_root_before_the_install_needs_it(fleet):
    machine = StandIn()
    machine.state["venv"] = "0"
    FakeSession.machines = {"spark-1": machine}
    assert provision(["spark-1"]) == 0
    venv = next(i for i, c in enumerate(machine.commands) if "apt-get" in c and "python3-venv" in c)
    install = next(i for i, c in enumerate(machine.commands) if "install.sh --from" in c)
    prepare = next(i for i, c in enumerate(machine.commands) if "node prepare" in c)
    assert machine.commands[venv].startswith("sudo ") and venv < install < prepare
    FakeSession.machines["spark-1"].commands.clear()
    assert provision(["spark-1"]) == 0
    assert not any("python3-venv" in c for c in machine.commands)


def test_a_bare_name_that_does_not_resolve_is_reached_by_mdns(fleet):
    FakeSession.machines = {"spark-1a2b.local": StandIn()}
    assert provision(["spark-1a2b"]) == 0
    assert any("install.sh --from" in c for c in FakeSession.machines["spark-1a2b.local"].commands)


def test_all_reaches_each_paired_node_by_its_id_never_by_its_remembered_address(
    fleet, monkeypatch, capsys
):
    records = [
        {"node": "aaaa1111", "name": "spark-old", "address": "192.0.2.7", "user": "engine"},
        {"node": "bbbb2222", "name": "spark-gone", "address": "192.0.2.8", "user": "owner"},
    ]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda cls: records))
    resolved = []
    found = {"aaaa1111": "198.51.100.4"}
    monkeypatch.setattr(
        NodePairing,
        "resolve",
        classmethod(
            lambda cls, record: resolved.append(record["node"]) or found.get(record["node"])
        ),
    )
    FakeSession.machines = {
        "198.51.100.4": StandIn(),
        "192.0.2.7": StandIn(),
        "192.0.2.8": StandIn(),
    }
    sessions = []
    original = FakeSession.__init__

    def record_init(self, host, user, run_dir, ssh_port=22, log_path=None):
        sessions.append((host, user))
        original(self, host, user, run_dir, ssh_port, log_path)

    monkeypatch.setattr(FakeSession, "__init__", record_init)
    assert provision([], all=True) == 1
    assert resolved == ["aaaa1111", "bbbb2222"]
    assert sessions == [("198.51.100.4", "engine")]
    assert (
        FakeSession.machines["192.0.2.7"].commands == []
        and FakeSession.machines["192.0.2.8"].commands == []
    )
    assert "spark-gone: connect: off the network" in capsys.readouterr().out


def test_a_dry_run_of_a_finished_paired_node_names_only_what_differs(fleet, capsys):
    machine = StandIn(ready=True)
    machine.state["searxng"] = "true"
    FakeSession.machines = {"spark-1": machine}
    fleet["paired"][machine.state["node_id"]] = {"node": machine.state["node_id"]}
    assert provision(["spark-1"], dry_run=True, no_start=True) == 0
    out = capsys.readouterr().out
    assert machine.commands == []
    absent_words = (
        "install Ragon",
        "python3-venv",
        "main-model set",
        "pair (",
        "copy models",
        "image ",
        "start the",
    )
    for absent in absent_words:
        assert absent not in out
    assert "replace Ragon this-test" in out


def test_the_bundle_carries_every_binary_install_sh_installs():
    from dreamference.node.fleet_bundle import OPTIONAL_BINARIES, REQUIRED_BINARIES

    script = (ROOT / "install.sh").read_text(encoding="utf-8")
    names = set()
    for line in script.splitlines():
        line = line.strip()
        for prefix in (
            'REQUIRED="',
            'OPTIONAL="',
            '[ "$(uname -s)" = Linux ] && OPTIONAL="$OPTIONAL ',
            '[ "$ROLE" = node ] && is_gb10 && ADVISOR="',
        ):
            if line.startswith(prefix):
                names |= set(line[len(prefix) :].rstrip('"').split())
    assert names and names == set(REQUIRED_BINARIES) | set(OPTIONAL_BINARIES)


def test_an_unknown_model_is_refused_before_connecting(fleet):
    FakeSession.machines = {"spark-1": StandIn()}
    assert provision(["spark-1"], model="no-such-model") == 1
    assert FakeSession.order == []


# -- install.sh --from -------------------------------------------------------------------------------

TARGET = "aarch64-unknown-linux-gnu"


def make_bundle(folder, corrupt=None):
    folder.mkdir()
    sums = []
    for name in ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch"):
        archive = gzip.compress(f"#!/bin/sh\necho {name} from the bundle\n".encode())
        sums.append(f"{hashlib.sha256(archive).hexdigest()}  {name}-{TARGET}.gz")
        (folder / f"{name}-{TARGET}.gz").write_bytes(archive + (b"x" if name == corrupt else b""))
    (folder / f"ragon-{TARGET}.sha256sums").write_text("\n".join(sums) + "\n", encoding="utf-8")
    (folder / "VERSION").write_text("this-abc123\n", encoding="utf-8")
    return folder


def run_install_from(home, bundle):
    if sys.platform == "win32":
        pytest.skip("install.sh --from is the Linux/macOS POSIX shell bundle installer")
    fake_bin = Path(home) / "fakebin"
    fake_bin.mkdir(exist_ok=True)
    for name, script in (
        ("uname", 'case "$1" in -s) echo Linux;; -m) echo aarch64;; *) echo Linux;; esac'),
        ("nvidia-smi", 'echo "Other GPU"'),
        ("curl", "echo curl must not run >&2; exit 99"),
    ):
        (fake_bin / name).write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
        (fake_bin / name).chmod(0o755)
    env = {"HOME": str(home), "PATH": f"{fake_bin}:/usr/bin:/bin"}
    return subprocess.run(
        ["bash", str(ROOT / "install.sh"), "--from", str(bundle), "--role", "client"],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        stdin=subprocess.DEVNULL,
        timeout=60,
        check=False,
    )


def test_install_from_a_bundle_uses_no_network_and_records_the_version(tmp_path):
    bundle = make_bundle(tmp_path / "bundle")
    result = run_install_from(tmp_path, bundle)
    assert result.returncode == 0, result.stderr
    assert "curl must not run" not in result.stderr
    link = tmp_path / ".local" / "bin" / "ragon"
    assert (
        subprocess.run([str(link)], capture_output=True, text=True).stdout
        == "ragon from the bundle\n"
    )
    assert (tmp_path / ".local/share/dreamference/ragon/VERSION").read_text(
        encoding="utf-8"
    ).strip() == "this-abc123"


def test_a_bundle_file_that_fails_its_checksum_installs_nothing(tmp_path):
    bundle = make_bundle(tmp_path / "bundle", corrupt="ragon-search")
    result = run_install_from(tmp_path, bundle)
    assert result.returncode == 1 and "does not match its checksum" in result.stderr
    assert not (tmp_path / ".local/share/dreamference/ragon/bin/ragon").exists()


def test_a_bundle_of_a_release_without_its_signature_is_refused(tmp_path):
    # Only a node's own build (VERSION this-<digest>) goes on its checksums alone; a bundle of a
    # release carries that release's signature.
    bundle = make_bundle(tmp_path / "bundle")
    (bundle / "VERSION").write_text("v0.9.0\n", encoding="utf-8")
    result = run_install_from(tmp_path, bundle)
    assert result.returncode == 1 and "release v0.9.0 is not signed" in result.stderr
    assert not (tmp_path / ".local/share/dreamference/ragon/bin/ragon").exists()


def test_a_from_that_is_not_a_folder_is_named(tmp_path):
    result = run_install_from(tmp_path, tmp_path / "no-such-bundle")
    assert (
        result.returncode == 1
        and "--from:" in result.stderr
        and "is not a directory" in result.stderr
    )


@pytest.mark.skipif(
    sys.platform == "win32", reason="install.sh is the Linux/macOS POSIX shell installer"
)
def test_install_help_documents_from_and_no_host_setup():
    result = subprocess.run(
        ["bash", str(ROOT / "install.sh"), "--help"], capture_output=True, text=True, check=False
    )
    assert "--from <dir>" in result.stdout and "--no-host-setup" in result.stdout


# -- a machine at another site, reached through the remote-access overlay ----------------------------


def test_a_bare_name_resolves_in_the_overlay_before_mdns(fleet):
    FakeSession.machines = {"house-1.netbird.selfhosted": StandIn()}
    assert provision(["house-1"]) == 0
    assert "house-1.netbird.selfhosted" in {
        entry[1] for entry in FakeSession.order if len(entry) > 1
    }


def test_a_full_overlay_name_is_used_as_typed(fleet):
    FakeSession.machines = {"house-1.netbird.selfhosted": StandIn()}
    assert provision(["house-1.netbird.selfhosted"]) == 0


def test_a_paired_node_with_an_overlay_name_is_reached_by_that_name_with_no_browse(monkeypatch):
    record = {
        "node": "ab12",
        "name": "house-1",
        "address": "stale",
        "user": "owner",
        "overlay_name": "house-1.netbird.selfhosted",
    }
    monkeypatch.setattr(NodePairing, "_name_resolves", classmethod(lambda cls, name: True))
    monkeypatch.setattr(
        NodeBrowser, "browse", classmethod(lambda cls, timeout=6: pytest.fail("no mDNS"))
    )
    command = NodePairing.ssh_command(record, "info")
    assert command[-2] == "owner@house-1.netbird.selfhosted"
    assert NodePairing.is_overlay_name("House-1.netbird.selfhosted.")
    assert not NodePairing.is_overlay_name("spark-1.local")


def test_an_overlay_name_that_does_not_resolve_falls_back_to_the_lan_browse(monkeypatch):
    record = {
        "node": "ab12",
        "name": "house-1",
        "address": "x",
        "user": "owner",
        "overlay_name": "house-1.netbird.selfhosted",
    }
    monkeypatch.setattr(NodePairing, "_name_resolves", classmethod(lambda cls, name: False))
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 0.0)
    NodePairing.forget_resolved()
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {"name": "house-1", "node": "ab12", "address": "192.168.1.9", "port": "8000"}
            ]
        ),
    )
    monkeypatch.setattr(NodePairing, "_save", classmethod(lambda cls, record: None))
    assert NodePairing.resolve(record) == "192.168.1.9"


def _session_with(tmp_path, results, sleeps):
    session = FleetSession("house-1.netbird.selfhosted", "owner", tmp_path)
    calls = []

    def spawn(command, capture, **kwargs):
        calls.append(command)
        return subprocess.CompletedProcess(command, results.pop(0), "", "")

    session._spawn = spawn
    session._log = lambda *args, **kwargs: None
    return session, calls


def test_a_model_copy_that_loses_its_connection_resumes_and_a_real_failure_does_not(
    tmp_path, monkeypatch
):
    monkeypatch.setattr(fleet_session_module.time, "sleep", lambda seconds: None)
    sleeps = []
    session, calls = _session_with(tmp_path, [255, 30, 0], sleeps)
    done = session.rsync(tmp_path, "~/.cache/huggingface/hub/models--x", attempts=5, wait_s=7)
    assert done.returncode == 0 and len(calls) == 3
    command = calls[0]
    assert "--partial" in command and "--checksum" in command and "--timeout=120" in command
    assert "ServerAliveInterval=15" in command[command.index("-e") + 1]
    session, calls = _session_with(tmp_path, [23, 0], sleeps)  # partial transfer: not a drop
    assert session.rsync(tmp_path, "~/x", attempts=5).returncode == 23 and len(calls) == 1
    session, calls = _session_with(tmp_path, [255] * 3, sleeps)
    assert session.rsync(tmp_path, "~/x", attempts=3).returncode == 255 and len(calls) == 3


# -- the release and checkout bundle (FleetBundle) ---------------------------------------------------


def test_bundle_target_and_expected_version_across_install_modes(tmp_path, monkeypatch):
    from dreamference.node import fleet_bundle as bundle_module
    from dreamference.node.fleet_bundle import FleetBundle
    from dreamference.runner import codex_branded_builder as builder_module

    monkeypatch.setattr(bundle_module.platform, "machine", lambda: "arm64")
    assert FleetBundle.target() == "aarch64-unknown-linux-gnu"
    monkeypatch.setattr(bundle_module.platform, "machine", lambda: "amd64")
    assert FleetBundle.target() == "x86_64-unknown-linux-gnu"

    install_dir = tmp_path / "install"
    (install_dir / "bin").mkdir(parents=True)
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(install_dir))
    monkeypatch.setattr(
        builder_module.CodexBrandedBuilder, "has_source", classmethod(lambda cls: True)
    )
    assert FleetBundle.expected_version("this") is None

    (install_dir / "bin" / "ragon").write_bytes(b"ragon-bin")
    expected = FleetBundle.expected_version("this")
    assert expected is not None and expected.startswith("this-") and len(expected) == 17

    monkeypatch.setattr(
        builder_module.CodexBrandedBuilder, "has_source", classmethod(lambda cls: False)
    )
    release_ver = FleetBundle.expected_version("this")
    assert release_ver is not None and release_ver.startswith("v")
    assert FleetBundle.expected_version("release=v0.9.2") == "v0.9.2"
    assert FleetBundle.expected_version("release") is None
    assert FleetBundle.version(tmp_path / "nonexistent") == "bundle"


def test_bundle_from_this_packs_binaries_builds_wheel_and_reuses_cache(
    tmp_path, monkeypatch, capsys
):
    from dreamference.node import fleet_bundle as bundle_module
    from dreamference.node.fleet_bundle import FleetBundle
    from dreamference.runner import codex_branded_builder as builder_module

    install_dir = tmp_path / "install"
    bin_dir = install_dir / "bin"
    bin_dir.mkdir(parents=True)
    bundle_root = tmp_path / "bundles"
    repo_root = tmp_path / "repo"
    repo_root.mkdir()
    (repo_root / "install.sh").write_bytes((ROOT / "install.sh").read_bytes())
    fit = repo_root / "scripts" / "fit" / "fit.sh"
    fit.parent.mkdir(parents=True)
    fit.write_bytes(b"#!/bin/sh\n")

    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(install_dir))
    monkeypatch.setattr(builder_module, "REPO_ROOT", str(repo_root))
    monkeypatch.setattr(bundle_module, "BUNDLE_ROOT", str(bundle_root))
    monkeypatch.setattr(
        builder_module.CodexBrandedBuilder, "has_source", classmethod(lambda cls: True)
    )

    assert FleetBundle.build("bogus") is None
    assert "--from is `this` or `release[=X.Y.Z]`" in capsys.readouterr().out

    assert FleetBundle.build("this") is None
    assert "ragon, codex-code-mode-host not installed" in capsys.readouterr().out

    (bin_dir / "ragon").write_bytes(b"ragon-binary")
    (bin_dir / "codex-code-mode-host").write_bytes(b"host-binary")
    (bin_dir / "ragon-search").write_bytes(b"search-binary")

    monkeypatch.setattr(
        bundle_module.SafeGit,
        "run",
        classmethod(lambda cls, *a, **k: subprocess.CompletedProcess([], 0, "abc123\n", "")),
    )
    wheel_calls = []

    def fail_wheel(argv, **kwargs):
        wheel_calls.append(argv)
        return subprocess.CompletedProcess(argv, 1, "", "pip failed")

    monkeypatch.setattr(bundle_module.subprocess, "run", fail_wheel)
    assert FleetBundle.from_this() is None
    assert "Could not build a wheel" in capsys.readouterr().out

    def make_wheel(argv, **kwargs):
        wheel_calls.append(argv)
        staging = Path(argv[argv.index("-w") + 1])
        (staging / "dreamference-0.9.2-py3-none-any.whl").write_bytes(b"wheel")
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(bundle_module.subprocess, "run", make_wheel)
    monkeypatch.setattr(
        bundle_module.SafeGit,
        "run",
        classmethod(lambda cls, *a, **k: (_ for _ in ()).throw(OSError("no git"))),
    )
    built = FleetBundle.build("this")
    assert built is not None and built.is_dir()
    assert len(wheel_calls) == 2
    assert FleetBundle.version(built).startswith("this-")
    target = FleetBundle.target()
    with gzip.open(built / f"ragon-{target}.gz", "rb") as handle:
        assert handle.read() == b"ragon-binary"
    sums = (built / f"ragon-{target}.sha256sums").read_text(encoding="utf-8")
    assert f"ragon-{target}.gz" in sums and f"ragon-search-{target}.gz" in sums
    (built / "subdir").mkdir()
    assert all(path.is_file() for path in FleetBundle.files(built))

    # Second call hits the cached bundle without invoking pip wheel again.
    assert FleetBundle.from_this() == built
    assert len(wheel_calls) == 2


def _assert_sibling_packed_in_bundle(
    bin_dir: Path,
    sibling_name: str,
    payload: bytes,
    previous_version: str | None,
    previous_bundle: Path,
) -> tuple[str | None, Path]:
    from dreamference.node.fleet_bundle import FleetBundle

    (bin_dir / sibling_name).write_bytes(payload)
    expected_version = FleetBundle.expected_version("this")
    assert expected_version != previous_version
    built = FleetBundle.build("this")
    assert built is not None and built != previous_bundle
    assert FleetBundle.version(built) == expected_version
    target = FleetBundle.target()
    archive = built / f"{sibling_name}-{target}.gz"
    assert archive.is_file()
    with gzip.open(archive, "rb") as handle:
        assert handle.read() == payload
    sums = (built / f"ragon-{target}.sha256sums").read_text(encoding="utf-8")
    expected_sha = hashlib.sha256(archive.read_bytes()).hexdigest()
    assert f"{expected_sha}  {sibling_name}-{target}.gz" in sums
    return expected_version, built


def _assert_listed_sibling_fails_closed(
    tmp_path: Path,
    label: str,
    sibling_name: str,
    archive_gz: bytes,
    archive_sha: str,
) -> None:
    corrupt_bundle = make_bundle(tmp_path / f"corrupt-{label}-bundle")
    (corrupt_bundle / f"{sibling_name}-{TARGET}.gz").write_bytes(archive_gz + b"bad")
    corrupt_sums = corrupt_bundle / f"ragon-{TARGET}.sha256sums"
    corrupt_sums.write_text(
        corrupt_sums.read_text(encoding="utf-8") + f"{archive_sha}  {sibling_name}-{TARGET}.gz\n",
        encoding="utf-8",
    )
    corrupt_home = tmp_path / f"corrupt-{label}-home"
    corrupt_home.mkdir()
    corrupt_res = run_install_from(corrupt_home, corrupt_bundle)
    assert corrupt_res.returncode == 1 and "does not match its checksum" in corrupt_res.stderr
    assert not (corrupt_home / ".local/share/dreamference/ragon/bin/ragon").exists()

    missing_bundle = make_bundle(tmp_path / f"missing-{label}-bundle")
    missing_sums = missing_bundle / f"ragon-{TARGET}.sha256sums"
    missing_sums.write_text(
        missing_sums.read_text(encoding="utf-8") + f"{archive_sha}  {sibling_name}-{TARGET}.gz\n",
        encoding="utf-8",
    )
    missing_home = tmp_path / f"missing-{label}-home"
    missing_home.mkdir()
    missing_res = run_install_from(missing_home, missing_bundle)
    assert missing_res.returncode == 1 and sibling_name in missing_res.stderr
    assert not (missing_home / ".local/share/dreamference/ragon/bin/ragon").exists()


def test_bundle_from_this_includes_runner_in_identity_archive_and_checksums(tmp_path, monkeypatch):
    from dreamference.node import fleet_bundle as bundle_module
    from dreamference.node.fleet_bundle import FleetBundle
    from dreamference.runner import codex_branded_builder as builder_module

    install_dir = tmp_path / "install"
    bin_dir = install_dir / "bin"
    bin_dir.mkdir(parents=True)
    repo_root = tmp_path / "repo"
    repo_root.mkdir()
    (repo_root / "install.sh").write_bytes((ROOT / "install.sh").read_bytes())
    fit = repo_root / "scripts" / "fit" / "fit.sh"
    fit.parent.mkdir(parents=True)
    fit.write_bytes(b"#!/bin/sh\n")
    (bin_dir / "ragon").write_bytes(b"ragon-binary")
    (bin_dir / "codex-code-mode-host").write_bytes(b"host-binary")

    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(install_dir))
    monkeypatch.setattr(builder_module, "REPO_ROOT", str(repo_root))
    monkeypatch.setattr(bundle_module, "BUNDLE_ROOT", str(tmp_path / "bundles"))
    monkeypatch.setattr(
        builder_module.CodexBrandedBuilder, "has_source", classmethod(lambda cls: True)
    )
    monkeypatch.setattr(
        bundle_module.SafeGit,
        "run",
        classmethod(lambda cls, *a, **k: subprocess.CompletedProcess([], 0, "abc123\n", "")),
    )

    def make_wheel(argv, **kwargs):
        staging = Path(argv[argv.index("-w") + 1])
        (staging / "dreamference-0.9.2-py3-none-any.whl").write_bytes(b"wheel")
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(bundle_module.subprocess, "run", make_wheel)
    expected_before_runner = FleetBundle.expected_version("this")
    built_before = FleetBundle.build("this")
    assert built_before is not None

    expected_with_runner, built_with_runner = _assert_sibling_packed_in_bundle(
        bin_dir,
        "ragon-automation-run-one",
        b"#!/bin/sh\necho runner-binary\n",
        expected_before_runner,
        built_before,
    )
    _assert_sibling_packed_in_bundle(
        bin_dir,
        "ragon-automations",
        b"#!/bin/sh\necho cli-binary\n",
        expected_with_runner,
        built_with_runner,
    )


def test_bundle_export_with_runner_installs_sibling_checks_checksums_and_keeps_older_bundles_readable(
    tmp_path,
):
    # Older pre-runner bundles remain readable via install.sh --from.
    legacy = make_bundle(tmp_path / "legacy-bundle")
    legacy_home = tmp_path / "legacy-home"
    legacy_home.mkdir()
    legacy_res = run_install_from(legacy_home, legacy)
    assert legacy_res.returncode == 0, legacy_res.stderr
    assert (legacy_home / ".local/share/dreamference/ragon/bin/ragon").is_file()
    assert not (
        legacy_home / ".local/share/dreamference/ragon/bin/ragon-automation-run-one"
    ).exists()

    # Current bundle carrying ragon-automation-run-one and ragon-automations installs both
    # beside ragon (off PATH).
    with_runner = make_bundle(tmp_path / "runner-bundle")
    runner_gz = gzip.compress(b"#!/bin/sh\necho runner from the bundle\n")
    runner_sha = hashlib.sha256(runner_gz).hexdigest()
    cli_gz = gzip.compress(b"#!/bin/sh\necho cli from the bundle\n")
    cli_sha = hashlib.sha256(cli_gz).hexdigest()
    (with_runner / f"ragon-automation-run-one-{TARGET}.gz").write_bytes(runner_gz)
    (with_runner / f"ragon-automations-{TARGET}.gz").write_bytes(cli_gz)
    sums_path = with_runner / f"ragon-{TARGET}.sha256sums"
    sums_path.write_text(
        sums_path.read_text(encoding="utf-8")
        + f"{runner_sha}  ragon-automation-run-one-{TARGET}.gz\n"
        + f"{cli_sha}  ragon-automations-{TARGET}.gz\n",
        encoding="utf-8",
    )
    runner_home = tmp_path / "runner-home"
    runner_home.mkdir()
    runner_res = run_install_from(runner_home, with_runner)
    assert runner_res.returncode == 0, runner_res.stderr
    installed_runner = runner_home / ".local/share/dreamference/ragon/bin/ragon-automation-run-one"
    installed_cli = runner_home / ".local/share/dreamference/ragon/bin/ragon-automations"
    assert installed_runner.is_file()
    assert installed_cli.is_file()
    assert not (runner_home / ".local/bin/ragon-automation-run-one").exists()
    assert not (runner_home / ".local/bin/ragon-automations").exists()
    assert (
        subprocess.run([str(installed_runner)], capture_output=True, text=True, check=True).stdout
        == "runner from the bundle\n"
    )
    assert (
        subprocess.run([str(installed_cli)], capture_output=True, text=True, check=True).stdout
        == "cli from the bundle\n"
    )

    # Corrupting or omitting a listed sibling archive fails closed without partial installation.
    _assert_listed_sibling_fails_closed(
        tmp_path, "runner", "ragon-automation-run-one", runner_gz, runner_sha
    )
    _assert_listed_sibling_fails_closed(tmp_path, "cli", "ragon-automations", cli_gz, cli_sha)


def test_bundle_from_release_downloads_with_gh_and_caches_tagged_release(
    tmp_path, monkeypatch, capsys
):
    from dreamference.node import fleet_bundle as bundle_module
    from dreamference.node.fleet_bundle import FleetBundle
    from dreamference.runner import codex_branded_builder as builder_module

    monkeypatch.setattr(bundle_module, "BUNDLE_ROOT", str(tmp_path / "bundles"))
    monkeypatch.setattr(
        builder_module.CodexBrandedBuilder, "has_source", classmethod(lambda cls: False)
    )
    monkeypatch.setattr(bundle_module.shutil, "which", lambda name: None)
    assert FleetBundle.build("this") is None
    assert "not installed here" in capsys.readouterr().out

    monkeypatch.setattr(bundle_module.shutil, "which", lambda name: "/usr/bin/gh")
    gh_calls = []

    def fake_gh(argv, **kwargs):
        gh_calls.append(argv)
        if len(gh_calls) == 1:
            return subprocess.CompletedProcess(argv, 1, "", "release not found")
        if argv[:3] == ["gh", "release", "view"]:
            return subprocess.CompletedProcess(argv, 0, "v0.10.0\n", "")
        dest = Path(argv[argv.index("-D") + 1])
        target = FleetBundle.target()
        for name in (
            f"ragon-{target}.sha256sums",
            f"ragon-{target}.gz",
            f"codex-code-mode-host-{target}.gz",
            "install.sh",
            "SHA256SUMS",
            "SHA256SUMS.sig",
            "dreamference-0.9.0-py3-none-any.whl",
        ):
            (dest / name).write_bytes(b"")
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(bundle_module.subprocess, "run", fake_gh)
    assert FleetBundle.build("release=0.9.0") is None
    assert "Could not download the release" in capsys.readouterr().out

    tagged = FleetBundle.build("release=0.9.0")
    assert tagged is not None and FleetBundle.version(tagged) == "v0.9.0"
    assert len(gh_calls) == 3
    assert FleetBundle.build("release=v0.9.0") == tagged
    assert len(gh_calls) == 3

    # The latest release is recorded by its tag: a node installed from it is updated by the next.
    latest = FleetBundle.build("release")
    assert latest is not None and FleetBundle.version(latest) == "v0.10.0"
    assert [call[:3] for call in gh_calls[3:]] == [
        ["gh", "release", "view"],
        ["gh", "release", "download"],
        ["gh", "release", "download"],
    ]
    assert "v0.10.0" in gh_calls[4]

    # When a release manifest lists ragon-automation-run-one or ragon-automations,
    # _release_cached requires their archives.
    target = FleetBundle.target()
    (latest / f"ragon-{target}.sha256sums").write_text(
        f"{'ab' * 32}  ragon-automation-run-one-{target}.gz\n"
        f"{'cd' * 32}  ragon-automations-{target}.gz\n",
        encoding="utf-8",
    )
    assert not FleetBundle._release_cached(latest, target)
    (latest / f"ragon-automation-run-one-{target}.gz").write_bytes(b"gz")
    assert not FleetBundle._release_cached(latest, target)
    (latest / f"ragon-automations-{target}.gz").write_bytes(b"gz")
    assert FleetBundle._release_cached(latest, target)

    # The node monitor too: a manifest that lists it without the archive is not a complete cache.
    (latest / f"ragon-{target}.sha256sums").write_text(
        f"{'ef' * 32}  ragon-node-monitor-{target}.gz\n", encoding="utf-8"
    )
    assert not FleetBundle._release_cached(latest, target)
    (latest / f"ragon-node-monitor-{target}.gz").write_bytes(b"gz")
    assert FleetBundle._release_cached(latest, target)


def test_bundle_rejects_empty_release_version_and_passes_valid_version(
    tmp_path, monkeypatch, capsys
):
    from dreamference.node.fleet_bundle import FleetBundle

    release_calls = []
    monkeypatch.setattr(
        FleetBundle,
        "from_release",
        classmethod(lambda cls, version: release_calls.append(version) or (tmp_path / "rel")),
    )
    assert FleetBundle.build("release=") is None
    assert "needs a version" in capsys.readouterr().out
    assert release_calls == []

    for empty in ("release=", "release=v"):
        with pytest.raises(ValueError, match="needs a version"):
            FleetBundle.expected_version(empty)

    assert FleetBundle.expected_version("release=1.2.3") == "v1.2.3"
    assert FleetBundle.build("release=1.2.3") == tmp_path / "rel"
    assert release_calls == ["1.2.3"]


def test_a_dry_run_with_empty_release_version_prints_error_and_does_not_crash(fleet, capsys):
    FakeSession.machines = {"spark-1": StandIn()}
    assert provision(["spark-1"], dry_run=True, source="release=") == 0
    assert FakeSession.machines["spark-1"].commands == []
    out = capsys.readouterr().out
    assert "needs a version" in out
    assert "nothing, --from release= needs a version" in out


def test_a_second_edit_to_an_already_changed_file_makes_a_new_bundle_of_this_checkout(
    tmp_path, monkeypatch
):
    # `git status` names the file the same way before and after the edit; its content must count.
    from dreamference.node import fleet_bundle as bundle_module
    from dreamference.node.fleet_bundle import FleetBundle

    edit = {"text": "+first edit\n"}

    def git(cls, argv, *args, **kwargs):
        out = {"rev-parse": "abc123\n", "status": " M dreamference/x.py\n"}.get(
            argv[0], edit["text"]
        )
        return subprocess.CompletedProcess(argv, 0, out, "")

    monkeypatch.setattr(bundle_module.SafeGit, "run", classmethod(git))
    binary = tmp_path / "ragon"
    binary.write_bytes(b"ragon")
    before = FleetBundle._digest([binary])
    edit["text"] = "+second edit\n"
    assert FleetBundle._digest([binary]) != before


def test_bundle_expected_version_hashes_utf8_checkout_diff(tmp_path, monkeypatch):
    from dreamference.node.fleet_bundle import FleetBundle
    from dreamference.runner import codex_branded_builder as builder_module

    repo = tmp_path / "repo"
    (repo / "dreamference").mkdir(parents=True)
    (repo / "scripts" / "fit").mkdir(parents=True)
    (repo / "dreamference" / "mod.py").write_text(
        "value = 'plain'\n", encoding="utf-8", newline="\n"
    )
    (repo / "install.sh").write_text("#!/bin/sh\n", encoding="utf-8", newline="\n")
    (repo / "scripts" / "fit" / "fit.sh").write_text("#!/bin/sh\n", encoding="utf-8", newline="\n")
    git_env = dict(
        os.environ,
        GIT_CONFIG_NOSYSTEM="1",
        GIT_CONFIG_GLOBAL=os.devnull,
        GIT_TERMINAL_PROMPT="0",
    )
    for args in (
        ["init", "-q"],
        ["add", "-A"],
        ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"],
    ):
        subprocess.run(
            ["git", "-C", str(repo), *args], check=True, capture_output=True, env=git_env
        )

    install_dir = tmp_path / "install"
    (install_dir / "bin").mkdir(parents=True)
    ragon_bin = install_dir / "bin" / "ragon"
    ragon_bin.write_bytes(b"ragon-bin")
    monkeypatch.setattr(builder_module, "REPO_ROOT", str(repo))
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(install_dir))
    monkeypatch.setattr(
        builder_module.CodexBrandedBuilder, "has_source", classmethod(lambda cls: True)
    )

    clean = FleetBundle.expected_version("this")
    assert clean is not None and clean.startswith("this-") and len(clean) == 17

    # UTF-8 byte 0x8D in 🔍 breaks cp1252 reader threads on Windows (stdout=None -> TypeError),
    # and 🚀 would decode to mojibake under cp1252 and change the bundle digest from Linux's.
    (repo / "dreamference" / "mod.py").write_text(
        "value = '🔍 rocket 🚀'\n", encoding="utf-8", newline="\n"
    )
    first = FleetBundle.expected_version("this")
    assert first is not None and first.startswith("this-") and first != clean

    head = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        env=git_env,
    ).stdout.strip()
    dirty_bytes = (
        subprocess.run(
            ["git", "-C", str(repo), "status", "--porcelain", "dreamference"],
            check=True,
            capture_output=True,
            env=git_env,
        ).stdout
        + subprocess.run(
            [
                "git",
                "-C",
                str(repo),
                "diff",
                "HEAD",
                "--binary",
                "--",
                "dreamference",
                "install.sh",
                "scripts/fit/fit.sh",
            ],
            check=True,
            capture_output=True,
            env=git_env,
        ).stdout
    ).replace(b"\r\n", b"\n")
    stat_info = ragon_bin.stat()
    expected = hashlib.sha256()
    expected.update(f"ragon:{stat_info.st_size}:{int(stat_info.st_mtime)}".encode())
    expected.update(head + b":" + hashlib.sha256(dirty_bytes).hexdigest().encode())
    assert first == f"this-{expected.hexdigest()[:12]}"

    probe = subprocess.run(
        [
            sys.executable,
            "-c",
            (
                "import sys; "
                "from dreamference.node.fleet_bundle import FleetBundle; "
                "from dreamference.runner import codex_branded_builder as b; "
                "b.REPO_ROOT, b.INSTALL_DIR = sys.argv[1], sys.argv[2]; "
                "b.CodexBrandedBuilder.has_source = classmethod(lambda cls: True); "
                "print(FleetBundle.expected_version('this'))"
            ),
            str(repo),
            str(install_dir),
        ],
        env=dict(
            os.environ,
            LC_ALL="C",
            LANG="C",
            PYTHONCOERCECLOCALE="0",
            PYTHONUTF8="0",
            PYTHONPATH=str(ROOT),
        ),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert probe.returncode == 0 and probe.stdout.strip() == first, probe.stderr

    (repo / "dreamference" / "mod.py").write_text(
        "value = '🔍🔍 rocket 🚀'\n", encoding="utf-8", newline="\n"
    )
    second = FleetBundle.expected_version("this")
    assert second is not None and second not in (clean, first)


# The two files are the published releases' own, unchanged: one lists the plugin mirror, the older
# one does not.
@pytest.mark.parametrize(("version", "mirror"), [("0.9.11.1", True), ("0.9.10", False)])
def test_a_release_bundle_holds_every_listed_file_a_linux_node_installs(
    tmp_path, monkeypatch, version, mirror
):
    from dreamference.node import fleet_bundle as bundle_module
    from dreamference.node.fleet_bundle import FleetBundle

    target = "aarch64-unknown-linux-gnu"
    manifest = (ROOT / "tests" / "fixtures" / f"SHA256SUMS-v{version}").read_bytes()
    listed = [line.split()[1].decode().lstrip("*") for line in manifest.splitlines()]
    assets = {*listed, "SHA256SUMS", "SHA256SUMS.sig"}

    def fake_gh(argv, **kwargs):
        dest = Path(argv[argv.index("-D") + 1])
        patterns = [argv[i + 1] for i, word in enumerate(argv) if word == "-p"]
        names = {name for name in assets if any(fnmatch.fnmatchcase(name, p) for p in patterns)}
        if not names:
            return subprocess.CompletedProcess(argv, 1, "", "no assets match")
        for name in names:
            (dest / name).write_bytes(manifest if name == "SHA256SUMS" else b"")
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(bundle_module, "BUNDLE_ROOT", str(tmp_path / "bundles"))
    monkeypatch.setattr(bundle_module.platform, "machine", lambda: "aarch64")
    monkeypatch.setattr(bundle_module.shutil, "which", lambda name: "/usr/bin/gh")
    monkeypatch.setattr(bundle_module.subprocess, "run", fake_gh)
    bundle = FleetBundle.from_release(version)
    assert bundle is not None
    got = {path.name for path in bundle.iterdir()}

    wanted = {name for name in listed if name.endswith(f"-{target}.gz")}
    wanted |= {f"ragon-{target}.sha256sums", f"dreamference-{version}-py3-none-any.whl"}
    wanted |= {"install.sh", "fit.sh"} | ({"plugins-mirror.tar.zst"} if mirror else set())
    wanted |= {"THIRD-PARTY-LICENSE-codex-cli.txt", "THIRD-PARTY-NOTICE-codex-cli.txt"}
    assert got == wanted | {"SHA256SUMS", "SHA256SUMS.sig", "VERSION"}
    assert FleetBundle._release_cached(bundle, target)
    if mirror:
        # A bundle an earlier download left without it is downloaded again.
        (bundle / "plugins-mirror.tar.zst").unlink()
        assert not FleetBundle._release_cached(bundle, target)


def test_a_file_a_later_release_adds_to_its_list_is_downloaded_too():
    from dreamference.node.fleet_bundle import FleetBundle

    listed = b"".join(
        b"%s  %s\n" % (b"ab" * 32, name)
        for name in (b"something-new.tar.zst", b"-R", b"../up", b"any*", b"ragon_1.0.0_arm64.deb")
    )
    assert FleetBundle._listed_for_node(listed, "aarch64-unknown-linux-gnu") == [
        "something-new.tar.zst"
    ]


# Every name a release's two lists can carry (scripts/release_asset_plan.py), and what a payload of
# the target's own may be called: whether a Linux arm64 node's bundle has it.
@pytest.mark.parametrize(
    ("name", "comes"),
    [
        *((f"{name}-aarch64-unknown-linux-gnu.gz", True) for name in ("ragon", "ragon-name")),
        ("ragon-aarch64-unknown-linux-gnu.sha256sums", True),
        ("install.sh", True),
        ("fit.sh", True),
        ("plugins-mirror.tar.zst", True),
        ("THIRD-PARTY-LICENSE-codex-cli.txt", True),
        ("dreamference-0.9.12-py3-none-any.whl", True),
        ("dreamference-0.9.12rc1-py3-none-any.whl", True),
        # The package's source, in every spelling of a version that a release can have.
        ("dreamference-0.9.12.tar.gz", False),
        ("dreamference-0.9.11.1.tar.gz", False),
        ("dreamference-0.9.12a1.tar.gz", False),
        ("dreamference-0.9.12b2.tar.gz", False),
        ("dreamference-0.9.12rc10.tar.gz", False),
        ("dreamference-0.9.12.post1.tar.gz", False),
        ("dreamference-0.9.12.dev3.tar.gz", False),
        # The same beginning and end, and not the source.
        ("dreamference-models.tar.gz", True),
        ("dreamference-models-0.9.12.tar.gz", True),
        ("dreamference-models_0.9.12.tar.gz", True),
        ("dreamference-0.9.12-models.tar.gz", True),
        ("dreamference-0.9.12.models.tar.gz", True),
        ("dreamference-3d.tar.gz", True),
        ("dreamference-aarch64-unknown-linux-gnu.tar.gz", True),
        ("dreamference.tar.gz", True),
        ("dreamference-0.9.12.tar.zst", True),
        # Other systems' files, desktop packages and the release notes.
        ("ragon-x86_64-unknown-linux-gnu.gz", False),
        ("ragon-aarch64-apple-darwin.gz", False),
        ("ragon-x86_64-pc-windows-msvc.sha256sums", False),
        ("ragon-engine-macos-arm64-0.9.12.tar.gz", False),
        ("ragon-engine-0.9.12-windows-gfx1151.zip", False),
        ("ragon-engine-windows-gfx1151.sha256sums", False),
        ("ragon-sidecars-0.9.12-windows-x86_64.zip", False),
        ("ragon-desk-aarch64-unknown-linux-gnu.tar.zst", False),
        ("ragon_0.9.12_arm64.deb", False),
        ("Ragon-0.9.12-arm64-preview.dmg", False),
        ("Ragon-Setup-0.9.12-x64.exe", False),
        ("install.ps1", False),
        ("ragon-0.9.12-release-notes.json", False),
    ],
)
def test_only_the_source_and_other_systems_files_are_left_out_of_a_bundle(name, comes):
    from dreamference.node.fleet_bundle import FleetBundle

    listed = f"{'ab' * 32}  {name}\n".encode()
    assert FleetBundle._listed_for_node(listed, "aarch64-unknown-linux-gnu") == [name] * comes


@pytest.mark.parametrize("carried", [True, False])
@pytest.mark.parametrize(
    "added",
    [
        "ragon-something-aarch64-unknown-linux-gnu.gz",
        "ragon-sidecars-1.0.0-aarch64-unknown-linux-gnu.tar.gz",
        "ragon-models-1.0.0-linux-aarch64.zip",
        "dreamference-models.tar.gz",
    ],
)
@pytest.mark.parametrize("where", ["target", "release"])
def test_a_file_only_one_of_the_two_lists_names_is_downloaded_or_the_bundle_is_refused(
    tmp_path, monkeypatch, capsys, where, added, carried
):
    from dreamference.node import fleet_bundle as bundle_module
    from dreamference.node.fleet_bundle import FleetBundle

    target = "aarch64-unknown-linux-gnu"
    of_target = [f"ragon-{target}.gz", f"codex-code-mode-host-{target}.gz"]
    of_release = [*of_target, f"ragon-{target}.sha256sums", "install.sh"]
    of_release += ["dreamference-1.0.0-py3-none-any.whl", "dreamference-1.0.0.tar.gz"]
    of_release += [
        "ragon-engine-macos-arm64-1.0.0.tar.gz",
        "ragon-engine-1.0.0-windows-gfx1151.zip",
    ]
    (of_target if where == "target" else of_release).append(added)

    def sums(names):
        return "".join(f"{'ab' * 32}  {name}\n" for name in names).encode()

    assets = dict.fromkeys(of_release, b"")
    assets |= {"SHA256SUMS": sums(of_release), "SHA256SUMS.sig": b""}
    assets[f"ragon-{target}.sha256sums"] = sums(of_target)
    assets.pop(added, None)
    if carried:
        assets[added] = b"new"

    def fake_gh(argv, **kwargs):
        dest = Path(argv[argv.index("-D") + 1])
        patterns = [argv[i + 1] for i, word in enumerate(argv) if word == "-p"]
        names = {name for name in assets if any(fnmatch.fnmatchcase(name, p) for p in patterns)}
        for name in names:
            (dest / name).write_bytes(assets[name])
        return subprocess.CompletedProcess(argv, 0 if names else 1, "", "" if names else "no match")

    monkeypatch.setattr(bundle_module, "BUNDLE_ROOT", str(tmp_path / "bundles"))
    monkeypatch.setattr(bundle_module.platform, "machine", lambda: "aarch64")
    monkeypatch.setattr(bundle_module.shutil, "which", lambda name: "/usr/bin/gh")
    monkeypatch.setattr(bundle_module.subprocess, "run", fake_gh)
    bundle = FleetBundle.from_release("1.0.0")
    if not carried:
        assert bundle is None
        assert added in capsys.readouterr().out
        assert not (tmp_path / "bundles" / "bundle-v1.0.0" / "VERSION").exists()
        return
    assert bundle is not None
    assert (bundle / added).read_bytes() == b"new"
    assert FleetBundle._release_cached(bundle, target)
    # What only another system or a source build reads stays out.
    assert not [path.name for path in bundle.iterdir() if "engine" in path.name]
    assert not (bundle / "dreamference-1.0.0.tar.gz").exists()


def test_a_model_this_machine_lacks_is_not_reported_complete(fleet, monkeypatch, capsys):
    monkeypatch.setattr(FleetModelPlan, "hub", classmethod(lambda cls: Path("empty-fixture-hub")))
    FakeSession.machines = {"spark-1": StandIn()}
    provisioner = NodeProvisioner(["spark-1"], {"no_start": True})
    assert provisioner.run() == 1
    assert "this machine does not have a complete snapshot for org/m" in capsys.readouterr().out
    left = provisioner.results["spark-1"]["left"]
    assert left == "ragon-admin model download qwen3.8-27b-nvfp4-dflash2"


def test_hf_mode_downloads_a_model_this_machine_lacks_and_says_it_was_not_compared(
    fleet, monkeypatch, capsys
):
    monkeypatch.setattr(FleetModelPlan, "hub", classmethod(lambda cls: Path("empty-fixture-hub")))
    scripts = []
    run = FakeSession.run

    def seen(self, script, *args, **kwargs):
        scripts.append(script)
        return run(self, script, *args, **kwargs)

    monkeypatch.setattr(FakeSession, "run", seen)
    FakeSession.machines = {"spark-1": StandIn()}
    assert provision(["spark-1"], no_start=True, model_source="hf") == 0
    assert any("snapshot_download" in script and " org/m main " in script for script in scripts)
    assert "not compared" in capsys.readouterr().out


def test_a_failed_os_update_does_not_leave_the_server_stopped_silently(fleet, capsys):
    machine = StandIn()
    machine.state["admin"] = "1"
    machine.prepare_fails = True
    FakeSession.machines = {"spark-1": machine}
    assert provision(["spark-1"], os_update=True) == 1
    out = capsys.readouterr().out
    assert "server was stopped" in out
    # A non-interactive ssh has neither ~/.local/bin on PATH nor the docker group yet.
    command = out.split("start it with `")[1].split("`")[0]
    ssh, target, remote = shlex.split(command)
    assert (ssh, target.split("@")[-1]) == ("ssh", "spark-1")
    assert remote == FleetSession.with_docker_group(f"{REMOTE_ADMIN} server start")


def test_a_refused_server_stop_is_not_reported_as_stopped(fleet, capsys):
    machine = StandIn()
    machine.state["admin"] = "1"
    machine.prepare_fails = machine.stop_fails = True
    FakeSession.machines = {"spark-1": machine}
    assert provision(["spark-1"], os_update=True) == 1
    out = capsys.readouterr().out
    assert "server was stopped" not in out
    assert "stopping the model server failed" in out


def test_the_recovery_command_goes_to_the_address_the_update_logged_in_to(fleet, capsys):
    # A logical host whose connection address differs: the name may reach nothing, or another box.
    machine = StandIn()
    machine.state["admin"] = "1"
    machine.prepare_fails = True
    FakeSession.machines = {"spark-1-direct": machine}
    assert provision(["spark-1"], os_update=True, via="spark-1-direct") == 1
    command = capsys.readouterr().out.split("start it with `")[1].split("`")[0]
    assert shlex.split(command)[1].split("@")[-1] == "spark-1-direct"


@pytest.fixture
def interrupted_copy(fleet, tmp_path, monkeypatch):
    from dreamference.node import fleet_probe

    host, folder = "member", "models--org--m"
    hub = tmp_path / "member-hub"
    remote = hub / folder
    local = tmp_path / folder
    for cache in (local, remote):
        (cache / "blobs").mkdir(parents=True)
        (cache / "refs").mkdir(exist_ok=True)
        (cache / "refs" / "main").write_text("revision", encoding="utf-8")
        snapshot = cache / "snapshots" / "revision"
        snapshot.mkdir(parents=True, exist_ok=True)
        (snapshot / "weights.safetensors").unlink(missing_ok=True)
        (snapshot / "weights.safetensors").symlink_to("../../blobs/weight")
        (snapshot / "config.json").write_text("{}", encoding="utf-8")
        (snapshot / "tokenizer.json").write_text("{}", encoding="utf-8")
    (remote / "blobs" / "weight").write_bytes(b"short")
    (local / "blobs" / "weight").write_bytes(b"complete weights")

    monkeypatch.setenv("HF_HUB_CACHE", str(hub))
    monkeypatch.setattr(
        fleet_probe,
        "BASE_SCRIPT",
        """v() { printf '%s=%s\n' "$1" "$2"; }
hub="$HF_HUB_CACHE"
v hub "$hub"
v dgx 1
v free_gb 500
v searxng true
""",
    )
    machine = StandIn(ready=True)
    FakeSession.machines = {host: machine}
    session = FakeSession(host, "fixture", tmp_path)

    def shell(script, input_text=None, **options):
        return subprocess.run(
            ["sh", "-c", script],
            cwd=tmp_path,
            input=input_text,
            capture_output=True,
            text=True,
            timeout=5,
        )

    monkeypatch.setattr(session, "run", shell)
    monkeypatch.setattr(FleetModelPlan, "hub", classmethod(lambda cls: tmp_path))
    provisioner = NodeProvisioner([host], {"model_source": "copy"})
    provisioner.plan = {"folders": [folder], "copy_images": [], "pull_images": []}
    provisioner.results[host] = {"done": []}
    assert provisioner._step_probe(host, session)
    return provisioner, session, local, remote


@pytest.mark.skipif(sys.platform == "win32", reason="runs the fleet's POSIX commands")
@pytest.mark.parametrize(
    "old", [b"short", b"!" * len(b"complete weights"), b"long damaged weights"]
)
def test_a_rerun_fetches_a_partly_copied_model(interrupted_copy, monkeypatch, old):
    run, session, local, remote = interrupted_copy
    blob = remote / "blobs" / "weight"
    blob.write_bytes(old)
    wire = FleetSession(session.host, "fixture", local.parent)

    def copy_locally(argv, capture):
        # Model rsync's append-only skip at the subprocess boundary, using actual blob bytes.
        source = (local / "blobs" / "weight").read_bytes()
        if "--append-verify" not in argv or len(blob.read_bytes()) < len(source):
            blob.write_bytes(source)
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(wire, "_spawn", copy_locally)
    monkeypatch.setattr(wire, "_log", lambda *args: None)
    monkeypatch.setattr(session, "rsync", wire.rsync)
    assert run._step_models(session.host, session)
    assert blob.read_bytes() == (local / "blobs" / "weight").read_bytes()


@pytest.mark.skipif(sys.platform == "win32", reason="runs the fleet's POSIX commands")
def test_a_shown_snapshot_with_no_source_fails_copy_mode(interrupted_copy, monkeypatch):
    run, session, _, _ = interrupted_copy
    monkeypatch.setattr(FleetModelPlan, "hub", classmethod(lambda cls: Path("empty-fixture-hub")))
    assert not run._step_models(session.host, session)
    assert "this machine does not have" in run.results[session.host]["reason"]
    assert session.machine.commands == []


@pytest.mark.skipif(sys.platform == "win32", reason="runs the fleet's POSIX commands")
def test_a_shown_snapshot_that_needs_repair_is_budgeted_before_copy(interrupted_copy):
    run, session, _, _ = interrupted_copy
    run.results[session.host]["probe"]["free_gb"] = "21"
    assert not run._step_models(session.host, session)
    assert "not enough disk" in run.results[session.host]["reason"]
    assert session.machine.commands == []
