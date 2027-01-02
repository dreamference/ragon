"""Pairing with a node, and the forced command a paired key runs.

The refusals, the failures half way through a pairing, and what a machine on the network may report
(its id, its answers).
"""

import contextlib
import inspect
import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
from concurrent.futures import Future, ThreadPoolExecutor, wait
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest
from conftest import A_RAGON_ADMIN

from dreamference.advisor.windows_service_manager import WindowsServiceManager
from dreamference.cli.monitor_command import MonitorCommand
from dreamference.node import node_pairing
from dreamference.node.key_accounts import KeyAccounts
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_lanes import NodeLanes
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_serve import NodeServe

REAL_BROWSE = NodeBrowser.browse
REAL_SUBPROCESS_RUN = subprocess.run

NODE = "11111111-2222-4333-8444-555555555555"


@pytest.fixture(autouse=True)
def no_advisor_service(monkeypatch):
    """No Advisor service on this machine: the `subprocess.run` fakes here answer their own commands.

    On Windows, pairing and removal first ask `sc.exe` whether an Advisor stage is registered.
    """
    monkeypatch.setattr(WindowsServiceManager, "exists", lambda self: False)


def answer(code=0, out="", err=""):
    return subprocess.CompletedProcess([], code, out, err)


AUTHORIZE_ON_NODE = NodePairing.__dict__["authorize_on_node"]


class Session:
    """An open provisioning session as `pair_over_session` sees it."""

    def __init__(
        self, id_answer, authorize=None, host_keys=("ssh-ed25519 AAAAone",), host="spark-1.local"
    ):
        self.host, self.user, self.ssh_port = host, "owner", 22
        self.id_answer, self.authorize = id_answer, authorize or answer()
        self.keys = list(host_keys)
        self.commands = []

    def run(self, command, input_text=None, timeout=None):
        self.commands.append((command, input_text))
        return self.id_answer if command.endswith("hostname") else self.authorize

    def host_key_lines(self):
        return self.keys


@pytest.fixture
def pairing(monkeypatch):
    """No key generation and no ssh: the key exists, and the node's answers are given per test."""
    monkeypatch.setattr(
        NodePairing, "ensure_key", classmethod(lambda cls: "ssh-ed25519 AAAAsender ragon-node")
    )
    monkeypatch.setattr(
        NodePairing, "ssh_config", classmethod(lambda cls, host: (None, NodePairing.key_path()))
    )
    answers = {"info": answer(0, json.dumps({"node": NODE})), "unpair": answer()}
    monkeypatch.setattr(
        NodePairing, "run", classmethod(lambda cls, record, request, **_: answers[request])
    )
    return answers


# -- what the other machine reports --------------------------------------------------------------------


@pytest.mark.parametrize("reported", ["../../../escaped", "a/b", ".hidden", "-oProxyCommand=x"])
def test_a_node_id_reported_over_a_login_that_is_not_an_id_is_refused_and_nothing_is_written(
    pairing, reported, tmp_path, capsys
):
    pairing["info"] = answer(0, json.dumps({"node": reported}))  # the machine keeps up the story
    session = Session(answer(0, f"{reported}\nspark-1\n"))
    assert NodePairing.pair_over_session(session) is None
    assert "did not report a node id" in capsys.readouterr().out
    assert not NodePairing.known_hosts().exists()
    assert list(tmp_path.rglob("*.json")) == []
    assert not any("authorize" in command for command, _ in session.commands)


def test_a_node_advertising_something_that_is_not_a_node_id_is_not_found_by_a_browse(monkeypatch):
    # The id is a TXT record anyone on the LAN can send, under any node's name.
    from dreamference.node.node_browser import NodeBrowser

    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {"node": "../../escaped", "name": "spark-1", "address": "192.0.2.7"},
                {"node": NODE, "name": "spark-2", "address": "192.0.2.8"},
            ]
        ),
    )
    assert NodePairing.discover("spark-1") is None
    assert NodePairing.discover("spark-2")["node"] == NODE
    assert NodePairing.discover("111") is None  # an id is found by four characters or more
    assert NodePairing.discover("1111")["node"] == NODE


def test_a_record_is_never_named_by_something_that_is_not_a_node_id():
    for bad in ("../x", f"{NODE}/../../x", f"{NODE}.json"):  # the whole name is the id
        with pytest.raises(ValueError):
            NodePairing.record_path(bad)
    assert NodePairing.record_path(NODE).name == f"{NODE}.json"


def test_pairing_over_a_session_pins_the_host_key_authorises_the_key_and_saves_the_node(pairing):
    session = Session(answer(0, f"{NODE}\nspark-1\n"))
    record = NodePairing.pair_over_session(session)
    assert record == {
        "node": NODE,
        "name": "spark-1",
        "user": "owner",
        "ssh_port": 22,
        "old_way": False,
        "membership": record["membership"],
    }
    assert len(bytes.fromhex(record["membership"])) == 16
    assert json.loads(NodePairing.record_path(NODE).read_text(encoding="utf-8")) == record
    assert f"ragon-node-{NODE} ssh-ed25519 AAAAone" in NodePairing.known_hosts().read_text(
        encoding="utf-8"
    )
    command, key = session.commands[-1]
    assert command.endswith("node authorize") and key == "ssh-ed25519 AAAAsender ragon-node\n"


class WindowsSession(Session):
    """A Windows node: its shell does not know the Linux path; `ragon node id` answers both lines."""

    def run(self, command, input_text=None, timeout=None):
        self.commands.append((command, input_text))
        if command.startswith("$HOME"):
            return answer(1, "", "The term '$HOME/...' is not recognized as a name of a cmdlet")
        return self.id_answer if command == "ragon node id" else self.authorize


def test_a_windows_node_is_paired_through_its_own_ragon_command(pairing):
    session = WindowsSession(answer(0, f"{NODE}\nWINNODE\n"))
    record = NodePairing.pair_over_session(session)
    assert record is not None and record["name"] == "WINNODE"
    assert [c for c, _ in session.commands][-2:] == ["ragon node id", "ragon node authorize"]


def test_a_linux_node_is_never_asked_the_windows_command(pairing):
    session = Session(answer(0, f"{NODE}\nspark-1\n"))
    NodePairing.pair_over_session(session)
    assert not any(c.startswith("ragon node") for c, _ in session.commands)


def test_a_linux_node_whose_admin_fails_is_not_paired_through_the_windows_command(pairing):
    session = Session(answer(127, "", "bash: ragon-admin: No such file or directory"))
    assert NodePairing.pair_over_session(session) is None
    assert not any(c.startswith("ragon node") for c, _ in session.commands)


def test_a_powershell_node_that_cannot_parse_the_chain_is_asked_by_its_own_command(pairing):
    class PowerShell(WindowsSession):
        def run(self, command, input_text=None, timeout=None):
            if command.endswith("hostname"):
                self.commands.append((command, input_text))
                return answer(
                    1, "", "The token '&&' is not a valid statement separator in this version"
                )
            return super().run(command, input_text)

    session = PowerShell(answer(0, f"{NODE}\nWINNODE\n"))
    assert NodePairing.pair_over_session(session) is not None
    assert session.commands[-2][0] == "ragon node id"


@pytest.mark.parametrize(
    ("first_error", "asked"),
    [
        ("'$HOME' is not recognized as an internal or external command", 2),
        # PowerShell as sshd's DefaultShell reads the path as a division (a Windows box, 12-13).
        (
            "You must provide a value expression following the '/' operator.\n"
            "    + CategoryInfo          : ParserError: (:) [], ParentContainsErrorRecordException",
            2,
        ),
        ("bash: ragon-admin: No such file or directory", 1),
        ("Permission denied (publickey,password).", 1),
    ],
)
def test_authorising_asks_a_windows_node_again_by_its_own_command_only(
    monkeypatch, first_error, asked
):
    calls = []

    def ssh(argv, **_):
        calls.append(argv[-1])
        return answer(1, "", first_error) if len(calls) == 1 else answer(0)

    monkeypatch.setattr(subprocess, "run", ssh)
    record = {"node": NODE, "address": "192.0.2.7", "user": "owner"}
    assert NodePairing.authorize_on_node(record, "ssh-ed25519 AAAA", NodePairing.key_path()) is (
        asked == 2
    )
    # `uname -s` (answered empty: not a Mac) is the one question a missing ragon-admin adds.
    authorizing = [c for c in calls if c != "uname -s"]
    assert len(authorizing) == asked
    assert calls[0].startswith("$HOME/") and (asked == 1 or calls[1] == "ragon node authorize")


def test_a_machine_that_reports_no_node_id_is_not_paired(pairing, capsys):
    assert NodePairing.pair_over_session(Session(answer(127, "", "not found"))) is None
    assert "did not report a node id" in capsys.readouterr().out
    assert not NodePairing.nodes_dir().exists()


def test_a_session_that_recorded_no_host_key_is_not_paired(pairing, capsys):
    assert (
        NodePairing.pair_over_session(Session(answer(0, f"{NODE}\nspark-1\n"), host_keys=()))
        is None
    )
    assert "no host key" in capsys.readouterr().out
    assert not NodePairing.record_path(NODE).exists()


def test_a_node_that_refuses_the_key_is_not_paired(pairing, capsys):
    session = Session(answer(0, f"{NODE}\nspark-1\n"), authorize=answer(1, "", "permission denied"))
    assert NodePairing.pair_over_session(session) is None
    assert "did not authorise the key: permission denied" in capsys.readouterr().out
    assert not NodePairing.record_path(NODE).exists()


@pytest.mark.parametrize(
    "info",
    [
        answer(255, "", "refused"),
        answer(0, "not json"),
        answer(0, json.dumps({"node": "99999999-2222-4333-8444-555555555555"})),
    ],
)
def test_a_pairing_the_node_does_not_confirm_through_the_new_key_is_removed(pairing, info, capsys):
    pairing["info"] = info
    assert NodePairing.pair_over_session(Session(answer(0, f"{NODE}\nspark-1\n"))) is None
    assert "pairing removed" in capsys.readouterr().out
    assert not NodePairing.record_path(NODE).exists()


def test_a_name_in_the_overlay_domain_is_kept_as_the_nodes_overlay_name(pairing):
    host = f"spark-1.{NodePairing.overlay_domain()}"
    record = NodePairing.pair_over_session(Session(answer(0, f"{NODE}\nspark-1\n"), host=host))
    assert record["overlay_name"] == host


PUSH_HOST = "fixture.invalid"
PUSH_USER = "fixture-user"
PUSH_PORT = 2222
PUSH_PRIMARY = "eeeeeeee-2222-4333-8444-555555555555"
# A whole key, as ensure_key takes no other; its 32 bytes say what it is.
PUSH_PUBLIC_KEY = (
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGZpeHR1cmUtcHVibGljLWtleS1vZi10aGUtcGFpcmVy ragon-node"
)
PUSH_KEY = PUSH_PUBLIC_KEY.split()[1]
PASSWORD_CANARY = "fixture-password-canary"


class PushRecording:
    """Replace SSH and record both ends of a pairing in disposable directories."""

    def __init__(self, tmp_path):
        self.target = f"{PUSH_USER}@{PUSH_HOST}"
        self.host_line = f"[{PUSH_HOST}]:{PUSH_PORT} ssh-ed25519 AAAAhost"
        self.home = tmp_path / "secondary"
        self.authorized = self.home / ".ssh" / "authorized_keys"
        with patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home)):
            NodeIdentity.path().parent.mkdir(parents=True, exist_ok=True)
            NodeIdentity.path().write_text(NODE + "\n")
        self.events = []
        self.roles = []
        self.pauses = []  # what node_certificate asked to sleep
        self.needs_sudo = False
        self.failure = None

    @staticmethod
    def _ssh_keygen(argv):
        path = Path(argv[-1])
        if "-R" in argv:
            alias = argv[argv.index("-R") + 1]
            kept = [line for line in path.read_text().splitlines() if line.split()[:1] != [alias]]
            path.write_text("".join(f"{line}\n" for line in kept))
            return answer()
        lines = path.read_text().splitlines()
        return answer(out="\n".join(line for line in lines if line.split()[0] == argv[2]))

    def transport(self, argv, **kwargs):
        self.events.append((argv, kwargs))
        if argv[0] == "ssh-keygen":
            return self._ssh_keygen(argv)
        if argv[0] == "systemctl" or Path(argv[0]).name.lower() == "sc.exe":
            if argv[0] == "systemctl":  # the primary's daily renewal of the certificates
                assert argv[1] == "--user"
            return answer(0 if argv[0] == "systemctl" else 1060)
        assert argv[0] == "ssh"
        if "-G" in argv:
            return answer(out="fixture config\n")
        if "-N" in argv:
            from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

            assert (ModelGateTls.directory() / CA_CERT).is_file()
            # Even an SSH diagnostic containing a canary must stay out of surfaced output.
            kwargs["stderr"].write(PASSWORD_CANARY)
            return answer()
        if "-O" in argv:
            assert argv[-2:] == ["exit", self.target]
            return answer()
        assert argv[-2] == self.target
        return self.remote(argv[-1], argv, kwargs)

    def remote(self, command, argv, kwargs):
        from dreamference.node.fleet_session import REMOTE_ADMIN
        from dreamference.node.node_push_session import INSTALL

        locked_commands = {
            "info",
            "true",
            "certificate-read",
            "certificate-install",
            "cluster-leave",
            "unpair",
        }
        if command not in locked_commands:
            assert "ProxyCommand=false" in argv and "BatchMode=yes" in argv
        setup = {
            "uname -s": answer(out="Linux\n"),
            'test "$(id -u)" = 0 || sudo -n true': answer(int(self.needs_sudo)),
            "if test -f ~/.config/dreamference/node-id; then cat ~/.config/dreamference/node-id; fi": answer(),
            f"{REMOTE_ADMIN} node id && hostname": answer(out=f"{NODE}\nfixture-secondary\n"),
        }
        if command in setup:
            return setup[command]
        if command == "sh -s" or command.startswith("sh -c "):
            if command == "sh -s":
                assert kwargs["input"] == INSTALL
            else:
                assert "-t" in argv and not kwargs.get("input")
                assert "--role node --no-advertise --no-app --no-model" in command
            return answer()
        if command.endswith("node authorize"):
            return self.authorize(kwargs["input"])
        if command.endswith(("--check-primary", "--follow-primary")):
            from dreamference.node.node_admin_runtime import NodeAdminRuntime

            if command.endswith("--follow-primary") and self.failure == "key removed":
                self.authorized.write_text("")  # after the check of the key, before its use
            if self.failure == "no tag":  # as an earlier primary sends it
                sent = json.loads(kwargs["input"])
                del sent["key_tag"]
                kwargs["input"] = json.dumps(sent)
            output = StringIO()
            with (
                patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home)),
                redirect_stdout(output),
            ):
                followed = NodeAdminRuntime.push_follow(
                    StringIO(kwargs["input"]), check_only=command.endswith("--check-primary")
                )
            # "follow": the connection broke after the change.
            broke = command.endswith("--follow-primary") and self.failure == "follow"
            return answer(255 if broke else int(not followed), output.getvalue())
        if " node authorize --revoke-push " in command:
            with patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home)):
                revoked = NodeServe.revoke_push(command.rsplit(" ", 1)[-1])
            return answer(0 if revoked else 1)
        return self.locked(command, argv, kwargs)

    def locked(self, command, argv, kwargs=None):
        locked_commands = {
            "info",
            "true",
            "certificate-read",
            "certificate-install",
            "cluster-leave",
            "unpair",
        }
        assert command in locked_commands, command
        assert "ProxyCommand=false" not in argv
        assert "ControlPath=none" in argv
        known_hosts_argument = next(arg for arg in argv if arg.startswith("UserKnownHostsFile="))
        known_hosts = Path(known_hosts_argument.split("=", 1)[1].strip('"'))
        unconfirmed = (NodePairing.stored(NODE) or {"unconfirmed": True}).get("unconfirmed") is True
        if (
            command in {"certificate-read", "certificate-install", "cluster-leave", "unpair"}
            or not unconfirmed
        ):
            assert known_hosts == NodePairing.known_hosts() or known_hosts.name == "pins"
        else:
            assert known_hosts.name == "verify_known_hosts"
        expected_pin = f"{NodePairing.host_alias(NODE)} ssh-ed25519 AAAAhost\n"
        if known_hosts == NodePairing.known_hosts() and (
            not known_hosts.is_file() or known_hosts.read_text() != expected_pin
        ):
            return answer(255, err="Host key verification failed.\n")
        assert known_hosts.read_text() == expected_pin
        assert argv[argv.index("-i") + 1] == str(NodePairing.key_path())
        if self.failure == "interrupt":
            raise KeyboardInterrupt
        if self.failure == "unrestricted" and command == "true":
            return answer()
        if self.failure == "rust" and command in {"true", "certificate-read"}:
            return answer(
                2,
                err=(
                    "ragon node serve-job: this key may only ask for Ragon node operations "
                    "(info, status, start, stop, unpair, the jobs' and git's push and fetch of "
                    "jobs/<name>.git).\n"
                ),
            )
        if self.failure == "offline" or not self.authorized.is_file():
            return answer(255)
        if PUSH_PUBLIC_KEY.split()[1] not in self.authorized.read_text():
            return answer(255, err=f"{self.target}: Permission denied (publickey).\n")
        stdin = StringIO((kwargs or {}).get("input") or "")
        output, error = StringIO(), StringIO()
        with (
            patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home)),
            patch.object(sys, "stdin", stdin),
            redirect_stdout(output),
            redirect_stderr(error),
        ):
            code = NodeServe.serve(command, key_tag=NodeServe.key_tag(PUSH_PUBLIC_KEY))
        return answer(code, output.getvalue(), error.getvalue())

    def authorize(self, data):
        assert data == PUSH_PUBLIC_KEY + "\n"
        output = StringIO()
        with (
            patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home)),
            redirect_stdout(output),
        ):
            authorized = NodeServe.authorize(data.strip())
        return answer(0 if authorized else 1, out=output.getvalue())


@pytest.fixture
def push_recording(tmp_path, monkeypatch):
    from dreamference.accounts.accounts_service import AccountsService
    from dreamference.node import node_certificate
    from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

    recording = PushRecording(tmp_path)
    known = Path.home() / ".ssh" / "known_hosts"
    known.parent.mkdir(parents=True, exist_ok=True)
    known.write_text(recording.host_line + "\n")
    key = NodePairing.key_path()
    key.parent.mkdir(parents=True, exist_ok=True)
    key.write_text("fixture locked key")
    key.with_suffix(".pub").write_text(PUSH_PUBLIC_KEY)
    NodeIdentity.path().parent.mkdir(parents=True, exist_ok=True)
    NodeIdentity.path().write_text(PUSH_PRIMARY + "\n")
    NodeSettings.set_self_primary()
    monkeypatch.setattr(NodeSettings, "features", lambda: {NODE_PAIRING_V2: True})
    monkeypatch.setattr(
        AccountsService, "follow_role", lambda: recording.roles.append(NodeSettings.role())
    )
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: A_RAGON_ADMIN)
    monkeypatch.setattr(NodeServe, "info", lambda: {"node": NodeIdentity.read()})
    monkeypatch.setattr(subprocess, "run", recording.transport)
    # The certificate retries record their pauses and pass no time: node_certificate's clock alone.
    monkeypatch.setattr(
        node_certificate, "time", SimpleNamespace(sleep=recording.pauses.append, time=time.time)
    )
    return recording


def assert_retried_as_a_fresh_pairing(recording, events):
    """The node's certificate cannot be had in the recording: no signer, or a refused read.

    So a fresh pairing asks once, and again after each of the three pauses.
    """
    assert [argv[-1] for argv, _ in events].count("certificate-read") == 4
    assert recording.pauses == [10, 30, 60]


@pytest.mark.parametrize("existing_key", [False, True])
@pytest.mark.parametrize("receiver", ["python", "rust"])
def test_node_push_recorded_ssh(push_recording, existing_key, receiver, tmp_path, capsys):
    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.node_admin_hop import NodeAdminHop
    from dreamference.node.node_admin_runtime import NodeAdminRuntime
    from dreamference.node.node_settings import NodeSettings
    from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

    push_recording.failure = receiver
    identity = tmp_path / "existing-key" if existing_key else None
    if identity is not None:
        identity.write_text("fixture existing key")
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, identity)
    events = push_recording.events[:]
    [(master, kwargs)] = [(argv, options) for argv, options in events if "-N" in argv]
    assert kwargs["env"]["SSH_ASKPASS_REQUIRE"] == "never"
    assert "NumberOfPasswordPrompts=1" in master
    assert "StrictHostKeyChecking=yes" in master
    if identity is None:
        assert (
            "-i" not in master
            and "PreferredAuthentications=keyboard-interactive,password" in master
        )
    else:
        assert master[master.index("-i") + 1] == str(identity)
        assert "PreferredAuthentications=publickey" in master and "BatchMode=yes" in master
    commands = [argv[-1] for argv, _ in events]
    assert commands.index("sh -s") < next(
        i for i, cmd in enumerate(commands) if cmd.endswith("node authorize")
    )
    assert commands.index("info") < commands.index("true")
    commit = next(i for i, cmd in enumerate(commands) if cmd.endswith("--follow-primary"))
    assert commands.index("true") < commit
    assert push_recording.roles == ["secondary"]
    assert_retried_as_a_fresh_pairing(push_recording, events)
    ca = (ModelGateTls.directory() / CA_CERT).read_bytes()
    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        assert NodeSettings.role() == "secondary"
        assert NodeSettings.pinned_primary() == PUSH_PRIMARY
        assert AccountsSecondary.ca_path(PUSH_PRIMARY).read_bytes() == ca
        assert NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path())[0] == PUSH_PRIMARY
    saved = NodePairing.record_path(NODE)
    record = json.loads(saved.read_text())
    assert NodePairing.resolve(record) == PUSH_HOST
    assert NodePairing.host_alias(NODE) in NodePairing.known_hosts().read_text()
    restriction = push_recording.authorized.read_text()
    assert "restrict,no-pty,no-port-forwarding,no-agent-forwarding" in restriction
    assert "node serve-job --key " in restriction
    cap = capsys.readouterr()
    assert all(
        PASSWORD_CANARY not in value
        for value in (
            str([argv for argv, _ in events]),
            str(kwargs["env"]),
            saved.read_text(),
            restriction,
            cap.out,
            cap.err,
        )
    )
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, identity)
    requests = [
        argv[-1]
        for argv, _ in push_recording.events[len(events) :]
        if argv[0] == "ssh" and "-G" not in argv
    ]
    # A pairing that was there: one read, and no pause beyond the fresh pairing's three.
    assert (requests, push_recording.pauses) == (["info", "true", "certificate-read"], [10, 30, 60])
    push_recording.failure = "offline"
    previous = saved.read_bytes()
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, identity)
    assert saved.read_bytes() == previous
    assert sum("-N" in argv for argv, _ in push_recording.events) == 1


@pytest.mark.parametrize("failure", ["ssh-key", "ca", "signer"])
def test_node_push_checks_primary_trust_before_bootstrap(push_recording, failure, monkeypatch):
    from dreamference.node.node_admin_runtime import NodeAdminRuntime
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    def unavailable(*_args):
        raise OSError("fixture: primary trust unavailable")

    if failure == "ssh-key":
        monkeypatch.setattr(NodePairing, "ensure_key", lambda: "invalid key")
    elif failure == "ca":
        monkeypatch.setattr(ModelGateTls, "ensure", unavailable)
    else:
        monkeypatch.setattr(NodeAdminRuntime, "signer", unavailable)

    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert not push_recording.events
    assert not push_recording.authorized.exists()
    assert not NodePairing.record_path(NODE).exists()


@pytest.mark.parametrize("failure", ["interrupt", "unrestricted"])
def test_node_push_leaves_no_unverified_record_and_can_retry(push_recording, failure):
    push_recording.failure = failure
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    saved = NodePairing.record_path(NODE)
    assert not saved.exists()
    assert not NodePairing.known_hosts().exists()
    assert not push_recording.authorized.read_text()
    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        from dreamference.accounts.accounts_secondary import AccountsSecondary
        from dreamference.node.node_admin_hop import NodeAdminHop
        from dreamference.node.node_settings import NodeSettings

        assert not NodeServe.wipe_tokens().read_text()
        assert NodeSettings.role() == "single"
        assert not NodeAdminHop.primary_key_path().exists()
        assert not AccountsSecondary.ca_path(PUSH_PRIMARY).exists()
    assert push_recording.events[-1][0][-3:] == ["-O", "exit", push_recording.target]
    push_recording.failure = None
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert saved.is_file()
    assert len(push_recording.authorized.read_text().splitlines()) == 1


def test_node_push_accepts_forced_command_refusal_with_powershell_exit(
    push_recording, monkeypatch, capsys
):
    locked = push_recording.locked
    refusals = []

    def powershell(command, argv, kwargs=None):
        reply = locked(command, argv, kwargs)
        if command == "true":
            assert reply.returncode == 2 and reply.stderr
            refusals.append(reply.stderr)
            reply.returncode = 1
        return reply

    monkeypatch.setattr(push_recording, "locked", powershell)
    paired = NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert refusals, "the push must reach the remote forced-command probe"
    assert paired, capsys.readouterr().out
    assert NodePairing.is_member(NODE)


def _named_push(said: str) -> tuple[str, str, int, Path | None]:
    """The push that a message names, as the command line reads it."""
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    (command,) = re.findall(r"ragon-admin node push [^`\n]*", said)
    args = DreamferenceCLIController.build_parser().parse_args(shlex.split(command)[1:])
    return args.address, args.user, args.ssh_port, args.identity


def test_a_push_that_ends_early_names_itself_whole(push_recording, tmp_path, monkeypatch, capsys):
    """#1559: "run node push again" left out the address, --user, the port and the key."""
    key = tmp_path / "a key"
    key.write_text("k")
    with monkeypatch.context() as stopped:
        stopped.setattr(NodePairing, "_push_locked", MagicMock(side_effect=KeyboardInterrupt))
        assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, key)
    assert _named_push(capsys.readouterr().out) == (PUSH_HOST, PUSH_USER, PUSH_PORT, key)
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, key)
    capsys.readouterr()
    for broken in ("same_pairing", "_verified_push"):
        with monkeypatch.context() as changed:
            changed.setattr(NodePairing, broken, lambda *_args: False)
            assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, key)
        assert _named_push(capsys.readouterr().out) == (PUSH_HOST, PUSH_USER, PUSH_PORT, key)


def test_a_push_whose_key_goes_before_the_node_follows_saves_nothing(push_recording, capsys):
    """#1559: the node said yes to a key it no longer had, and the primary saved a dead pairing."""
    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.node_admin_hop import NodeAdminHop
    from dreamference.node.node_settings import NodeSettings

    push_recording.failure = "key removed"
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    said = capsys.readouterr().out
    assert "SSH key was removed here during the pairing" in said, said
    assert "could not follow this primary" in said and "SSH cleanup" not in said
    # The secondary cannot know the address; the primary names the whole push.
    assert "node push" not in next(line for line in said.splitlines() if "secondary says" in line)
    assert _named_push(said) == (PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert not NodePairing.record_path(NODE).exists() and not NodePairing.known_hosts().exists()
    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        assert NodeSettings.role() == "single" and not NodeSettings.pairing()
        assert not NodeAdminHop.primary_key_path().exists()
        assert not AccountsSecondary.ca_path(PUSH_PRIMARY).exists()
    assert push_recording.roles == []  # the accounts service followed nobody
    push_recording.failure = None
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert PUSH_KEY in push_recording.authorized.read_text()


def test_a_push_of_an_earlier_primary_names_no_key(push_recording):
    push_recording.failure = "no tag"
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert f"{PUSH_KEY} ragon-node" in push_recording.authorized.read_text()


def test_node_push_refuses_a_secondary_following_another_primary(push_recording):
    from dreamference.node.node_settings import NodeSettings

    previous = "cccccccc-2222-4333-8444-555555555555"
    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        NodeSettings.set_pinned_primary(previous)
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert not NodePairing.known_hosts().exists()
    assert not push_recording.authorized.exists()
    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        assert NodeSettings.pinned_primary() == previous


def test_node_push_hostname_can_be_monitored(push_recording, monkeypatch):
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)

    def lookup(host, port, **kwargs):
        assert host == PUSH_HOST and kwargs == {"type": socket.SOCK_STREAM}
        return [
            (socket.AF_INET, socket.SOCK_STREAM, 0, "", ("203.0.113.2", port)),
            (socket.AF_INET, socket.SOCK_STREAM, 0, "", ("192.168.50.2", port)),
        ]

    monkeypatch.setattr(socket, "getaddrinfo", lookup)
    assert NodePairing.model_probe_addresses([NODE]) == {NODE: ["192.168.50.2:8000"]}


def test_session_reports_literal_brackets_in_authorization_failure(pairing, capsys):
    session = Session(
        answer(0, f"{NODE}\nfixture\n"), authorize=answer(1, err="failed [/unmatched]")
    )
    assert NodePairing.pair_over_session(session) is None
    assert "failed [/unmatched]" in capsys.readouterr().out


@pytest.mark.parametrize("terminal", [True, False])
def test_node_push_only_requests_installer_elevation_on_a_terminal(
    push_recording, monkeypatch, terminal
):
    push_recording.needs_sudo = True
    monkeypatch.setattr(sys.stdin, "isatty", lambda: terminal)
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None) is terminal
    bootstrap = [argv for argv, _ in push_recording.events if "-N" in argv]
    installer = [argv for argv, _ in push_recording.events if argv[-1].startswith("sh -c ")]
    assert len(bootstrap) == 1
    assert len(installer) == int(terminal)


@pytest.mark.skipif(sys.platform != "linux", reason="the pushed installer runs on Linux (flock)")
def test_node_push_installer_retries_failure_and_skips_a_completed_install(tmp_path):
    from dreamference.node.node_push_session import INSTALL

    if shutil.which("flock") is None:
        pytest.skip("the pushed installer needs flock")
    commands = tmp_path / "bin"
    commands.mkdir()
    scripts = {
        "curl": """#!/bin/sh
while [ "$1" != -o ]; do shift; done
printf 'fixture installer' > "$2"
""",
        "bash": """#!/bin/sh
test "$(cat "$1")" = 'fixture installer' || exit 1
test "$2 $3 $4 $5 $6" = '--role node --no-advertise --no-app --no-model' || exit 1
printf 'installer called\n' >> "$HOME/calls"
test -z "$INTERRUPT_INSTALL" || exit 23
admin="$HOME/.local/share/dreamference/venv/bin/ragon-admin"
mkdir -p "${admin%/*}" "$HOME/.config/dreamference"
printf '#!/bin/sh\nexit 0\n' > "$admin"
touch "$HOME/.config/dreamference/node-id"
chmod +x "$admin"
printf 'fixture-id\n' > "$HOME/.config/dreamference/node-id"
""",
    }
    for name, script in scripts.items():
        path = commands / name
        path.write_text(script)
        path.chmod(0o700)

    env = {
        "HOME": str(tmp_path),
        "TMPDIR": str(tmp_path),
        "PATH": os.pathsep.join((str(commands), os.environ.get("PATH", os.defpath))),
    }
    marker = tmp_path / ".local" / "state" / "dreamference" / "node-push-installed"
    interrupted = subprocess.run(
        ["/bin/sh", "-s"],
        env={**env, "INTERRUPT_INSTALL": "1"},
        input=INSTALL,
        text=True,
        capture_output=True,
        timeout=5,
        check=False,
    )
    assert interrupted.returncode == 23
    assert not marker.exists()
    for _ in range(2):
        result = subprocess.run(
            ["/bin/sh", "-s"],
            env=env,
            input=INSTALL,
            text=True,
            capture_output=True,
            timeout=5,
            check=False,
        )
        assert result.returncode == 0, result.stderr
        assert marker.is_file()
    assert (tmp_path / "calls").read_text().splitlines() == ["installer called", "installer called"]


def test_node_push_installer_test_skips_on_macos(tmp_path):
    basetemp = str(tmp_path / "bt")
    code = (
        "import sys, urllib.request\n"
        "sys.platform = 'darwin'\n"
        "import pytest\n"
        "raise SystemExit(\n"
        "    pytest.main(\n"
        "        [\n"
        "            '-q',\n"
        "            '-rs',\n"
        "            '-p',\n"
        "            'no:cacheprovider',\n"
        "            '-o',\n"
        "            'addopts=',\n"
        f"            '--basetemp=' + {basetemp!r},\n"
        "            'tests/test_node_pairing.py'\n"
        "            '::test_node_push_installer_retries_failure_and_skips_a_completed_install',\n"
        "        ]\n"
        "    )\n"
        ")\n"
    )
    result = subprocess.run(
        [sys.executable, "-c", code],
        cwd=Path(__file__).resolve().parents[1],
        env={
            **os.environ,
            "HOME": str(tmp_path),
            "TMPDIR": str(tmp_path),
            "PYTHONIOENCODING": "utf-8",
        },
        capture_output=True,
        encoding="utf-8",
        timeout=30,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert "1 skipped" in result.stdout, result.stdout
    assert "the pushed installer runs on Linux (flock)" in result.stdout


# -- pairing through a browse ------------------------------------------------------------------------


@pytest.fixture
def advertised(pairing, monkeypatch):
    monkeypatch.setattr(
        NodePairing,
        "discover",
        classmethod(lambda cls, name: {"node": NODE, "name": "spark-1", "address": "192.0.2.7"}),
    )
    authorised = []
    monkeypatch.setattr(
        NodePairing,
        "authorize_on_node",
        classmethod(lambda cls, record, key, identity=None: authorised.append(record) or True),
    )
    return authorised


def test_pairing_through_a_browse_is_undone_when_another_machine_answers_the_new_key(
    advertised, pairing, capsys
):
    pairing["info"] = answer(0, json.dumps({"node": "99999999-2222-4333-8444-555555555555"}))
    assert not NodePairing.add("spark-1", user="owner")
    assert "not the node that was advertised" in capsys.readouterr().out
    assert not NodePairing.record_path(NODE).exists()


def test_pairing_through_a_browse_fails_when_the_new_key_gets_no_answer(
    advertised, pairing, capsys
):
    pairing["info"] = answer(255, "", "Connection refused")
    assert not NodePairing.add("spark-1", user="owner")
    assert "did not answer through the new key: Connection refused" in capsys.readouterr().out
    assert not NodePairing.record_path(NODE).exists()


@pytest.mark.parametrize("info", [answer(0, "not json"), answer(0, json.dumps({"version": "1"}))])
def test_pairing_through_a_browse_is_undone_when_the_new_key_gets_no_node_id_back(
    advertised, pairing, info, capsys
):
    # As in a pairing over a session: only the node's own id through the new key confirms it.
    pairing["info"] = info
    assert not NodePairing.add("spark-1", user="owner")
    assert "pairing removed" in capsys.readouterr().out
    assert not NodePairing.record_path(NODE).exists()


def test_pairing_through_a_browse_stops_when_the_node_does_not_authorise_the_key(
    pairing, monkeypatch, capsys
):
    monkeypatch.setattr(
        NodePairing,
        "discover",
        classmethod(lambda cls, name: {"node": NODE, "name": "spark-1", "address": "192.0.2.7"}),
    )
    monkeypatch.setattr(
        NodePairing, "authorize_on_node", classmethod(lambda cls, record, key, identity=None: False)
    )
    assert not NodePairing.add("spark-1", user="owner")
    assert "did not authorise" in capsys.readouterr().out
    assert not NodePairing.record_path(NODE).exists()


def test_pairing_through_a_browse_offers_the_key_ssh_config_gives_the_name_typed(
    pairing, monkeypatch
):
    # The browse answers with an address; `~/.ssh/config` names the machine by its name, and the
    # user it gives that name is used, so the key it gives that name must be offered with it.
    from pathlib import Path

    monkeypatch.setattr(
        NodePairing,
        "discover",
        classmethod(lambda cls, name: {"node": NODE, "name": "spark-1", "address": "192.0.2.7"}),
    )
    keys = {"spark-1": ("owner", Path("/keys/spark")), "192.0.2.7": (None, Path("/keys/default"))}
    monkeypatch.setattr(NodePairing, "ssh_config", classmethod(lambda cls, host: keys[host]))
    calls = []
    monkeypatch.setattr(subprocess, "run", lambda argv, **_: calls.append(argv) or answer(0))
    assert NodePairing.add("spark-1")
    assert calls[0][calls[0].index("-i") + 1] == str(Path("/keys/spark"))
    assert "owner@192.0.2.7" in calls[0]


def test_pairing_warns_when_lingering_is_off_on_the_node(advertised, pairing, capsys):
    pairing["info"] = answer(0, json.dumps({"node": NODE, "linger": False}))
    assert NodePairing.add("spark-1", user="owner")
    assert "loginctl enable-linger" in capsys.readouterr().out


def test_pairing_stops_when_ssh_keygen_cannot_make_the_key(monkeypatch, capsys):
    monkeypatch.setattr(
        NodePairing,
        "discover",
        classmethod(lambda cls, name: {"node": NODE, "name": "spark-1", "address": "192.0.2.7"}),
    )
    monkeypatch.setattr(NodePairing, "ensure_key", classmethod(lambda cls: None))
    monkeypatch.setattr(
        NodePairing, "ssh_config", classmethod(lambda cls, host: (None, NodePairing.key_path()))
    )
    assert not NodePairing.add("spark-1", user="owner")
    assert "ssh-keygen could not create" in capsys.readouterr().out


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")
def test_ensure_key_rebuilds_missing_pub_from_private_key():
    made = NodePairing.ensure_key()
    key = NodePairing.key_path()
    public = Path(f"{key}.pub")
    private = key.read_bytes()
    public.unlink()
    again = NodePairing.ensure_key()
    assert key.read_bytes() == private, "the private key that every paired node trusts is gone"
    assert again == made
    assert public.read_text(encoding="utf-8").strip() == made


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")
@pytest.mark.parametrize("cut", ["by a full disk", "before its first byte"])
def test_a_public_key_file_whose_write_was_cut_is_made_whole(cut):
    made = NodePairing.ensure_key()
    key = NodePairing.key_path()
    private, public = key.read_bytes(), Path(f"{key}.pub")
    if cut == "by a full disk":
        resource = pytest.importorskip("resource")
        public.unlink()
        soft, hard = resource.getrlimit(resource.RLIMIT_FSIZE)
        resource.setrlimit(resource.RLIMIT_FSIZE, (20, hard))  # the system stops every file there
        try:
            with pytest.raises(OSError, match="File too large"):
                NodePairing.ensure_key()
        finally:
            resource.setrlimit(resource.RLIMIT_FSIZE, (soft, hard))
        assert not public.exists(), "a cut file is in the place of the whole one"
    else:
        public.write_bytes(b"")
    assert NodePairing.ensure_key() == made
    assert (key.read_bytes(), public.read_text(encoding="utf-8").strip()) == (private, made)
    assert [path.name for path in key.parent.iterdir() if path.is_dir()] == []


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")
@pytest.mark.parametrize("kept", [20, 40, 67])
def test_a_public_key_file_that_holds_part_of_a_key_is_made_whole(kept):
    """A write of an earlier release can have left the type and only the start of the key."""
    made = NodePairing.ensure_key()
    key = NodePairing.key_path()
    private, public = key.read_bytes(), Path(f"{key}.pub")
    kind, data = made.split()[:2]
    public.write_text(f"{kind} {data[:kept]} ragon-node\n", encoding="utf-8")
    assert NodePairing.ensure_key() == made
    assert (key.read_bytes(), public.read_text(encoding="utf-8").strip()) == (private, made)


@pytest.mark.skipif(shutil.which("ssh-keygen") is None, reason="needs ssh-keygen")
@pytest.mark.skipif(os.name == "nt", reason="uses a POSIX shell ssh-keygen wrapper")
@pytest.mark.parametrize("missing", ["both files", "the public file"])
def test_two_callers_at_once_get_the_one_key(missing, tmp_path, monkeypatch):
    """The first one's ssh-keygen stops half way, with an empty `.pub`, until the second one had its turn."""
    if missing == "the public file":
        NodePairing.ensure_key()
        Path(f"{NodePairing.key_path()}.pub").unlink()
    half, go, real = tmp_path / "half", tmp_path / "go", shutil.which("ssh-keygen")
    tool = tmp_path / "bin/ssh-keygen"
    tool.parent.mkdir()
    tool.write_text(
        f"""#!/bin/sh
for file; do :; done
{shlex.quote(real)} "$@" </dev/null || exit 1
mkdir '{half}' 2>/dev/null || exit 0
if [ "$1" = -q ]; then mv "$file.pub" "$file.kept"; : >"$file.pub"; fi
n=0; while [ ! -e '{go}' ] && [ $n -lt 200 ]; do sleep 0.1; n=$((n+1)); done
if [ "$1" = -q ]; then mv "$file.kept" "$file.pub"; fi
""",
        encoding="utf-8",
    )
    tool.chmod(0o755)
    monkeypatch.setenv("PATH", f"{tool.parent}{os.pathsep}{os.environ['PATH']}")
    write_text = Path.write_text

    def slow_write(path, *args, **kwargs):
        if path.name.endswith(".pub"):
            path.write_bytes(b"")
            time.sleep(0.5)  # the file is there, its bytes are not
        return write_text(path, *args, **kwargs)

    monkeypatch.setattr(Path, "write_text", slow_write)
    with ThreadPoolExecutor(3) as pool:
        first = pool.submit(NodePairing.ensure_key)
        wait_until = time.monotonic() + 20
        while not half.exists() and time.monotonic() < wait_until:
            time.sleep(0.01)
        assert half.exists(), "the ssh-keygen fixture never reached the pause"
        second = pool.submit(NodePairing.ensure_key)
        wait([second], timeout=1)
        go.touch()
        time.sleep(0.25)
        third = pool.submit(NodePairing.ensure_key)
        answers = [first.result(30), second.result(30), third.result(30)]
    whole = Path(f"{NodePairing.key_path()}.pub").read_text(encoding="utf-8").strip()
    assert whole.startswith("ssh-ed25519 ")
    assert answers == [whole] * 3
    shown = subprocess.run(
        [real, "-y", "-f", str(NodePairing.key_path())], capture_output=True, text=True, check=True
    )
    assert shown.stdout.split()[1] == whole.split()[1], "the two files are not of one pair"


def test_a_private_key_that_ssh_keygen_cannot_read_is_kept_and_reported(monkeypatch):
    key = NodePairing.key_path()
    key.parent.mkdir(parents=True, exist_ok=True)
    key.write_text("private, without its public half", encoding="utf-8")
    calls = []
    monkeypatch.setattr(subprocess, "run", lambda argv, **_: calls.append(argv) or answer(1))
    assert NodePairing.ensure_key() is None
    assert key.read_text(encoding="utf-8") == "private, without its public half"
    assert not Path(f"{key}.pub").exists()
    assert [call[:2] for call in calls] == [["ssh-keygen", "-y"]]


def test_a_failing_ssh_keygen_is_reported_when_there_is_no_key(monkeypatch):
    public = Path(f"{NodePairing.key_path()}.pub")
    public.parent.mkdir(parents=True, exist_ok=True)
    public.write_text("a public key without its private half", encoding="utf-8")
    calls = []
    monkeypatch.setattr(subprocess, "run", lambda argv, **_: calls.append(argv) or answer(1))
    assert NodePairing.ensure_key() is None
    assert not public.exists()
    assert [call[:2] for call in calls] == [["ssh-keygen", "-q"]]


def test_a_login_that_fails_leaves_no_run_folder(monkeypatch, capsys):
    from dreamference.node import fleet_session

    opened = []

    class FailingSession:
        def __init__(self, host, user, run_dir, ssh_port=22, identity=None):
            self.run_dir, self.last_error = run_dir, "Permission denied (publickey,password)."
            run_dir.mkdir(parents=True, exist_ok=True)
            opened.append(run_dir)

        @staticmethod
        def new_run_dir():
            return NodePairing.nodes_dir() / "run"

        def open(self):
            return False

    monkeypatch.setattr(fleet_session, "FleetSession", FailingSession)
    monkeypatch.setattr(
        NodePairing, "ssh_config", classmethod(lambda cls, host: (None, NodePairing.key_path()))
    )
    assert not NodePairing.add_by_login("192.0.2.7", user="owner")
    assert "Could not log in to owner@192.0.2.7" in capsys.readouterr().out
    assert opened and not opened[0].exists()


# -- ssh's own configuration and failures ------------------------------------------------------------


def test_ssh_config_that_times_out_gives_no_user_and_the_default_key(monkeypatch):
    def slow(argv, **_):
        raise subprocess.TimeoutExpired(argv, 10)

    monkeypatch.setattr(subprocess, "run", slow)
    user, identity = NodePairing.ssh_config("spark-1")
    assert user is None and identity.as_posix().endswith(".ssh/id_ed25519")


def test_authorising_on_the_node_fails_cleanly_when_ssh_cannot_start(monkeypatch):
    def missing(argv, **_):
        raise OSError("no ssh")

    monkeypatch.setattr(subprocess, "run", missing)
    record = {"node": NODE, "address": "192.0.2.7", "user": "owner"}
    assert NodePairing.authorize_on_node(record, "ssh-ed25519 AAAA") is False


def test_a_request_to_a_node_that_is_not_on_the_network_answers_255_with_the_reason(monkeypatch):
    monkeypatch.setattr(NodePairing, "resolve", classmethod(lambda cls, record: None))
    result = NodePairing.run(
        {"node": NODE, "name": "spark-1", "address": "192.0.2.7", "user": "owner"}, "info"
    )
    assert result.returncode == 255 and "spark-1 is not on the network" in result.stderr


def test_full_node_id_only_selects_its_own_pairing():
    other = "22222222-2222-4222-8222-222222222222"
    NodePairing._save({"node": other, "name": NODE})
    assert NodePairing.find(NODE, browse=False) is None
    reviewed = {"node": NODE, "name": "renamed"}
    NodePairing._save(reviewed)
    assert NodePairing.find(NODE, browse=False) == reviewed


def test_a_corrupt_or_incomplete_node_record_is_skipped(tmp_path):
    folder = NodePairing.nodes_dir()
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "broken.json").write_text("{not json", encoding="utf-8")
    (folder / "partial.json").write_text(json.dumps({"node": "x"}), encoding="utf-8")
    (folder / "escaped.json").write_text(
        json.dumps({"node": "../../x", "address": "192.0.2.9"}), encoding="utf-8"
    )
    (folder / f"{NODE}.json").write_text(
        json.dumps({"node": NODE, "address": "192.0.2.7", "name": "spark-1"}), encoding="utf-8"
    )
    assert [record["node"] for record in NodePairing.paired()] == [NODE]


def test_removing_a_pairing_keeps_the_node_when_it_does_not_confirm(monkeypatch, capsys):
    record = {"node": NODE, "name": "spark-1", "address": "192.0.2.7", "user": "owner"}
    NodePairing._save(record)
    monkeypatch.setattr(
        NodePairing, "run", classmethod(lambda cls, record, request, **_: answer(255))
    )
    calls = []
    monkeypatch.setattr(subprocess, "run", lambda argv, **_: calls.append(argv) or answer())
    browsed = []  # an unpairing goes to the address it has; it does not browse the network first
    monkeypatch.setattr(
        NodePairing, "resolve", classmethod(lambda cls, record, *_, **__: browsed.append(record))
    )
    assert not NodePairing.remove("spark-1")
    assert browsed == []
    out = capsys.readouterr().out
    assert "did not confirm" in out and "Retry" in out
    assert NodePairing.record_path(NODE).exists()
    assert calls == []


def test_removing_a_node_that_is_not_paired_is_refused(capsys):
    assert not NodePairing.remove("spark-9")
    assert "No paired node named spark-9" in capsys.readouterr().out


def test_only_a_name_inside_the_overlay_domain_is_an_overlay_name():
    from dreamference.remote.remote_settings import OVERLAY_DOMAIN

    assert NodePairing.is_overlay_name(f"spark-1.{OVERLAY_DOMAIN}")
    assert not NodePairing.is_overlay_name(f"spark-1{OVERLAY_DOMAIN}")  # it only ends like one


def test_a_host_key_pinned_for_one_node_does_not_refuse_another():
    other = "66666666-7777-4888-9999-000000000000"
    assert NodePairing.pin_host_keys(NODE, ["ssh-ed25519 AAAAone"])
    assert NodePairing.pin_host_keys(other, ["ssh-ed25519 AAAAtwo"])
    assert not NodePairing.pin_host_keys(NODE, ["ssh-ed25519 AAAAtwo"])


def test_a_pinned_host_key_is_found_when_openssh_hashed_its_name(tmp_path):
    # `HashKnownHosts yes`, the default on Debian and Ubuntu: a name no longer reads as itself.
    keys = []
    for name in ("first", "second"):
        key = tmp_path / name
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], check=True)
        keys.append(" ".join(key.with_suffix(".pub").read_text().split()[:2]))
    assert NodePairing.pin_host_keys(NODE, keys[:1])
    known = NodePairing.known_hosts()
    # Not into a pipe: the ssh-keygen of Windows never ends there with -H.
    subprocess.run(["ssh-keygen", "-q", "-H", "-f", known], check=True, stderr=subprocess.DEVNULL)
    hashed = known.read_text()
    assert NODE not in hashed and hashed.startswith("|1|")

    assert not NodePairing.pin_host_keys(NODE, keys[1:]), "a changed host key"
    assert NodePairing.pin_host_keys(NODE, keys[:1], exact=True)
    assert known.read_text() == hashed
    known.write_text("|1|\n|1|%%|%%\n\n" + hashed)
    assert not NodePairing.pin_host_keys(NODE, keys[1:]), "a damaged line hides no pin"


# -- the forced command ------------------------------------------------------------------------------


def _primary_key(body, primary):
    return f"ssh-ed25519 {body} ragon-admin-primary-v1:{primary}:{NODE}:key"


@pytest.fixture
def pins(monkeypatch):
    """Reads who sends a primary's pairing key, without the RSA key it would carry."""
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    monkeypatch.setattr(
        NodeAdminRuntime,
        "decode_pairing_pin",
        staticmethod(lambda comment, member: (comment.split(":")[1], b"key")),
    )


@pytest.mark.parametrize("staged", [False, True], ids=["node add", "pairing request"])
def test_the_key_of_a_new_primary_takes_the_place_of_the_former_ones(pins, staged, capsys):
    """#1559: the former primary was gone, so it never took its own key back."""
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    keys = NodeServe.authorized_keys()
    keys.parent.mkdir(parents=True)
    keys.write_text("ssh-ed25519 AAAAown primary=node-a ragon-node\n")
    laptop, first = "ssh-ed25519 AAAAlaptop c", _primary_key("AAAAfirst", "node-a")
    second = _primary_key("AAAAsecond", "node-b")
    assert NodeServe.authorize(laptop) and NodeServe.authorize(first)
    NodeAdminRuntime.choose_primary("node-a")
    assert NodeServe.key_tag(first) in NodeServe.wipe_tokens().read_text()

    # The refusal says what becomes of the former key.
    capsys.readouterr()
    assert not NodeServe.authorize(second)
    said = capsys.readouterr().out
    assert f"removes the SSH key of node-a ({NodeServe.key_tag(first)})" in said
    assert "AAAAfirst" in keys.read_text()

    NodeAdminRuntime.choose_primary("node-b")
    if staged:
        assert NodeServe.authorize(second, issue_wipe=False, probe_only=True)
        assert "AAAAfirst" in keys.read_text()  # the new primary has confirmed nothing yet
        assert NodeServe.finish_pairing(second)
    else:
        assert NodeServe.authorize(second)
        # The new primary has not saved the pairing yet; it asks for the certificate once it has.
        for sender in (second, laptop, first):
            NodeServe.serve("info", key_tag=NodeServe.key_tag(sender))
        for sender in (laptop, first):
            NodeServe.serve("certificate-read", key_tag=NodeServe.key_tag(sender))
        assert "AAAAfirst" in keys.read_text() and "AAAAsecond" in keys.read_text()
        NodeServe.serve("certificate-read", key_tag=NodeServe.key_tag(second))
    text = keys.read_text()
    assert "AAAAfirst" not in text and text.endswith(" AAAAsecond primary=node-b ragon-node\n")
    assert "AAAAown" in text and "AAAAlaptop" in text and "--key probe-" not in text
    assert NodeServe.key_tag(first) not in NodeServe.wipe_tokens().read_text()
    assert NodeServe.authorize("ssh-ed25519 AAAAother c")
    assert "AAAAsecond" in keys.read_text()  # a laptop takes nobody's place


def _pair_with_b(pairing: str) -> None:
    """The node goes over to node-b, whose key is saved, with its name: the node's half of a pairing."""
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    NodeAdminRuntime.choose_primary("node-b")
    if pairing == "node add":
        assert NodeServe.authorize(_primary_key("AAAAb", "node-b"))
    else:
        assert NodeServe.authorize("ssh-ed25519 AAAAb b")
        assert NodeServe.name_primary(NodeServe.key_tag("ssh-ed25519 AAAAb b"), "node-b")


@pytest.mark.parametrize("pairing", ["node add", "node push"])
@pytest.mark.parametrize("held", ["at the primary it follows", "before a key is removed"])
def test_a_renewal_that_overlaps_a_change_of_primary_leaves_the_new_key(
    pins, held, pairing, monkeypatch
):
    """#1559: node-a's renewal looked, then node-b's pairing was saved, and the renewal removed it."""
    from dreamference.advisor.link_authorization import LinkAuthorization
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    # The node followed both others before, so node-b's earlier key is there too.
    tags = {}
    for name in ("x", "b", "a"):
        NodeAdminRuntime.choose_primary(f"node-{name}")
        assert NodeServe.authorize(_primary_key(f"AAAA{name}", f"node-{name}"))
        tags[name] = NodeServe.key_tag(f"ssh-ed25519 AAAA{name}")
    followed, interval = NodeAdminRuntime.followed, NodeServe._stage_interval
    pairings: list[Future] = []
    ended: list[str] = []

    def meanwhile() -> None:
        if not pairings:
            pairings.append(pool.submit(_pair_with_b, pairing))
            wait(pairings, 1)  # it goes on when the renewal keeps the pairing waiting

    def looked() -> str:
        primary = followed()
        meanwhile()
        return primary

    def stopping(tag, **options):
        if tag == tags["b"]:
            meanwhile()
        return interval(tag, **options)

    if held == "at the primary it follows":
        monkeypatch.setattr(NodeAdminRuntime, "followed", staticmethod(looked))
    else:
        monkeypatch.setattr(NodeServe, "_stage_interval", staticmethod(stopping))
    monkeypatch.setattr(
        LinkAuthorization, "_end", lambda _root, removed, *_args, **_options: ended.append(removed)
    )
    with ThreadPoolExecutor(1) as pool:
        NodeServe.serve("certificate-read", key_tag=tags["a"])
        pairings[0].result(10)
    assert NodeServe.paired_keys() == {tags["a"]: "node-a", tags["b"]: "node-b"}
    assert ended == [tags["x"]]  # nor did the advisor stage of the new pairing end
    assert f"{tags['b']} " in NodeServe.wipe_tokens().read_text()

    # node-a, which is the former one now, removes nothing; node-b's own request removes its key.
    NodeServe.serve("certificate-read", key_tag=tags["a"])
    assert tags["b"] in NodeServe.paired_keys()
    NodeServe.serve("certificate-read", key_tag=tags["b"])
    assert NodeServe.paired_keys() == {tags["b"]: "node-b"}


@pytest.mark.parametrize("removing", ["x", "b"])
def test_a_pairing_resumed_over_an_earlier_key_sees_that_a_renewal_removes_it(
    pins, removing, monkeypatch
):
    """#1559: node-b's confirmed pairing counted on its earlier key while node-a's renewal removed it."""
    from dreamference.advisor.link_authorization import LinkAuthorization
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    tags = {}
    for name in ("x", "b", "a"):
        NodeAdminRuntime.choose_primary(f"node-{name}")
        assert NodeServe.authorize(_primary_key(f"AAAA{name}", f"node-{name}"))
        tags[name] = NodeServe.key_tag(f"ssh-ed25519 AAAA{name}")
    second = _primary_key("AAAAb", "node-b")
    resumed: list[Future] = []

    def resume() -> bool:
        NodeAdminRuntime.choose_primary("node-b")
        return NodeServe.finish_pairing(second)

    def ending(_root, removed, *_args, **_options) -> None:
        if removed == tags[removing] and not resumed:
            resumed.append(pool.submit(resume))
            wait(resumed, 1)  # it goes on when the renewal keeps the pairing waiting

    monkeypatch.setattr(LinkAuthorization, "_end", ending)
    with ThreadPoolExecutor(1) as pool:
        NodeServe.serve("certificate-read", key_tag=tags["a"])
        finished = resumed[0].result(10)
    if removing == "x":  # node-b's key was still there, and the renewal then leaves it
        assert finished and NodeServe.paired_keys() == {tags["b"]: "node-b"}
        return
    assert not finished and NodeServe.paired_keys() == {tags["a"]: "node-a"}
    # A new request of node-b's pairs as usual.
    assert NodeServe.authorize(second, issue_wipe=False, probe_only=True)
    assert NodeServe.finish_pairing(second)
    assert NodeServe.paired_keys() == {tags["b"]: "node-b"}


def test_a_request_over_a_key_that_goes_meanwhile_leaves_the_former_one(pins, monkeypatch):
    """#1559: node-b asked while node-a's renewal removed its key; then node-a's went as well."""
    from dreamference.advisor.link_authorization import LinkAuthorization
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    for name in ("b", "a"):
        NodeAdminRuntime.choose_primary(f"node-{name}")
        assert NodeServe.authorize(_primary_key(f"AAAA{name}", f"node-{name}"))
    first, second = (NodeServe.key_tag(f"ssh-ed25519 AAAA{name}") for name in "ab")
    looked, go_on, interval = threading.Event(), threading.Event(), NodeServe._stage_interval

    def held(tag, **options):
        if tag == first:  # node-b's request has looked, and waits
            looked.set()
            assert go_on.wait(10)
        return interval(tag, **options)

    def ending(_root, removed, *_args, **_options) -> None:
        if removed == second:
            NodeAdminRuntime.choose_primary("node-b")
            asked.append(pool.submit(NodeServe.end_former, second))
            assert looked.wait(10)

    asked: list[Future] = []
    monkeypatch.setattr(NodeServe, "_stage_interval", staticmethod(held))
    monkeypatch.setattr(LinkAuthorization, "_end", ending)
    with ThreadPoolExecutor(1) as pool:
        NodeServe.end_former(first)
        go_on.set()
        asked[0].result(10)
    assert NodeServe.paired_keys() == {first: "node-a"}


def test_a_pairing_that_was_overtaken_removes_no_key(pins, monkeypatch):
    """#1559: node-a's request is finished here just as the node goes over to node-b."""
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    first, second = _primary_key("AAAAa", "node-a"), _primary_key("AAAAb", "node-b")
    assert NodeServe.authorize(first, issue_wipe=False, probe_only=True)
    authorize = NodeServe.authorize

    def overtaken(*args, **options):
        done = authorize(*args, **options)
        NodeAdminRuntime.choose_primary("node-b")
        assert authorize(second)
        return done

    monkeypatch.setattr(NodeServe, "authorize", overtaken)
    assert NodeServe.finish_pairing(first)
    assert set(NodeServe.paired_keys().values()) == {"node-a", "node-b"}


def test_a_new_key_that_cannot_be_written_leaves_the_former_one(pins, monkeypatch):
    """#1559: the former key went first, so a full disk left the node with neither."""
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    assert NodeServe.authorize(_primary_key("AAAAfirst", "node-a"))
    NodeAdminRuntime.choose_primary("node-b")
    replace = Path.replace

    def full_disk(path, target):
        if "AAAAsecond" in path.read_text(encoding="utf-8"):
            raise OSError("No space left on device")
        return replace(path, target)

    monkeypatch.setattr(Path, "replace", full_disk)
    with pytest.raises(OSError, match="No space"):
        NodeServe.authorize(_primary_key("AAAAsecond", "node-b"))
    assert "AAAAfirst" in NodeServe.authorized_keys().read_text()


def test_a_former_key_that_names_no_primary_is_named_for_removal_by_hand(pins, capsys):
    """#1559: an earlier version wrote no name on the line, so nothing removes it."""
    from dreamference.accounts.accounts_migrate import AccountsMigrate
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    assert NodeServe.authorize("ssh-ed25519 AAAAfirst a")
    NodeAdminRuntime.choose_primary("node-a")
    capsys.readouterr()
    second = _primary_key("AAAAsecond", "node-b")
    tag = NodeServe.key_tag("ssh-ed25519 AAAAfirst a")
    by_hand = f"ragon-admin node authorize --revoke-push {tag}"
    assert not NodeServe.authorize(second)
    said = capsys.readouterr().out
    assert f"line 1 of {NodeServe.authorized_keys()}" in said and by_hand in said
    # The command that changes the primary says it too: afterwards nothing is refused any more.
    AccountsMigrate.choose_primary("node-b")
    assert by_hand in capsys.readouterr().out
    # The line of a primary that pairs again gets its name, and keeps what was added to it.
    assert NodeServe.authorize("ssh-ed25519 AAAAsecond a")
    keys = NodeServe.authorized_keys()
    first, line = keys.read_text().splitlines()
    keys.write_text(f'{first}\nfrom="192.0.2.1",{line}\n')
    assert NodeServe.finish_pairing(second)
    first_after, line = keys.read_text().splitlines()
    assert first_after == first and line.startswith('from="192.0.2.1",command="')
    assert line.endswith(" AAAAsecond primary=node-b ragon-node")


KEY_LINES = json.loads(
    (
        Path(__file__).resolve().parent.parent / "ragon-rs/tests/fixtures/node_key_lines.json"
    ).read_text(encoding="utf-8")
)["cases"]


@pytest.mark.parametrize("case", KEY_LINES, ids=[case["about"] for case in KEY_LINES])
def test_a_key_line_is_read_as_the_launcher_reads_it(pins, case):
    """#1559: the launcher's tests read the same file (node_pairing.rs)."""
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    keys = NodeServe.authorized_keys()
    keys.parent.mkdir(parents=True)
    text = f"ssh-ed25519 AAAAown me\n{case['line']}\n"
    kept = "ssh-ed25519 AAAAown me\n"
    before = text.replace("\r\n", "\n")

    keys.write_bytes(text.encode())
    tag = case["tag"] or "0123456789abcdef"
    assert NodeServe.unauthorize(tag) is bool(case["tag"])
    assert keys.read_text() == (kept if case["tag"] else before)

    # Another primary's pairing takes the place of a line that names one, and of no other.
    keys.write_bytes(text.encode())
    NodeAdminRuntime.choose_primary("node-b")
    second = _primary_key("AAAAsecond", "node-b")
    assert NodeServe.authorize(second, probe_only=True) and NodeServe.finish_pairing(second)
    after = keys.read_text()
    assert after.startswith(kept if case["primary"] else before), after
    assert after.count("ssh-ed25519") == (2 if case["primary"] or not case["line"] else 3)


FORMER = "cccccccc-2222-4333-8444-555555555555"
FORMER_TAG = "0123456789abcdef"


def _former_line(primary=""):
    """The line of a former primary's key, as a released version wrote it when it names none."""
    command = f"/x/ragon-admin node serve-job --key {FORMER_TAG}"
    return NodePairing.authorized_line("ssh-ed25519 AAAAformer a", command, primary=primary)


@pytest.mark.parametrize("failure", ["", "follow", "host key", "record"])
def test_a_pushed_primary_removes_the_key_of_the_former_one(push_recording, failure, monkeypatch):
    """#1559: only once it has saved the pairing. A push that fails leaves the former key."""
    push_recording.authorized.parent.mkdir(parents=True)
    push_recording.authorized.write_text(f"ssh-ed25519 AAAAown me\n{_former_line(FORMER)}\n")
    if failure:
        append = NodePairing._append_host_keys

        publish = NodePairing.publish

        def refuse(record, *, confirmed=True):
            if confirmed:
                raise OSError("No space left on device")
            publish(record, confirmed=False)

        def append_to_probe_only(path, *args):
            return append(path, *args) if path.name == "verify_known_hosts" else False

        with monkeypatch.context() as broken:
            if failure == "follow":
                broken.setattr(push_recording, "failure", failure)
            elif failure == "host key":
                broken.setattr(NodePairing, "_append_host_keys", append_to_probe_only)
            else:
                broken.setattr(NodePairing, "publish", refuse)
            assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
        assert not NodePairing.record_path(NODE).exists()
        text = push_recording.authorized.read_text()
        assert "AAAAformer" in text and PUSH_KEY not in text
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert NodePairing.record_path(NODE).is_file()
    text = push_recording.authorized.read_text()
    assert "AAAAformer" not in text and text.startswith("ssh-ed25519 AAAAown me\n")
    assert text.endswith(f" {PUSH_KEY} primary={PUSH_PRIMARY} ragon-node\n")


@pytest.mark.parametrize("failure", ["follow", "record"])
def test_a_failed_push_keeps_the_host_pin_that_was_there(push_recording, failure, monkeypatch):
    """#2531: only a pin that the attempt added is taken back, as `keep_pin` does for node add."""
    pins = NodePairing.known_hosts()
    pins.parent.mkdir(parents=True, exist_ok=True)
    pins.write_text(f"{NodePairing.host_alias(NODE)} ssh-ed25519 AAAAhost\n")

    def refuse(record, *, confirmed=True):
        if confirmed:
            raise OSError("No space left on device")
        publish(record, confirmed=False)

    publish = NodePairing.publish
    if failure == "follow":
        monkeypatch.setattr(push_recording, "failure", failure)
    else:
        monkeypatch.setattr(NodePairing, "publish", refuse)

    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert not NodePairing.record_path(NODE).exists()
    assert pins.read_text() == f"{NodePairing.host_alias(NODE)} ssh-ed25519 AAAAhost\n"


def test_a_push_cut_off_after_its_record_is_finished_by_the_next(push_recording, monkeypatch):
    """#1559: the former key's removal is the last step, so a repeat has to do it."""
    push_recording.authorized.parent.mkdir(parents=True)
    push_recording.authorized.write_text(_former_line(FORMER) + "\n")

    def cut_off(_record):
        raise KeyboardInterrupt

    with monkeypatch.context() as broken:
        broken.setattr(NodePairing, "_certify", cut_off)
        assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert NodePairing.record_path(NODE).is_file()
    text = push_recording.authorized.read_text()
    assert "AAAAformer" in text and PUSH_KEY in text
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    [line] = push_recording.authorized.read_text().splitlines()
    assert line.endswith(f" {PUSH_KEY} primary={PUSH_PRIMARY} ragon-node")


@pytest.mark.parametrize("step", ["_save", "publish"])
def test_a_push_broken_off_while_its_record_is_published_keeps_its_key(
    push_recording, step, monkeypatch
):
    """#1559: a key taken back after the record was saved left a pairing no retry could use."""
    original = getattr(NodePairing, step)

    def break_off(*args, **kwargs):
        original(*args, **kwargs)
        if kwargs.get("confirmed", True):  # not at the record from before the key is sent
            raise KeyboardInterrupt

    removal = NodePairing.removal_path(NODE)  # of the node's last pairing, still open
    removal.parent.mkdir(parents=True, exist_ok=True)
    removal.write_text(json.dumps({"node": NODE, "name": "n", "membership": "earlier"}))
    with monkeypatch.context() as broken:
        broken.setattr(NodePairing, step, break_off)
        assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert NodePairing.record_path(NODE).is_file()
    assert PUSH_KEY in push_recording.authorized.read_text()
    assert removal.exists() is (step == "_save")
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert not removal.exists()


def test_a_push_to_a_node_that_refuses_the_paired_key_says_how_to_pair_again(
    push_recording, monkeypatch, capsys
):
    """#1559: the record is here and the key is gone there, so a repeat alone never succeeds."""
    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.node.cluster_authority import ClusterAuthority
    from dreamference.node.node_remove import NodeRemove

    monkeypatch.setattr(ClusterAuthority, "revoke_node", lambda _node: "")  # no root helper here
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    push_recording.authorized.write_text("ssh-ed25519 AAAAown me\n")
    capsys.readouterr()
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    said = capsys.readouterr().out
    assert "Permission denied (publickey)." in said
    assert f"`ragon-admin node remove {NODE} --local-only`" in said and "node push" in said

    removed = NodeRemove.remove(NODE, AccountsStore(), local_only=True)
    assert removed["removed"], removed
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert PUSH_KEY in push_recording.authorized.read_text()


def test_a_push_says_which_key_an_earlier_version_left(push_recording, capsys):
    """#1559: the push swallowed the node's reason, and with it the key to remove by hand."""
    from dreamference.accounts.accounts_migrate import AccountsMigrate
    from dreamference.node.node_settings import NodeSettings

    push_recording.authorized.parent.mkdir(parents=True)
    push_recording.authorized.write_text(_former_line() + "\n")
    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        NodeSettings.set_pinned_primary(FORMER)
    by_hand = f"ragon-admin node authorize --revoke-push {FORMER_TAG}"
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    said = capsys.readouterr().out
    assert said.count(f"This node follows {FORMER}.") == 1 and by_hand in said
    assert f"ragon-admin node primary {PUSH_PRIMARY}" in said

    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        AccountsMigrate.choose_primary(PUSH_PRIMARY)
    assert by_hand in capsys.readouterr().out
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    said = capsys.readouterr().out
    assert by_hand in said and NodeServe.key_tag(PUSH_PUBLIC_KEY) not in said
    assert "AAAAformer" in push_recording.authorized.read_text()


def test_unpairing_through_the_forced_command_removes_only_the_connecting_keys_line(capsys):
    first, second = "ssh-ed25519 AAAAfirst a", "ssh-ed25519 AAAAsecond b"
    NodeIdentity.ensure()
    assert NodeServe.authorize(first) and NodeServe.authorize(second)
    assert NodeServe.serve("unpair", key_tag=NodeServe.key_tag(first)) == 0
    lines = NodeServe.authorized_keys().read_text(encoding="utf-8")
    assert "AAAAfirst" not in lines and "AAAAsecond" in lines
    assert "unpaired" in capsys.readouterr().out


@pytest.mark.parametrize("tag", [None, "", "not-a-tag", "0123456789abcdef --key x"])
def test_unpairing_without_the_connecting_keys_tag_removes_nothing(tag, capsys):
    assert NodeServe.authorize("ssh-ed25519 AAAAfirst a")
    before = NodeServe.authorized_keys().read_text(encoding="utf-8")
    assert NodeServe.serve("unpair", key_tag=tag) == 1
    assert NodeServe.authorized_keys().read_text(encoding="utf-8") == before
    assert "no such key" in capsys.readouterr().out


def test_a_users_own_line_naming_the_same_tag_is_never_removed():
    tag = NodeServe.key_tag("ssh-ed25519 AAAAfirst a")
    path = NodeServe.authorized_keys()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"ssh-ed25519 AAAAown my laptop --key {tag}\n", encoding="utf-8")
    assert not NodeServe.unauthorize(tag)
    assert "AAAAown" in path.read_text(encoding="utf-8")


@pytest.mark.parametrize("key", ["", "ssh-ed25519", "not a key at all"])
def test_authorising_something_that_is_not_a_public_key_writes_nothing(key, capsys):
    assert not NodeServe.authorize(key)
    assert not NodeServe.authorized_keys().exists()
    assert "not a public key" in capsys.readouterr().out


@pytest.mark.parametrize(
    "request_",
    [
        "",
        "bash",
        "'unterminated",
        "info extra",
        "status now",
        "set-model a b",
        "model-receive m notanumber",
        "git-upload-pack",
        "job-shell x",
    ],
)
def test_anything_but_a_known_operation_is_refused(request_, monkeypatch, capsys):
    monkeypatch.setattr(
        subprocess, "run", lambda *a, **k: pytest.fail("refused requests run nothing")
    )
    assert NodeServe.serve(request_) == 2
    assert "serve-job" in capsys.readouterr().err


def test_a_job_repository_git_cannot_create_is_reported(monkeypatch, capsys):
    calls = []
    monkeypatch.setattr(
        subprocess, "run", lambda argv, **_: calls.append(argv) or answer(1, "", "disk full")
    )
    assert NodeServe.serve("git-receive-pack 'jobs/new-job.git'") == 1
    assert "could not create the job repository: disk full" in capsys.readouterr().err
    assert calls[0][:3] == ["git", "init", "--quiet"] and len(calls) == 1


def test_a_job_repository_is_created_before_the_first_push_is_received(monkeypatch):
    calls = []
    monkeypatch.setattr(subprocess, "run", lambda argv, **_: calls.append(argv) or answer())
    assert NodeServe.serve("git-receive-pack '/jobs/new-job.git'") == 0
    assert [argv[0] for argv in calls] == ["git", "git-receive-pack"]
    assert calls[1][1].endswith("new-job.git")


def test_job_logs_are_followed_from_the_offset_asked_for(monkeypatch):
    from dreamference.node.node_job import NodeJob

    followed = []
    monkeypatch.setattr(NodeJob, "read", classmethod(lambda cls, job_id: {"id": job_id}))
    monkeypatch.setattr(
        NodeJob,
        "follow",
        classmethod(lambda cls, job_id, offset=0: followed.append((job_id, offset)) or 0),
    )
    assert NodeServe.serve("job-logs 20151029-1102-abc 4096") == 0
    assert followed == [("20151029-1102-abc", 4096)]


def test_forge_and_adapter_requests_go_to_their_own_subsystems(monkeypatch):
    from dreamference.forge.forge_serve import ForgeServe
    from dreamference.node import node_serve
    from dreamference.node.node_adapter_sync import NodeAdapterSync

    seen = []
    monkeypatch.setattr(
        ForgeServe, "serve", classmethod(lambda cls, op, args: seen.append((op, args)) or 0)
    )
    monkeypatch.setattr(
        NodeAdapterSync,
        "receive",
        classmethod(lambda cls, args: seen.append(("adapter", args)) or 0),
    )
    assert NodeServe.serve("forge-status") == 0
    assert NodeServe.serve(f"{node_serve.RECEIVE_OPERATION} name 12") == 0
    assert seen == [("forge-status", []), ("adapter", ["name", "12"])]


@pytest.mark.parametrize("output, expected", [("yes\n", True), ("no\n", False), ("", None)])
def test_lingering_is_read_from_loginctl(output, expected, monkeypatch):
    monkeypatch.setattr(subprocess, "run", lambda argv, **_: answer(0, output))
    assert NodeServe.linger() is expected


def test_lingering_is_unknown_when_loginctl_cannot_run(monkeypatch):
    def missing(argv, **_):
        raise OSError("no loginctl")

    monkeypatch.setattr(subprocess, "run", missing)
    assert NodeServe.linger() is None


def test_a_ragon_admin_that_cannot_start_is_reported_as_a_failure(monkeypatch, capsys):
    def missing(argv, **_):
        raise OSError("not found")

    monkeypatch.setattr(subprocess, "run", missing)
    assert NodeServe.run_admin(["status"]) == 1
    assert "could not run ragon-admin" in capsys.readouterr().err


def test_info_reports_unknown_memory_when_it_cannot_be_read(monkeypatch):
    from dreamference.night_shift.night_shift_host import NightShiftHost

    def unreadable(cls):
        raise OSError("no /proc")

    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(unreadable))
    monkeypatch.setattr(NodeServe, "linger", classmethod(lambda cls: None))
    info = NodeServe.info()
    assert info["mem_available"] is None and info["mem_total"] is None


def _browse_shows(monkeypatch, *nodes):
    from dreamference.node.node_browser import NodeBrowser

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, *a, **k: list(nodes)))
    monkeypatch.setattr(NodePairing, "resolve_wait_s", 0.0)
    NodePairing.forget_resolved()


def test_model_probe_uses_overlay_peer_map_and_advertised_numeric_lan(monkeypatch):
    address = socket.inet_ntoa(bytes((192, 168, 1, 12)))
    overlay = socket.inet_ntoa(bytes((100, 72, 0, 12)))
    external = socket.inet_ntoa(bytes((203, 0, 113, 12)))
    name = f"peer.{NodePairing.overlay_domain()}"
    record = {"node": NODE, "name": "paired", "overlay_name": name, "old_way": False}
    path = NodePairing.record_path(NODE)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(record), encoding="utf-8")
    before = path.read_bytes()
    commands = []

    def discovery_command(args, **kwargs):
        commands.append(args)
        if args[0] == "netbird":
            peers = {"details": [{"fqdn": name, "netbirdIp": overlay}]}
            return subprocess.CompletedProcess(args, 0, stdout=json.dumps({"peers": peers}))
        records = [
            ("other", address, 9001),
            (NODE, "off-lan.invalid", 9002),
            (NODE, external, 9002),
            (NODE, address, 9002),
        ]
        output = "\n".join(
            f'=;lan0;IPv4;fixture;_ragon-node._tcp;local;fixture.local;{host};{port};"node={node}"'
            for node, host, port in records
        )
        return subprocess.CompletedProcess(args, 0, stdout=output)

    def no_dns(*args, **kwargs):
        pytest.fail("the monitor should never use system DNS")

    monkeypatch.setattr(NodeBrowser, "browse", REAL_BROWSE)
    monkeypatch.setattr(socket, "getaddrinfo", no_dns)
    monkeypatch.setattr(subprocess, "run", discovery_command)
    monkeypatch.setattr("dreamference.node.node_browser.shutil.which", lambda cmd: cmd)
    from dreamference.config.ports import DEFAULT_MODEL_PORT

    assert NodePairing.model_probe_addresses([NODE, "other"]) == {
        NODE: [f"{overlay}:{DEFAULT_MODEL_PORT}", f"{address}:9002"]
    }
    assert commands == [
        ["netbird", "--daemon-addr", "unix:///var/run/netbird.sock", "status", "--json"],
        ["avahi-browse", "-rtp", "-d", "local", "_ragon-node._tcp"],
    ]
    assert path.read_bytes() == before


def test_monitor_ssh_routes_pin_the_node_and_browse_only_on_a_lookup(monkeypatch):
    address = socket.inet_ntoa(bytes((192, 168, 50, 2)))
    path = NodePairing.record_path(NODE)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps({"node": NODE, "name": "paired", "user": "peer", "old_way": False}),
        encoding="utf-8",
    )
    browses = []

    def browse(*, merge, local_only):
        browses.append(NODE)
        return [{"node": NODE, "address": address, "port": "8000"}]

    monkeypatch.setattr(NodeBrowser, "browse", browse)
    known = NodePairing.monitor_ssh_routes([NODE, "missing"], lookup=False)
    assert list(known) == [NODE] and known[NODE]["hosts"] == [] and browses == []
    found = NodePairing.monitor_ssh_routes([NODE], lookup=True)[NODE]
    assert found["hosts"] == [address] and found["user"] == "peer" and browses == [NODE]
    assert f"HostKeyAlias={NodePairing.host_alias(NODE)}" in found["options"]
    assert "StrictHostKeyChecking=yes" in found["options"]
    assert "BatchMode=yes" in found["options"]


def test_model_probe_refuses_public_overlay_results_and_fixed_dns(monkeypatch):
    external = socket.inet_ntoa(bytes((203, 0, 113, 12)))
    name = f"peer.{NodePairing.overlay_domain()}"
    first = {"node": NODE, "name": "paired", "overlay_name": name}
    second = {
        "node": "fixed-test",
        "name": "fixed",
        "address_fixed": True,
        "address": "off-lan.invalid",
    }
    for record in (first, second):
        path = NodePairing.record_path(record["node"])
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({**record, "old_way": False}), encoding="utf-8")

    def no_dns(*args, **kwargs):
        pytest.fail("the monitor should never use system DNS")

    monkeypatch.setattr(socket, "getaddrinfo", no_dns)
    monkeypatch.setattr(NodeBrowser, "browse", lambda *, merge, local_only: [])
    monkeypatch.setattr(NodePairing, "_monitor_overlay_peers", lambda names: {name: external})
    assert NodePairing.model_probe_addresses([NODE, "fixed-test"]) == {NODE: [], "fixed-test": []}


def test_a_record_with_an_ip_is_resolved_by_id_and_rewritten_without_the_address(
    tmp_path, monkeypatch
):
    monkeypatch.setenv("HOME", str(tmp_path))
    record = {"node": NODE, "name": "spark-1", "address": "192.0.2.7", "user": "owner"}
    NodePairing.nodes_dir().mkdir(parents=True, exist_ok=True)
    NodePairing.record_path(NODE).write_text(json.dumps(record), encoding="utf-8")
    _browse_shows(monkeypatch, {"node": NODE, "name": "spark-1", "address": "192.0.2.99"})
    assert NodePairing.resolve(record) == "192.0.2.99"
    assert "address" not in json.loads(NodePairing.record_path(NODE).read_text(encoding="utf-8"))


def test_a_renamed_node_stays_paired_and_the_record_takes_its_new_name(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    NodePairing.nodes_dir().mkdir(parents=True, exist_ok=True)
    NodePairing.record_path(NODE).write_text(
        json.dumps({"node": NODE, "name": "old-name", "user": "owner"}), encoding="utf-8"
    )
    _browse_shows(monkeypatch, {"node": NODE, "name": "new-name", "address": "192.0.2.5"})
    record = NodePairing.find("old-name")
    assert record is not None
    command = NodePairing.ssh_command(record, "info")
    assert "owner@192.0.2.5" in command
    saved = json.loads(NodePairing.record_path(NODE).read_text(encoding="utf-8"))
    assert saved["name"] == "new-name" and "address" not in saved


def test_a_record_written_by_add_carries_no_address(advertised, pairing):
    pairing["info"] = answer(0, json.dumps({"node": NODE}))
    assert NodePairing.add("spark-1", user="owner")
    saved = json.loads(NodePairing.record_path(NODE).read_text(encoding="utf-8"))
    assert "address" not in saved and saved["node"] == NODE and saved["name"] == "spark-1"


def test_existing_paired_info_binds_the_gate_leaf_and_refuses_unattested_replies(monkeypatch):
    from pathlib import Path

    record = {"node": NODE, "user": "peer", "name": "paired", "ssh_port": 22}
    NodePairing._save(record)
    alias = NodePairing.host_alias(NODE)
    key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    NodePairing.known_hosts().write_text(f"{alias} {key}\n", encoding="utf-8")
    identity = NodePairing.key_path()
    identity.parent.mkdir(exist_ok=True)
    identity.write_text("test identity", encoding="utf-8")
    monkeypatch.setattr(NodePairing, "resolve", lambda _: "paired.invalid")
    target = NodePairing.nodes_dir() / "model-probe" / f"{NODE}.json"
    doc = {"node": NODE, "model_probe_leaf": "public leaf fixture", "model_port": 8123}
    reply = answer(0, json.dumps(doc))
    run = subprocess.run
    strict_calls = []
    direct_config = True

    def synthetic_peer(argv, **kwargs):
        if argv[0] == "ssh-keygen":
            return run(argv, **kwargs)
        if argv[1] == "-G":
            return answer(
                0, "hostname paired.invalid" if direct_config or "-F" in argv else "proxyjump relay"
            )
        assert argv[0] == "ssh" and argv[-1] == "info"
        if argv[1:3] == ["-F", "none"]:
            assert "GlobalKnownHostsFile=none" in argv and "StrictHostKeyChecking=yes" in argv
            assert "IdentityAgent=none" in argv and f"HostKeyAlias={alias}" in argv
            assert argv[-3] == "--"
            snapshot = next(a for a in argv if a.startswith('UserKnownHostsFile="')).split('"')[1]
            assert Path(snapshot).read_text(encoding="utf-8") == f"{alias} {key}\n"
            strict_calls.append(1)
        return reply

    monkeypatch.setattr(subprocess, "run", synthetic_peer)
    assert NodePairing.run(record, "info") == reply
    proof = json.loads(target.read_text(encoding="utf-8"))
    assert (proof["node"], proof["port"], proof["leaf"], proof["keys"]) == (
        NODE,
        8123,
        doc["model_probe_leaf"],
        [key],
    )
    stat = identity.stat()
    assert proof["identity"] == [stat.st_dev, stat.st_ino, stat.st_ctime_ns]
    for reply in (
        answer(0, json.dumps({**doc, "node": "another-node"})),
        answer(0, json.dumps({"node": NODE})),
        answer(0, "malformed"),
        answer(1, json.dumps(doc)),
    ):
        target.write_text(json.dumps(proof), encoding="utf-8")
        assert NodePairing.run(record, "info") == reply
        assert not target.exists()
    # Ordinary info still works with a different transport, but its output cannot seed a pin.
    direct_config = False
    reply = answer(0, json.dumps(doc))
    assert NodePairing.run(record, "info") == reply
    assert not target.exists()
    direct_config = True
    NodePairing.known_hosts().write_text(f"* {key}\n", encoding="utf-8")
    assert NodePairing.run(record, "info") == reply
    assert not target.exists()
    assert len(strict_calls) == 5


def test_model_probe_carries_validated_enrolled_port_across_topologies(monkeypatch):
    from dreamference.config.ports import DEFAULT_MODEL_PORT

    lan_fixed = socket.inet_ntoa(bytes((192, 168, 1, 20)))
    lan_advert = socket.inet_ntoa(bytes((192, 168, 1, 22)))
    lan_stale = socket.inet_ntoa(bytes((192, 168, 1, 23)))
    overlay_fixed = socket.inet_ntoa(bytes((100, 72, 0, 20)))
    overlay_only = socket.inet_ntoa(bytes((100, 72, 0, 21)))
    domain = NodePairing.overlay_domain()
    fixed_overlay_name = f"fixed-peer.{domain}"
    overlay_only_name = f"overlay-peer.{domain}"
    key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"

    identity = NodePairing.key_path()
    identity.parent.mkdir(parents=True, exist_ok=True)
    identity.write_text("test identity", encoding="utf-8")
    NodePairing.nodes_dir().mkdir(parents=True, exist_ok=True)

    specs = [
        (
            "fixed-lan",
            {
                "node": "fixed-lan",
                "name": "fixed-lan",
                "user": "peer",
                "old_way": False,
                "ssh_port": 22,
                "address_fixed": True,
                "address": lan_fixed,
            },
            9002,
        ),
        (
            "fixed-overlay",
            {
                "node": "fixed-overlay",
                "name": "fixed-overlay",
                "user": "peer",
                "old_way": False,
                "ssh_port": 22,
                "address_fixed": True,
                "address": fixed_overlay_name,
            },
            9003,
        ),
        (
            "overlay-only",
            {
                "node": "overlay-only",
                "name": "overlay-only",
                "user": "peer",
                "old_way": False,
                "ssh_port": 22,
                "overlay_name": overlay_only_name,
            },
            9004,
        ),
        (
            "multicast-lan",
            {
                "node": "multicast-lan",
                "name": "multicast-lan",
                "user": "peer",
                "old_way": False,
                "ssh_port": 22,
            },
            9005,
        ),
    ]
    NodePairing.known_hosts().write_text(
        "".join(f"{NodePairing.host_alias(node_id)} {key}\n" for node_id, _, _ in specs),
        encoding="utf-8",
    )
    run = subprocess.run
    current_port = {}
    for node_id, record, port in specs:
        NodePairing._save(record)
        current_port[node_id] = port

    monkeypatch.setattr(NodePairing, "resolve", lambda rec: f"{rec['node']}.invalid")

    def enroll_peer(argv, **kwargs):
        if argv[0] == "ssh-keygen":
            return run(argv, **kwargs)
        if argv[1] == "-G":
            return answer(0, "hostname peer.invalid")
        node_id = next(
            a.split("HostKeyAlias=ragon-node-", 1)[1]
            for a in argv
            if a.startswith("HostKeyAlias=ragon-node-")
        )
        doc = {
            "node": node_id,
            "model_probe_leaf": "public leaf fixture",
            "model_port": current_port[node_id],
        }
        return answer(0, json.dumps(doc))

    monkeypatch.setattr(subprocess, "run", enroll_peer)
    for _, record, _ in specs:
        assert NodePairing.run(record, "info").returncode == 0
    monkeypatch.setattr(subprocess, "run", run)

    monkeypatch.setattr(
        NodePairing,
        "_monitor_overlay_peers",
        lambda names: {
            name: ip
            for name, ip in (
                (fixed_overlay_name, overlay_fixed),
                (overlay_only_name, overlay_only),
            )
            if name in names
        },
    )
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        lambda *, merge, local_only: [
            {"node": "multicast-lan", "address": lan_stale, "port": str(DEFAULT_MODEL_PORT)},
            {"node": "multicast-lan", "address": lan_advert, "port": "9005"},
        ],
    )
    node_ids = [node_id for node_id, _, _ in specs]
    assert NodePairing.model_probe_addresses(node_ids) == {
        "fixed-lan": [f"{lan_fixed}:9002"],
        "fixed-overlay": [f"{overlay_fixed}:9003"],
        "overlay-only": [f"{overlay_only}:9004"],
        "multicast-lan": [f"{lan_advert}:9005"],
    }

    # Replacing a pairing record, SSH identity or host pin invalidates the cached port proof.
    NodePairing._save(specs[0][1])
    assert NodePairing.model_probe_addresses(["fixed-lan"]) == {
        "fixed-lan": [f"{lan_fixed}:{DEFAULT_MODEL_PORT}"]
    }
    NodePairing.known_hosts().write_text(
        f"{NodePairing.host_alias('fixed-overlay')} {key}\n", encoding="utf-8"
    )
    assert NodePairing.model_probe_addresses(["overlay-only"]) == {
        "overlay-only": [f"{overlay_only}:{DEFAULT_MODEL_PORT}"]
    }
    identity.unlink()
    identity.write_text("rotated identity", encoding="utf-8")
    assert NodePairing.model_probe_addresses(["fixed-overlay"]) == {
        "fixed-overlay": [f"{overlay_fixed}:{DEFAULT_MODEL_PORT}"]
    }


class MacSession(Session):
    """A Mac node: zsh says no such file for ragon-admin; the launcher answers `node id`."""

    def __init__(self, uname="Darwin\n"):
        super().__init__(answer(0, f"{NODE}\nmac-1\nmac-1\n"))
        self.uname = uname

    def run(self, command, input_text=None, timeout=None):
        self.commands.append((command, input_text))
        if command.startswith("$HOME/.local/share/dreamference/venv/bin/ragon-admin"):
            return answer(127, "", "zsh: no such file or directory: /Users/o/ragon-admin")
        if command == "uname -s":
            return answer(0, self.uname)
        return self.id_answer if command.endswith("hostname") else self.authorize


def test_a_mac_node_without_ragon_admin_is_paired_through_the_launcher(pairing):
    session = MacSession()
    record = NodePairing.pair_over_session(session)
    assert record is not None and record["name"] == "mac-1"
    asked = [c for c, _ in session.commands]
    assert "$HOME/.local/bin/ragon node id && hostname" in asked
    assert asked[-1] == "$HOME/.local/bin/ragon node authorize"


def test_a_linux_node_without_ragon_admin_is_not_asked_for_the_launcher(pairing, capsys):
    session = MacSession(uname="Linux\n")
    assert NodePairing.pair_over_session(session) is None
    assert not any(".local/bin/ragon " in c for c, _ in session.commands)
    assert "did not report a node id" in capsys.readouterr().out


def test_authorising_a_mac_node_asks_its_launcher_when_it_says_darwin(monkeypatch):
    calls = []

    def ssh(argv, **_):
        calls.append(argv[-1])
        if argv[-1].startswith("$HOME/.local/bin/ragon-admin"):
            return answer(127, "", "zsh: no such file or directory: ragon-admin")
        return answer(0, "Darwin\n")

    monkeypatch.setattr(subprocess, "run", ssh)
    record = {"node": NODE, "address": "192.0.2.7", "user": "owner"}
    assert NodePairing.authorize_on_node(record, "ssh-ed25519 AAAA", NodePairing.key_path()) is True
    assert calls[-1] == "$HOME/.local/bin/ragon node authorize"


# -- real sshd in a container --------------------------------------------------------------------------

REPO_ROOT = __import__("pathlib").Path(__file__).resolve().parent.parent
CONTAINER_USER = "peer"
CONTAINER_HOST = "peer-spark"
CONTAINER_PORT = 2222
CONTAINER_UID = 1000
SSHD_CONTAINER_ENV = "RAGON_SSHD_CONTAINER_TESTS"
REQUIRE_SSHD_CONTAINER_ENV = "RAGON_REQUIRE_SSHD_CONTAINER"
DOCKER_TIMEOUT_S = 30
SSH_TIMEOUT_S = 20
SSH_TRANSPORT_EXIT = 255

_CONTAINER_TCP_RELAY = (
    "import contextlib, os, socket, sys, threading\n"
    "sock = socket.create_connection(('127.0.0.1', int(sys.argv[1])), timeout=5.0)\n"
    "def stdin_to_sock():\n"
    "    try:\n"
    "        while True:\n"
    "            chunk = os.read(0, 16384)\n"
    "            if not chunk:\n"
    "                break\n"
    "            sock.sendall(chunk)\n"
    "    except OSError:\n"
    "        pass\n"
    "    with contextlib.suppress(OSError):\n"
    "        sock.shutdown(socket.SHUT_WR)\n"
    "worker = threading.Thread(target=stdin_to_sock, daemon=True)\n"
    "worker.start()\n"
    "try:\n"
    "    while True:\n"
    "        data = sock.recv(16384)\n"
    "        if not data:\n"
    "            break\n"
    "        view = memoryview(data)\n"
    "        while view:\n"
    "            written = os.write(1, view)\n"
    "            view = view[written:]\n"
    "except OSError:\n"
    "    pass\n"
    "finally:\n"
    "    with contextlib.suppress(OSError):\n"
    "        sock.close()\n"
)


def _sshd_missing_prerequisite() -> str | None:
    import shutil
    import sys
    from pathlib import Path

    if sys.platform != "linux":
        return "throwaway Linux sshd container requires Linux"
    missing = next(
        (tool for tool in ("docker", "ssh", "ssh-keygen", "openssl") if not shutil.which(tool)),
        None,
    )
    if missing is not None:
        return f"{missing} is not installed"
    if not Path("/usr/sbin/sshd").is_file():
        return "/usr/sbin/sshd is not installed"
    try:
        info = subprocess.run(
            ["docker", "info"], capture_output=True, text=True, timeout=15, check=False
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        return f"docker daemon probe failed: {exc}"
    if info.returncode != 0:
        return f"docker daemon is not reachable: {info.stderr.strip()[:120]}"
    return None


def _sshd_container_gate() -> tuple[bool, str | None]:
    import os

    required = os.environ.get(REQUIRE_SSHD_CONTAINER_ENV) == "1"
    enabled = os.environ.get(SSHD_CONTAINER_ENV)
    if enabled == "0":
        reason = (
            f"{REQUIRE_SSHD_CONTAINER_ENV}=1 conflicts with {SSHD_CONTAINER_ENV}=0"
            if required
            else f"{SSHD_CONTAINER_ENV}=0"
        )
        return required, reason
    if enabled != "1" and not required:
        return False, f"set {SSHD_CONTAINER_ENV}=1 to run the throwaway sshd container"
    return required, _sshd_missing_prerequisite()


def _enforce_sshd_container_gate() -> None:
    required, reason = _sshd_container_gate()
    if reason is not None:
        if required:
            pytest.fail(reason)
        pytest.skip(reason)


def _tar_add_dir(archive, name: str, *, mode: int = 0o755, uid: int = 0, gid: int = 0) -> None:
    import tarfile

    entry = tarfile.TarInfo(name)
    entry.type = tarfile.DIRTYPE
    entry.mode, entry.uid, entry.gid = mode, uid, gid
    archive.addfile(entry)


def _tar_add_bytes(
    archive, name: str, payload: bytes, *, mode: int = 0o644, uid: int = 0, gid: int = 0
) -> None:
    import io
    import tarfile

    entry = tarfile.TarInfo(name)
    entry.size = len(payload)
    entry.mode, entry.uid, entry.gid = mode, uid, gid
    archive.addfile(entry, io.BytesIO(payload))


def _tar_add_symlink(archive, name: str, target: str) -> None:
    import tarfile

    entry = tarfile.TarInfo(name)
    entry.type = tarfile.SYMTYPE
    entry.linkname = target
    entry.mode = 0o777
    archive.addfile(entry)


def _build_sshd_rootfs(host_key_dir, password_hash: str) -> bytes:
    import io
    import os
    import sys
    import tarfile
    from pathlib import Path

    buf = io.BytesIO()
    wrapper = (
        "#!/bin/sh\n"
        f'HOME=/home/{CONTAINER_USER} PYTHONPATH="{REPO_ROOT}" '
        f'exec "{sys.executable}" -c "from dreamference.cli import main; raise SystemExit(main())" "$@"\n'
    ).encode()
    sshd_config = (
        f"Port {CONTAINER_PORT}\n"
        "ListenAddress 127.0.0.1\n"
        "HostKey /etc/ssh/ssh_host_ed25519_key\n"
        "PidFile /run/sshd/sshd.pid\n"
        "UsePAM no\n"
        "PermitRootLogin no\n"
        f"AllowUsers {CONTAINER_USER}\n"
        "PasswordAuthentication yes\n"
        "KbdInteractiveAuthentication no\n"
        "PubkeyAuthentication yes\n"
        "AuthorizedKeysFile .ssh/authorized_keys\n"
        "StrictModes yes\n"
        "PermitEmptyPasswords no\n"
        "LogLevel VERBOSE\n"
        # A folder a test may put commands in, as the release download of `node push` needs one.
        f"SetEnv PATH=/home/{CONTAINER_USER}/test-bin:/usr/local/bin:/usr/bin:/bin\n"
    ).encode()
    with tarfile.open(fileobj=buf, mode="w") as archive:
        for top in ("bin", "sbin", "lib", "lib64"):
            host_top = Path(f"/{top}")
            if host_top.is_symlink():
                _tar_add_symlink(archive, top, os.fspath(host_top.readlink()))
            elif host_top.is_dir():
                _tar_add_dir(archive, top)
        for folder in ("usr", "dev", "proc", "sys", "etc", "etc/ssh", "run", "run/sshd", "var"):
            _tar_add_dir(archive, folder)
        _tar_add_dir(archive, "var/empty")
        _tar_add_dir(archive, "tmp", mode=0o1777)
        _tar_add_dir(archive, "root", mode=0o700)
        _tar_add_dir(archive, "home")
        for rel, mode in (
            ("", 0o755),
            ("/.local", 0o755),
            ("/.local/bin", 0o755),
            ("/.local/share", 0o755),
            ("/.local/share/dreamference", 0o755),
            ("/.local/share/dreamference/venv", 0o755),
            ("/.local/share/dreamference/venv/bin", 0o755),
            ("/.config", 0o700),
            ("/.config/dreamference", 0o700),
        ):
            _tar_add_dir(
                archive,
                f"home/{CONTAINER_USER}{rel}",
                mode=mode,
                uid=CONTAINER_UID,
                gid=CONTAINER_UID,
            )
        _tar_add_bytes(
            archive,
            "etc/passwd",
            (
                "root:x:0:0:root:/root:/bin/sh\n"
                "sshd:x:108:65534::/run/sshd:/usr/sbin/nologin\n"
                f"{CONTAINER_USER}:x:{CONTAINER_UID}:{CONTAINER_UID}:peer:/home/{CONTAINER_USER}:/bin/sh\n"
            ).encode(),
        )
        _tar_add_bytes(
            archive,
            "etc/group",
            f"root:x:0:\nnogroup:x:65534:\n{CONTAINER_USER}:x:{CONTAINER_UID}:\n".encode(),
        )
        _tar_add_bytes(
            archive,
            "etc/shadow",
            (
                "root:*:19000:0:99999:7:::\n"
                "sshd:*:19000:0:99999:7:::\n"
                f"{CONTAINER_USER}:{password_hash}:19000:0:99999:7:::\n"
            ).encode(),
            mode=0o600,
        )
        _tar_add_bytes(
            archive,
            "etc/nsswitch.conf",
            b"passwd: files\ngroup: files\nshadow: files\nhosts: files\n",
        )
        _tar_add_bytes(archive, "etc/shells", b"/bin/sh\n/bin/bash\n")
        _tar_add_bytes(archive, "etc/hostname", f"{CONTAINER_HOST}\n".encode())
        _tar_add_bytes(archive, "etc/hosts", f"127.0.0.1 localhost {CONTAINER_HOST}\n".encode())
        ld_cache = Path("/etc/ld.so.cache")
        if ld_cache.is_file():
            _tar_add_bytes(archive, "etc/ld.so.cache", ld_cache.read_bytes())
        _tar_add_bytes(
            archive,
            "etc/ssh/ssh_host_ed25519_key",
            (host_key_dir / "host_key").read_bytes(),
            mode=0o600,
        )
        _tar_add_bytes(
            archive,
            "etc/ssh/ssh_host_ed25519_key.pub",
            (host_key_dir / "host_key.pub").read_bytes(),
        )
        _tar_add_bytes(archive, "etc/ssh/sshd_config", sshd_config)
        _tar_add_bytes(
            archive,
            f"home/{CONTAINER_USER}/.config/dreamference/node-id",
            f"{NODE}\n".encode(),
            mode=0o600,
            uid=CONTAINER_UID,
            gid=CONTAINER_UID,
        )
        for admin_rel in (
            ".local/bin/ragon-admin",
            ".local/share/dreamference/venv/bin/ragon-admin",
        ):
            _tar_add_bytes(
                archive,
                f"home/{CONTAINER_USER}/{admin_rel}",
                wrapper,
                mode=0o755,
                uid=CONTAINER_UID,
                gid=CONTAINER_UID,
            )
    return buf.getvalue()


def _interpreter_prefix(executable: Path) -> Path:
    return (
        executable.parent.parent
        if executable.parent.name in ("bin", "Scripts")
        else executable.parent
    )


def _executable_chain_roots(executable: Path) -> set[Path]:
    roots: set[Path] = set()
    current = Path(os.path.normpath(executable))
    seen: set[Path] = set()
    for _ in range(40):
        if current in seen:
            break
        seen.add(current)
        prefix = _interpreter_prefix(current)
        roots.update((prefix, prefix.resolve()))
        if not current.is_symlink():
            break
        target = current.readlink()
        joined = target if target.is_absolute() else current.parent / target
        current = Path(os.path.normpath(joined))
    return roots


def _pyvenv_home_roots(prefixes: tuple[Path, ...]) -> set[Path]:
    roots: set[Path] = set()
    for prefix in prefixes:
        cfg = prefix / "pyvenv.cfg"
        if not cfg.is_file():
            continue
        for line in cfg.read_text(encoding="utf-8", errors="ignore").splitlines():
            key, sep, value = line.partition("=")
            if sep and key.strip() == "home" and value.strip():
                home_dir = Path(os.path.normpath(value.strip()))
                root = home_dir.parent if home_dir.name in ("bin", "Scripts") else home_dir
                roots.update((root, root.resolve()))
    return roots


def _sshd_ro_mounts() -> list[str]:
    mounted: list[Path] = [Path("/usr")]
    args = ["-v", "/usr:/usr:ro"]
    top_symlinks: set[Path] = set()
    for top in ("bin", "sbin", "lib", "lib64"):
        host_top = Path(f"/{top}")
        if host_top.is_symlink():
            top_symlinks.add(host_top)
        elif host_top.is_dir():
            mounted.append(host_top)
            args.extend(["-v", f"/{top}:/{top}:ro"])
    prefixes = (Path(sys.prefix), Path(sys.prefix).resolve())
    candidates = {
        REPO_ROOT,
        REPO_ROOT.resolve(),
        *prefixes,
        Path(sys.base_prefix),
        Path(sys.base_prefix).resolve(),
        *_executable_chain_roots(Path(sys.executable)),
        *_pyvenv_home_roots(prefixes),
    }
    extra_dirs = sorted(
        (
            folder
            for folder in candidates
            if folder.is_dir()
            and folder not in top_symlinks
            and folder != Path("/")
            and folder.resolve() != Path("/")
        ),
        key=lambda item: len(item.parts),
    )
    for folder in extra_dirs:
        if any(folder.is_relative_to(parent) for parent in mounted):
            continue
        mounted.append(folder)
        text = str(folder)
        args.extend(["-v", f"{text}:{text}:ro"])
    return args


def _isolate_ssh_client(tmp_path, monkeypatch):
    import os
    import shlex
    import shutil

    real_ssh = shutil.which("ssh")
    assert real_ssh is not None, "ssh binary is required"
    for var in (
        "SSH_AUTH_SOCK",
        "SSH_AGENT_PID",
        "SSH_ASKPASS",
        "SSH_ASKPASS_REQUIRE",
        "RAGON_ASKPASS_SOCKET",
        "RAGON_ASKPASS_HOST",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "KRB5CCNAME",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
    ):
        monkeypatch.delenv(var, raising=False)
    ssh_dir = tmp_path / "isolated-ssh"
    ssh_dir.mkdir(mode=0o700)
    ssh_config = ssh_dir / "ssh_config"
    ssh_config.write_text(
        "Host *\n"
        "    GlobalKnownHostsFile /dev/null\n"
        "    IdentityAgent none\n"
        "    PKCS11Provider none\n"
        "    SecurityKeyProvider none\n"
        "    GSSAPIAuthentication no\n"
        "    ForwardAgent no\n"
        "    ForwardX11 no\n"
        "    ProxyCommand none\n",
        encoding="utf-8",
    )
    ssh_config.chmod(0o600)
    bin_dir = ssh_dir / "bin"
    bin_dir.mkdir(mode=0o700)
    wrapper = bin_dir / "ssh"
    wrapper.write_text(
        f'#!/bin/sh\nexec {shlex.quote(real_ssh)} -F {shlex.quote(str(ssh_config))} "$@"\n',
        encoding="utf-8",
    )
    wrapper.chmod(0o700)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}")
    return ssh_config


def _pump_socket_to_pipe(client: socket.socket, pipe) -> None:
    import contextlib

    try:
        while True:
            chunk = client.recv(16384)
            if not chunk:
                break
            pipe.write(chunk)
            pipe.flush()
    except OSError:
        pass
    finally:
        with contextlib.suppress(OSError):
            pipe.close()


def _pump_pipe_to_socket(pipe, client: socket.socket, proc: subprocess.Popen) -> None:
    import contextlib

    try:
        while True:
            chunk = pipe.read1(16384) if hasattr(pipe, "read1") else pipe.read(16384)
            if not chunk:
                break
            client.sendall(chunk)
    except OSError:
        pass
    finally:
        with contextlib.suppress(OSError):
            client.shutdown(socket.SHUT_WR)
        with contextlib.suppress(OSError):
            client.close()
        with contextlib.suppress(OSError):
            pipe.close()
        with contextlib.suppress(subprocess.TimeoutExpired):
            proc.wait(timeout=2)


def _stop_bridge_proc(proc: subprocess.Popen) -> None:
    import contextlib

    if proc.poll() is not None:
        return
    with contextlib.suppress(OSError):
        proc.terminate()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        with contextlib.suppress(OSError):
            proc.kill()
        with contextlib.suppress(subprocess.TimeoutExpired):
            proc.wait(timeout=2)


class _LoopbackSshdRelay:
    def __init__(self, container: str) -> None:
        import threading

        self._container = container
        self._closed = threading.Event()
        self._lock = threading.Lock()
        self._listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._listener.bind(("127.0.0.1", 0))
        self._listener.listen(16)
        self.port = int(self._listener.getsockname()[1])
        self._clients: list[socket.socket] = []
        self._procs: list[subprocess.Popen] = []
        self._threads: list[threading.Thread] = []

    def start(self) -> None:
        import threading

        accept_thread = threading.Thread(target=self._accept_loop, daemon=True)
        accept_thread.start()
        self._threads.append(accept_thread)

    def _spawn_bridge(self, client: socket.socket) -> None:
        import contextlib
        import sys
        import threading

        try:
            proc = subprocess.Popen(
                [
                    "docker",
                    "exec",
                    "-i",
                    self._container,
                    sys.executable,
                    "-u",
                    "-c",
                    _CONTAINER_TCP_RELAY,
                    str(CONTAINER_PORT),
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
            )
        except OSError:
            with contextlib.suppress(OSError):
                client.close()
            return
        with self._lock:
            if self._closed.is_set():
                with contextlib.suppress(OSError):
                    client.close()
                proc.kill()
                proc.wait(timeout=2)
                return
            self._clients.append(client)
            self._procs.append(proc)
        to_proc = threading.Thread(
            target=_pump_socket_to_pipe, args=(client, proc.stdin), daemon=True
        )
        from_proc = threading.Thread(
            target=_pump_pipe_to_socket, args=(proc.stdout, client, proc), daemon=True
        )
        to_proc.start()
        from_proc.start()
        with self._lock:
            self._threads.extend([to_proc, from_proc])

    def _accept_loop(self) -> None:
        while not self._closed.is_set():
            try:
                client, _ = self._listener.accept()
            except OSError:
                return
            self._spawn_bridge(client)

    def close(self) -> None:
        import contextlib

        self._closed.set()
        with contextlib.suppress(OSError):
            self._listener.shutdown(socket.SHUT_RDWR)
        with contextlib.suppress(OSError):
            self._listener.close()
        with self._lock:
            clients = list(self._clients)
            procs = list(self._procs)
            threads = list(self._threads)
        for client in clients:
            with contextlib.suppress(OSError):
                client.shutdown(socket.SHUT_RDWR)
            with contextlib.suppress(OSError):
                client.close()
        for proc in procs:
            _stop_bridge_proc(proc)
        for thread in threads:
            thread.join(timeout=3)


def _ssh_banner_ready(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.75) as probe:
            probe.settimeout(0.75)
            return probe.recv(16).startswith(b"SSH-2.0-")
    except OSError:
        return False


def _wait_for_ssh_banner(port: int, container: str, timeout_s: float = 12.0) -> None:
    import time

    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if _ssh_banner_ready(port):
            return
        time.sleep(0.05)
    logs = subprocess.run(
        ["docker", "logs", container],
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    pytest.fail(f"sshd container {container} never answered on 127.0.0.1:{port}: {logs.stderr}")


def _docker_inspect_confirms_absent(kind: str, completed: subprocess.CompletedProcess[str]) -> bool:
    if completed.returncode == 0:
        return False
    combined = f"{completed.stderr}\n{completed.stdout}".lower()
    return "no such object" in combined or f"no such {kind}" in combined


def _run_sshd_cleanup_cmd(cmd: list[str], errors: list[str]) -> None:
    try:
        subprocess.run(cmd, capture_output=True, text=True, timeout=DOCKER_TIMEOUT_S, check=False)
    except (OSError, subprocess.SubprocessError, AssertionError, RuntimeError, ValueError) as exc:
        errors.append(f"{' '.join(cmd)} failed: {exc}")


def _verify_sshd_resource_removed(kind: str, target: str, errors: list[str]) -> None:
    try:
        inspected = subprocess.run(
            ["docker", kind, "inspect", target],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
    except (OSError, subprocess.SubprocessError, AssertionError, RuntimeError, ValueError) as exc:
        errors.append(f"docker {kind} inspect {target} failed: {exc}")
        return
    if inspected.returncode == 0:
        errors.append(f"disposable {kind} {target} still exists after cleanup")
    elif not _docker_inspect_confirms_absent(kind, inspected):
        detail = (inspected.stderr or inspected.stdout).strip() or f"rc={inspected.returncode}"
        errors.append(f"docker {kind} inspect {target} could not confirm removal: {detail}")


def _cleanup_sshd_container(
    tag: str,
    image: str,
    *,
    remove_container: bool = True,
    remove_image: bool = True,
) -> list[str]:
    errors: list[str] = []
    if remove_container:
        _run_sshd_cleanup_cmd(["docker", "rm", "-f", tag], errors)
    if remove_image:
        _run_sshd_cleanup_cmd(["docker", "rmi", "-f", image], errors)
    if remove_container:
        _verify_sshd_resource_removed("container", tag, errors)
    if remove_image:
        _verify_sshd_resource_removed("image", image, errors)
    return errors


def _make_password_setter(tmp_path, monkeypatch):
    import contextlib
    import secrets
    import shutil
    import sys
    import tempfile
    from pathlib import Path

    from dreamference.node.fleet_askpass import FleetAskpass

    prompt_counter = [0]

    class _CountingAskpass(FleetAskpass):
        def answer_for(self, host: str) -> str | None:
            secret = super().answer_for(host)
            if secret is not None:
                prompt_counter[0] += 1
            return secret

    client_admin = tmp_path / "client-ragon-admin"
    client_admin.write_text(
        f'#!/bin/sh\nPYTHONPATH="{REPO_ROOT}" '
        f'exec "{sys.executable}" -c "from dreamference.cli import main; raise SystemExit(main())" "$@"\n'
    )
    client_admin.chmod(0o755)
    ask_root = Path(tempfile.mkdtemp(prefix="ragon-ask-"))
    active_askpass: list[FleetAskpass] = []

    def set_password(secret: str | None) -> None:
        while active_askpass:
            active_askpass.pop().stop()
        for key in (
            "SSH_ASKPASS",
            "SSH_ASKPASS_REQUIRE",
            "RAGON_ASKPASS_SOCKET",
            "RAGON_ASKPASS_HOST",
            "DISPLAY",
        ):
            monkeypatch.delenv(key, raising=False)
        if secret is None:
            return
        run_dir = ask_root / secrets.token_hex(4)
        run_dir.mkdir(mode=0o700)
        askpass = _CountingAskpass(run_dir, {"127.0.0.1": secret})
        askpass.start(str(client_admin))
        active_askpass.append(askpass)
        for key, value in askpass.environment("127.0.0.1").items():
            monkeypatch.setenv(key, value)

    def cleanup() -> None:
        set_password(None)
        with contextlib.suppress(OSError):
            shutil.rmtree(ask_root, ignore_errors=True)

    return set_password, lambda: prompt_counter[0], cleanup


def _configure_local_sshd_docker_env(owned_root: Path, monkeypatch) -> None:
    import conftest

    docker_host = os.environ.get("DOCKER_HOST", "").strip()
    if docker_host and (
        not docker_host.startswith("unix:///")
        or Path(docker_host.removeprefix("unix://")).resolve()
        not in conftest._local_unix_docker_sockets()
    ):
        pytest.fail(f"DOCKER_HOST must target the local unix dockerd socket, got {docker_host!r}")
    docker_cfg = owned_root / ".docker"
    docker_cfg.mkdir(parents=True, exist_ok=True)
    monkeypatch.setenv("DOCKER_CONFIG", str(docker_cfg))
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)
    monkeypatch.delenv("DOCKER_TLS_VERIFY", raising=False)
    monkeypatch.delenv("DOCKER_CERT_PATH", raising=False)


def _prepare_sshd_rootfs_and_keys(owned_root: Path, password: str) -> bytes:
    import secrets

    hashed = subprocess.run(
        ["openssl", "passwd", "-6", "-salt", secrets.token_hex(6), "-stdin"],
        input=password + "\n",
        capture_output=True,
        text=True,
        timeout=15,
        check=True,
    ).stdout.strip()
    key_dir = owned_root / "sshd-host"
    key_dir.mkdir()
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key_dir / "host_key")],
        timeout=15,
        check=True,
    )
    return _build_sshd_rootfs(key_dir, hashed)


def _start_leased_sshd_container(
    lease,
    rootfs: bytes,
    ro_args: list[str],
    attempted: dict[str, bool],
) -> None:
    attempted["image"] = True
    subprocess.run(
        ["docker", "import", "--change", f"LABEL {lease.owner_label}", "-", lease.image],
        input=rootfs,
        capture_output=True,
        timeout=DOCKER_TIMEOUT_S,
        check=True,
    )
    attempted["container"] = True
    subprocess.run(
        [
            "docker",
            "run",
            "-d",
            "--pull",
            "never",
            "--network",
            "none",
            "--label",
            lease.owner_label,
            "--name",
            lease.container,
            "--hostname",
            CONTAINER_HOST,
            "--security-opt",
            "no-new-privileges",
            "--pids-limit",
            "64",
            "--memory",
            "256m",
            "--memory-swap",
            "256m",
            *ro_args,
            lease.image,
            "/usr/sbin/sshd",
            "-D",
            "-e",
            "-f",
            "/etc/ssh/sshd_config",
        ],
        capture_output=True,
        text=True,
        timeout=DOCKER_TIMEOUT_S,
        check=True,
    )


def _report_sshd_cleanup_errors(
    cleanup_errors: list[str], active_error: BaseException | None
) -> None:
    if not cleanup_errors:
        return
    summary = "; ".join(cleanup_errors)
    if active_error is not None:
        active_error.add_note(f"sshd container cleanup failed: {summary}")
    else:
        pytest.fail(summary)


@pytest.fixture
def real_sshd_container(request, tmp_path, monkeypatch):
    import secrets

    import conftest

    _enforce_sshd_container_gate()
    NodePairing.forget_resolved()
    owned_root = tmp_path.resolve()
    _configure_local_sshd_docker_env(owned_root, monkeypatch)
    ssh_config = _isolate_ssh_client(owned_root, monkeypatch)
    ssh_wrapper = (ssh_config.parent / "bin" / "ssh").resolve()
    tag = f"ragon-sshd-test-{secrets.token_hex(8)}"
    password = f"ragon-synth-{secrets.token_hex(12)}"
    rootfs = _prepare_sshd_rootfs_and_keys(owned_root, password)
    set_password, askpass_count, cleanup_password = _make_password_setter(owned_root, monkeypatch)
    ro_args = _sshd_ro_mounts()
    relay = _LoopbackSshdRelay(tag)
    lease = conftest.SshdFixtureLease.create(
        run_id=tag,
        ssh_endpoint=(CONTAINER_USER, relay.port, ssh_config, ssh_wrapper),
        owned_roots=(owned_root, Path.home().resolve()),
        allowed_ro_mounts=tuple(ro_args[1::2]),
        owner_token=secrets.token_hex(16),
    )
    attempted = {"image": False, "container": False}
    cleanup_errors: list[str] = []
    active_error: BaseException | None = None
    with conftest.register_sshd_fixture(request, lease):
        try:
            with contextlib.ExitStack() as teardown:
                teardown.callback(NodePairing.forget_resolved)
                teardown.callback(
                    lambda: cleanup_errors.extend(
                        _cleanup_sshd_container(
                            lease.container,
                            lease.image,
                            remove_container=attempted["container"],
                            remove_image=attempted["image"],
                        )
                    )
                )
                teardown.callback(cleanup_password)
                teardown.callback(relay.close)
                _start_leased_sshd_container(lease, rootfs, ro_args, attempted)
                relay.start()
                _wait_for_ssh_banner(relay.port, lease.container)
                yield {
                    "container": lease.container,
                    "port": relay.port,
                    "password": password,
                    "set_password": set_password,
                    "askpass_count": askpass_count,
                    "ssh_config": ssh_config,
                }
        except BaseException as exc:
            active_error = exc
            raise
        finally:
            _report_sshd_cleanup_errors(cleanup_errors, active_error)


def _run_node_add_cli(*extra: str) -> int:
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController.run_cli(["node", "add", *extra])
    return int(exited.value.code or 0)


def _assert_container_artifact_absent(
    container: str, path: str, *, allow_empty: bool = False
) -> None:
    probe = subprocess.run(
        [
            "docker",
            "exec",
            container,
            "sh",
            "-ceu",
            'kill -0 "$(cat /run/sshd/sshd.pid)" && '
            'if [ ! -e "$1" ]; then echo "ARTIFACT_STATE:absent"; '
            'elif [ ! -s "$1" ]; then echo "ARTIFACT_STATE:empty"; '
            'else echo "ARTIFACT_STATE:present"; fi',
            "sh",
            path,
        ],
        capture_output=True,
        text=True,
        timeout=DOCKER_TIMEOUT_S,
        check=False,
    )
    assert probe.returncode == 0, (
        f"healthy container acknowledgement failed for {path} in {container}: "
        f"rc={probe.returncode} stderr={probe.stderr!r}"
    )
    allowed = (
        ("ARTIFACT_STATE:absent", "ARTIFACT_STATE:empty")
        if allow_empty
        else ("ARTIFACT_STATE:absent",)
    )
    observed = probe.stdout.strip()
    assert observed in allowed, f"expected {path} in {allowed}, observed {observed!r}"


def _container_failed_password_count(container: str) -> int:
    logs = subprocess.run(
        ["docker", "logs", container],
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    assert logs.returncode == 0, f"could not read sshd logs for {container}: {logs.stderr!r}"
    combined = f"{logs.stdout}\n{logs.stderr}"
    return sum(
        1 for line in combined.splitlines() if f"Failed password for {CONTAINER_USER}" in line
    )


def _assert_paired_key_refuses_shell(record: dict, container: str) -> None:
    from dreamference.node.node_serve import REFUSAL

    # Asking sshd for an interactive/login shell (no remote command) runs serve-job instead and is refused.
    shell = subprocess.run(
        ["ssh", *NodePairing.ssh_options(record), f"{CONTAINER_USER}@127.0.0.1"],
        input="echo SHELL_OPEN\n",
        capture_output=True,
        text=True,
        timeout=SSH_TIMEOUT_S,
    )
    assert shell.returncode != SSH_TRANSPORT_EXIT, (
        f"ssh transport or authentication failed on interactive shell probe: {shell.stderr!r}"
    )
    assert shell.returncode == 2 and "SHELL_OPEN" not in shell.stdout and REFUSAL in shell.stderr, (
        f"paired key granted an interactive shell instead of serve-job refusal: "
        f"rc={shell.returncode} stdout={shell.stdout!r} stderr={shell.stderr!r}"
    )

    # Asking sshd to run a shell command with the paired key is also intercepted by serve-job and refused.
    escaped = f"/home/{CONTAINER_USER}/escaped"
    command = NodePairing.run(record, f"echo SHELL_COMMAND && touch {escaped}")
    assert command.returncode != SSH_TRANSPORT_EXIT, (
        f"ssh transport or authentication failed on command refusal probe: {command.stderr!r}"
    )
    assert (
        command.returncode == 2
        and "SHELL_COMMAND" not in command.stdout
        and REFUSAL in command.stderr
    ), (
        f"paired key executed remote command instead of serve-job refusal: "
        f"rc={command.returncode} stdout={command.stdout!r} stderr={command.stderr!r}"
    )
    _assert_container_artifact_absent(container, escaped)


def _assert_paired_key_runs_only_serve_job(record: dict, container: str) -> None:
    info = NodePairing.run(record, "info")
    assert info.returncode != SSH_TRANSPORT_EXIT, (
        f"ssh transport or authentication failed on serve-job info probe: {info.stderr!r}"
    )
    try:
        payload = json.loads(info.stdout) if info.returncode == 0 else {}
    except ValueError:
        payload = {}
    assert info.returncode == 0 and isinstance(payload, dict) and payload.get("node") == NODE, (
        f"paired key did not run serve-job info: "
        f"rc={info.returncode} stdout={info.stdout!r} stderr={info.stderr!r}"
    )
    _assert_paired_key_refuses_shell(record, container)


def test_sshd_container_is_explicit_opt_in_before_probing_docker(monkeypatch):
    monkeypatch.delenv(SSHD_CONTAINER_ENV, raising=False)
    monkeypatch.delenv(REQUIRE_SSHD_CONTAINER_ENV, raising=False)
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda *a, **kw: pytest.fail(f"unexpected subprocess probe without opt-in: {a!r}"),
    )
    required, reason = _sshd_container_gate()
    assert required is False
    assert reason == f"set {SSHD_CONTAINER_ENV}=1 to run the throwaway sshd container"

    monkeypatch.setenv(SSHD_CONTAINER_ENV, "0")
    required_zero, reason_zero = _sshd_container_gate()
    assert required_zero is False and reason_zero == f"{SSHD_CONTAINER_ENV}=0"

    monkeypatch.setenv(REQUIRE_SSHD_CONTAINER_ENV, "1")
    with pytest.raises(pytest.fail.Exception, match="conflicts with"):
        _enforce_sshd_container_gate()


def test_sshd_container_required_mode_treats_missing_prerequisites_as_failures(monkeypatch):
    monkeypatch.setenv(SSHD_CONTAINER_ENV, "1")
    monkeypatch.setenv(REQUIRE_SSHD_CONTAINER_ENV, "1")
    # The programs count as present on every host: only the daemon answer is under test.
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr("shutil.which", lambda tool, *a, **kw: f"/usr/bin/{tool}")
    monkeypatch.setattr("pathlib.Path.is_file", lambda self: True)
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda *a, **kw: subprocess.CompletedProcess(a[0], 1, "", "daemon down"),
    )
    with pytest.raises(pytest.fail.Exception, match="docker daemon is not reachable"):
        _enforce_sshd_container_gate()


class _FakeSshdNode:
    def __init__(self, marks: frozenset[str]) -> None:
        self._marks = marks

    def get_closest_marker(self, name: str):
        return True if name in self._marks else None


class _FakeSshdRequest:
    def __init__(self, config, *marks: str) -> None:
        self.config = config
        self.node = _FakeSshdNode(frozenset(marks))


def test_conftest_loopback_ssh_and_throwaway_sshd_guards_validate_real_targets(request):
    import conftest

    assert conftest._is_loopback_ssh(["ssh", "-G", "peer-spark"]) is True
    assert (
        conftest._is_loopback_ssh(
            ["ssh", "-F", "/tmp/ssh_config", "-p", "2222", "peer@127.0.0.1", "info"]
        )
        is True
    )
    assert (
        conftest._is_loopback_ssh(["ssh", "remote.example.org", "echo", "peer@127.0.0.1"]) is False
    )
    assert conftest._is_loopback_ssh(["ssh", "remote.example.org", "-G"]) is False
    assert (
        conftest._is_loopback_ssh(["ssh", "-J", "peer@127.0.0.1", "peer@remote.example.org"])
        is False
    )
    assert (
        conftest._is_loopback_ssh(
            ["ssh", "-o", "Hostname=remote.example.org", "peer@127.0.0.1", "info"]
        )
        is False
    )
    assert (
        conftest._is_loopback_ssh(["ssh", "-o", "ProxyCommand=sh -c id", "peer@127.0.0.1", "info"])
        is False
    )

    # Without an active registered SshdFixtureLease, marked tests get neither Docker nor live SSH.
    req = _FakeSshdRequest(request.config, "sshd_container", "loopback_ssh")
    tag = "ragon-sshd-test-01234567"
    assert conftest._throwaway_sshd(req, ["docker", "import", "-", f"{tag}:latest"]) is False
    assert conftest._throwaway_sshd(req, ["docker", "rm", "-f", tag]) is False


def _build_sshd_guard_docker_cases(
    run_id: str,
    owner_label: str,
    ro_mount: str,
) -> tuple[tuple[list[str], ...], tuple[list[str], ...]]:
    image = f"{run_id}:latest"
    other = "ragon-sshd-test-89abcdef"
    wrong_label = "com.dreamference.sshd-test.owner=" + ("f" * 32)
    valid_run = [
        "docker",
        "run",
        "-d",
        "--pull",
        "never",
        "--network",
        "none",
        "--label",
        owner_label,
        "--name",
        run_id,
        "-v",
        ro_mount,
        image,
        "/usr/sbin/sshd",
    ]
    allowed = (
        ["docker", "import", "--change", f"LABEL {owner_label}", "-", image],
        valid_run,
        ["docker", "exec", "-i", run_id, "true"],
        ["docker", "logs", run_id],
        ["docker", "rm", "-f", run_id],
        ["docker", "rmi", "-f", image],
    )
    denied = (
        ["docker", "import", "-", image],
        ["docker", "import", "--change", f"LABEL {wrong_label}", "-", image],
        ["docker", "import", "--change", f"LABEL {owner_label}", "-", f"{other}:latest"],
        [w for w in valid_run if w not in ("--pull", "never")],
        [wrong_label if w == owner_label else w for w in valid_run],
        [other if w == run_id else f"{other}:latest" if w == image else w for w in valid_run],
        ["bridge" if w == "none" else w for w in valid_run],
        ["/etc:/etc:ro" if w == ro_mount else w for w in valid_run],
        ["/tmp:/tmp:rw" if w == ro_mount else w for w in valid_run],
        ["docker", "exec", other, "true"],
        ["docker", "exec", "other-container", "echo", run_id],
        ["docker", "rm", "-f", other],
        ["docker", "rm", "-f", run_id, "other-container"],
        ["docker", "rmi", "-f", f"{other}:latest"],
        ["docker", "rmi", "-f", image, "other:latest"],
    )
    return allowed, denied


@pytest.mark.skipif(os.name != "posix", reason="sshd container lease binds POSIX paths and dockerd")
def test_sshd_fixture_lease_binds_live_ssh_and_docker_allowances(request, tmp_path, monkeypatch):
    import conftest

    monkeypatch.setenv(SSHD_CONTAINER_ENV, "1")
    owned_root = tmp_path.resolve()
    docker_cfg = owned_root / ".docker"
    docker_cfg.mkdir()
    monkeypatch.setenv("DOCKER_CONFIG", str(docker_cfg))
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)
    monkeypatch.delenv("DOCKER_TLS_VERIFY", raising=False)
    monkeypatch.delenv("DOCKER_CERT_PATH", raising=False)
    ssh_config = _isolate_ssh_client(owned_root, monkeypatch)
    ssh_wrapper = (ssh_config.parent / "bin" / "ssh").resolve()

    lease_cls = getattr(conftest, "SshdFixtureLease", None)
    register_fn = getattr(conftest, "register_sshd_fixture", None)
    ssh_guard = getattr(conftest, "_allowed_loopback_ssh", None)
    check_daemon = getattr(conftest, "_check_sshd_docker_daemon", None)
    assert (
        lease_cls is not None
        and register_fn is not None
        and ssh_guard is not None
        and check_daemon is not None
    )

    run_id = "ragon-sshd-test-01234567"
    owner_token = "b" * 32
    ro_mount = "/usr:/usr:ro"
    port = 42222
    lease = lease_cls.create(
        run_id=run_id,
        ssh_endpoint=(CONTAINER_USER, port, ssh_config, ssh_wrapper),
        owned_roots=(owned_root, Path.home().resolve()),
        allowed_ro_mounts=(ro_mount,),
        owner_token=owner_token,
    )
    req = _FakeSshdRequest(request.config, "sshd_container", "loopback_ssh")
    allowed_docker, denied_docker = _build_sshd_guard_docker_cases(
        run_id, lease.owner_label, ro_mount
    )

    # Before lease registration, live SSH on an sshd_container test is denied.
    assert not ssh_guard(req, ["ssh", "-p", str(port), f"{CONTAINER_USER}@127.0.0.1", "info"])

    ctl_sock = owned_root / "cm-sock"
    with register_fn(req, lease):
        for cmd in allowed_docker:
            assert conftest._throwaway_sshd(req, cmd), f"expected docker allowed: {cmd!r}"
        for bad_cmd in denied_docker:
            assert not conftest._throwaway_sshd(req, bad_cmd), (
                f"expected docker denied: {bad_cmd!r}"
            )
        assert ssh_guard(req, ["ssh", "-G", CONTAINER_HOST])
        assert ssh_guard(req, ["ssh", "-p", str(port), f"{CONTAINER_USER}@127.0.0.1", "info"])
        assert ssh_guard(
            req,
            ["ssh", "-F", "none", "-p", str(port), f"{CONTAINER_USER}@127.0.0.1", "info"],
        )
        assert ssh_guard(
            req,
            ["ssh", "-o", f"ControlPath={ctl_sock}", "-O", "exit", f"{CONTAINER_USER}@127.0.0.1"],
        )
        # Wrong port (default 22 or another port), wrong user, other -F, bypassed wrapper, agent.
        for bad_ssh in (
            ["ssh", f"{CONTAINER_USER}@127.0.0.1", "info"],
            ["ssh", "-p", "22", f"{CONTAINER_USER}@127.0.0.1", "info"],
            ["ssh", "-p", str(port + 1), f"{CONTAINER_USER}@127.0.0.1", "info"],
            ["ssh", "-p", str(port), "root@127.0.0.1", "info"],
            ["ssh", "-F", "/tmp/other_config", "-p", str(port), f"{CONTAINER_USER}@127.0.0.1"],
            ["ssh", "-O", "check", f"{CONTAINER_USER}@127.0.0.1"],
        ):
            assert not ssh_guard(req, bad_ssh), f"expected ssh denied: {bad_ssh!r}"
        assert not ssh_guard(
            req,
            ["ssh", "-p", str(port), f"{CONTAINER_USER}@127.0.0.1", "info"],
            {"PATH": "/usr/bin:/bin"},
        )
        assert not ssh_guard(
            req,
            ["ssh", "-p", str(port), f"{CONTAINER_USER}@127.0.0.1", "info"],
            {**os.environ, "SSH_AUTH_SOCK": "/tmp/agent.sock"},
        )
        with pytest.raises(AssertionError, match="local docker daemon"):
            check_daemon(req, "docker", allowed_docker[4], {"DOCKER_HOST": "tcp://127.0.0.1:2375"})

    assert not ssh_guard(req, ["ssh", "-p", str(port), f"{CONTAINER_USER}@127.0.0.1", "info"])


def test_sshd_container_cleanup_verifies_removal_even_after_partial_startup(monkeypatch):
    calls: list[list[str]] = []

    def fake_absent_run(argv, **_kwargs):
        words = [str(w) for w in argv]
        calls.append(words)
        is_inspect = words[1:3] in (["container", "inspect"], ["image", "inspect"])
        rc = 1 if is_inspect else 0
        err = "Error response from daemon: No such object" if is_inspect else ""
        return subprocess.CompletedProcess(words, rc, "", err)

    monkeypatch.setattr(subprocess, "run", fake_absent_run)
    tag = "ragon-sshd-test-01234567"
    image = f"{tag}:latest"
    assert _cleanup_sshd_container(tag, image) == []
    assert calls == [
        ["docker", "rm", "-f", tag],
        ["docker", "rmi", "-f", image],
        ["docker", "container", "inspect", tag],
        ["docker", "image", "inspect", image],
    ]

    # Object still present -> reported as still existing.
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda argv, **_kw: subprocess.CompletedProcess(argv, 0, "still-here", ""),
    )
    still_there = _cleanup_sshd_container(tag, image)
    assert len(still_there) == 2 and "container" in still_there[0] and "image" in still_there[1]

    # Failed docker inspect (daemon unreachable or empty stderr) is treated as unknown, not removed.
    for bad_stderr in ("Cannot connect to the Docker daemon", ""):
        monkeypatch.setattr(
            subprocess,
            "run",
            lambda argv, err=bad_stderr, **_kw: subprocess.CompletedProcess(
                argv,
                1 if argv[1:3] in (["container", "inspect"], ["image", "inspect"]) else 0,
                "",
                err if argv[1:3] in (["container", "inspect"], ["image", "inspect"]) else "",
            ),
        )
        unknown_errors = _cleanup_sshd_container(tag, image)
        assert len(unknown_errors) == 2, f"expected 2 unknown-removal errors for {bad_stderr!r}"


def test_sshd_cleanup_still_removes_image_when_container_remove_raises(monkeypatch):
    seen: list[list[str]] = []

    def rm_raises_then_continues(argv, **_kwargs):
        words = [str(w) for w in argv]
        seen.append(words)
        if words[:3] == ["docker", "rm", "-f"]:
            raise RuntimeError("rm exploded")
        is_inspect = words[1:3] in (["container", "inspect"], ["image", "inspect"])
        return subprocess.CompletedProcess(
            words, 1 if is_inspect else 0, "", "No such object" if is_inspect else ""
        )

    monkeypatch.setattr(subprocess, "run", rm_raises_then_continues)
    tag = "ragon-sshd-test-01234567"
    image = f"{tag}:latest"
    errors = _cleanup_sshd_container(tag, image)
    assert any("rm exploded" in err for err in errors)
    assert ["docker", "rmi", "-f", image] in seen
    assert ["docker", "image", "inspect", image] in seen


@pytest.mark.skipif(os.name != "posix", reason="real_sshd_container teardown requires POSIX")
def test_real_sshd_container_teardown_removes_resources_when_earlier_step_raises(
    request, tmp_path, monkeypatch
):
    fixture_docker_calls: list[list[str]] = []

    def fake_fixture_docker(argv, **_kwargs):
        words = [str(w) for w in argv]
        if Path(words[0]).name == "docker":
            fixture_docker_calls.append(words)
            if len(words) >= 4 and words[2] == "inspect":
                return subprocess.CompletedProcess(words, 1, "", "No such object")
            return subprocess.CompletedProcess(words, 0, "", "")
        return subprocess.CompletedProcess(words, 0, "$6$salt$hash\n", "")

    class _ExplodingRelay:
        def __init__(self, _container: str) -> None:
            self.port = 43333

        def start(self) -> None:
            return None

        def close(self) -> None:
            raise RuntimeError("relay close exploded")

    monkeypatch.setenv(SSHD_CONTAINER_ENV, "1")
    monkeypatch.setattr(sys.modules[__name__], "_enforce_sshd_container_gate", lambda: None)
    monkeypatch.setattr(sys.modules[__name__], "_build_sshd_rootfs", lambda *_a: b"tar")
    monkeypatch.setattr(sys.modules[__name__], "_wait_for_ssh_banner", lambda *_a: None)
    monkeypatch.setattr(sys.modules[__name__], "_LoopbackSshdRelay", _ExplodingRelay)
    monkeypatch.setattr(
        sys.modules[__name__],
        "_make_password_setter",
        lambda *_a: (
            lambda _s: None,
            lambda: 0,
            lambda: (_ for _ in ()).throw(RuntimeError("askpass cleanup exploded")),
        ),
    )
    monkeypatch.setattr(subprocess, "run", fake_fixture_docker)

    fake_req = _FakeSshdRequest(request.config, "sshd_container", "loopback_ssh")
    fn = (
        getattr(real_sshd_container, "__wrapped__", None)
        or getattr(real_sshd_container, "_get_wrapped_function", lambda: real_sshd_container)()
    )
    params = inspect.signature(fn).parameters
    gen = fn(fake_req, tmp_path, monkeypatch) if "request" in params else fn(tmp_path, monkeypatch)
    info = next(gen)
    with pytest.raises(RuntimeError):
        next(gen)
    assert ["docker", "rm", "-f", info["container"]] in fixture_docker_calls
    assert ["docker", "rmi", "-f", f"{info['container']}:latest"] in fixture_docker_calls


@pytest.mark.skipif(os.name != "posix", reason="sshd container ro mounts target POSIX paths")
def test_sshd_ro_mounts_includes_symlinked_interpreter_prefixes(tmp_path, monkeypatch):
    import conftest

    real_runtime = (tmp_path / "runtimes" / "cpython-3.11.18").resolve()
    (real_runtime / "bin").mkdir(parents=True)
    real_python = real_runtime / "bin" / "python3.11"
    real_python.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    real_python.chmod(0o755)
    minor_alias = real_runtime.parent / "cpython-3.11"
    minor_alias.symlink_to(real_runtime)

    venv_dir = (tmp_path / "uv-venv").resolve()
    (venv_dir / "bin").mkdir(parents=True)
    (venv_dir / "bin" / "python").symlink_to(minor_alias / "bin" / "python3.11")
    (venv_dir / "bin" / "python3").symlink_to("python")
    (venv_dir / "pyvenv.cfg").write_text(f"home = {minor_alias / 'bin'}\n", encoding="utf-8")

    monkeypatch.setattr(sys, "executable", str(venv_dir / "bin" / "python3"))
    monkeypatch.setattr(sys, "prefix", str(venv_dir))
    monkeypatch.setattr(sys, "base_prefix", str(real_runtime))

    specs = set(_sshd_ro_mounts()[1::2])
    assert f"{venv_dir}:{venv_dir}:ro" in specs
    assert f"{minor_alias}:{minor_alias}:ro" in specs
    assert f"{real_runtime}:{real_runtime}:ro" in specs
    assert all(conftest._validate_sshd_ro_mount_spec(spec) for spec in specs)

    copies_venv = (tmp_path / "copies-venv").resolve()
    (copies_venv / "bin").mkdir(parents=True)
    copied_python = copies_venv / "bin" / "python3"
    copied_python.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    copied_python.chmod(0o755)
    (copies_venv / "pyvenv.cfg").write_text(f"home = {minor_alias / 'bin'}\n", encoding="utf-8")

    monkeypatch.setattr(sys, "executable", str(copied_python))
    monkeypatch.setattr(sys, "prefix", str(copies_venv))
    copies_specs = set(_sshd_ro_mounts()[1::2])
    assert f"{copies_venv}:{copies_venv}:ro" in copies_specs
    assert f"{minor_alias}:{minor_alias}:ro" in copies_specs


def test_release_build_workflow_requires_sshd_container_tests():
    import yaml

    workflow = yaml.safe_load(
        (REPO_ROOT / ".github" / "workflows" / "release-build.yml").read_text(encoding="utf-8")
    )
    steps = workflow["jobs"]["test"]["steps"]
    assert any("openssh-server" in step.get("run", "") for step in steps)
    test_step = next(step for step in steps if step.get("name") == "Test")
    env = test_step.get("env", {})
    assert env.get(SSHD_CONTAINER_ENV) == "1"
    assert env.get(REQUIRE_SSHD_CONTAINER_ENV) == "1"


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_node_add_against_real_sshd_container_pairs_and_refuses_a_shell(
    real_sshd_container, monkeypatch
):
    import os

    container = real_sshd_container["container"]
    port = real_sshd_container["port"]
    assert os.environ.get("SSH_AUTH_SOCK") is None
    ssh_cfg = subprocess.run(
        ["ssh", "-G", CONTAINER_HOST],
        capture_output=True,
        text=True,
        timeout=SSH_TIMEOUT_S,
        check=True,
    ).stdout.lower()
    assert "identityagent none" in ssh_cfg
    assert "globalknownhostsfile /dev/null" in ssh_cfg
    networks = json.loads(
        subprocess.run(
            ["docker", "inspect", "-f", "{{json .NetworkSettings.Networks}}", container],
            capture_output=True,
            text=True,
            timeout=15,
            check=True,
        ).stdout
    )
    assert set(networks) == {"none"} and not networks["none"].get("IPAddress")

    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, **_kw: [
                {"node": NODE, "name": CONTAINER_HOST, "address": "127.0.0.1"},
            ]
        ),
    )
    real_sshd_container["set_password"](real_sshd_container["password"])
    assert _run_node_add_cli(CONTAINER_HOST, "--user", CONTAINER_USER, "--ssh-port", str(port)) == 0
    # Remove the password helper completely: every later call must authenticate by the restricted key alone.
    real_sshd_container["set_password"](None)

    paired = NodePairing.paired()
    assert len(paired) == 1 and paired[0]["node"] == NODE
    record = paired[0]
    _assert_paired_key_runs_only_serve_job(record, container)

    assert NodePairing.remove(CONTAINER_HOST) is True
    _assert_container_artifact_absent(
        container, f"/home/{CONTAINER_USER}/.ssh/authorized_keys", allow_empty=True
    )
    unpinned = subprocess.run(
        ["ssh", *NodePairing.ssh_options(record), f"{CONTAINER_USER}@127.0.0.1", "info"],
        capture_output=True,
        text=True,
        timeout=SSH_TIMEOUT_S,
    )
    assert unpinned.returncode == SSH_TRANSPORT_EXIT
    assert "host key verification failed" in unpinned.stderr.lower(), unpinned.stderr
    revoked = subprocess.run(
        [
            "ssh",
            *NodePairing.ssh_options(record, accept_new=True),
            f"{CONTAINER_USER}@127.0.0.1",
            "info",
        ],
        capture_output=True,
        text=True,
        timeout=SSH_TIMEOUT_S,
    )
    assert revoked.returncode == SSH_TRANSPORT_EXIT
    assert "permission denied" in revoked.stderr.lower(), revoked.stderr


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_node_remove_command_against_real_sshd_container_keeps_other_keys_and_pins(
    real_sshd_container, monkeypatch, tmp_path, capsys
):
    """#30: `ragon-admin node remove` takes back its own key line and host pin, and nothing else."""
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.node.cluster_authority import ClusterAuthority

    container = real_sshd_container["container"]
    port = real_sshd_container["port"]
    monkeypatch.setattr(ClusterAuthority, "revoke_node", lambda _node: "")  # no root helper here
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, **_kw: [{"node": NODE, "name": CONTAINER_HOST, "address": "127.0.0.1"}]
        ),
    )
    real_sshd_container["set_password"](real_sshd_container["password"])
    assert _run_node_add_cli(CONTAINER_HOST, "--user", CONTAINER_USER, "--ssh-port", str(port)) == 0
    real_sshd_container["set_password"](None)
    [record] = NodePairing.paired()

    own_identity = tmp_path / "user-key"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "unrelated", "-f", str(own_identity)],
        check=True,
        capture_output=True,
        timeout=SSH_TIMEOUT_S,
    )
    own_public_key = own_identity.with_suffix(".pub")
    own_key = own_public_key.read_text().strip()
    checked = subprocess.run(
        ["ssh-keygen", "-l", "-f", str(own_public_key)],
        capture_output=True,
        text=True,
        timeout=SSH_TIMEOUT_S,
    )
    assert checked.returncode == 0, checked.stderr
    keys = f"/home/{CONTAINER_USER}/.ssh/authorized_keys"
    seeded = _in_container(container, f"cat >> {keys}", own_key + "\n")
    assert seeded.returncode == 0, seeded.stderr
    before = _in_container(container, f"cat {keys}").stdout.splitlines()
    assert len(before) == 2 and before[0].startswith('command="') and before[1] == own_key

    other = tmp_path / "other-host-key"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(other)],
        check=True,
        capture_output=True,
        timeout=SSH_TIMEOUT_S,
    )
    other_pin = "other-host " + " ".join(other.with_suffix(".pub").read_text().split()[:2])
    known = NodePairing.known_hosts()
    known.write_text(known.read_text() + other_pin + "\n")
    alias = NodePairing.host_alias(NODE)
    assert alias in known.read_text()

    capsys.readouterr()
    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController.run_cli(["node", "remove", CONTAINER_HOST, "--yes"])
    said = capsys.readouterr()
    assert int(exited.value.code or 0) == 0, said.out + said.err

    assert _in_container(container, f"cat {keys}").stdout == own_key + "\n"
    assert alias not in known.read_text()
    assert other_pin in known.read_text().splitlines()
    assert NodePairing.paired() == []
    assert not NodePairing.record_path(NODE).exists()
    revoked = subprocess.run(
        [
            "ssh",
            *NodePairing.ssh_options(record, accept_new=True),
            f"{CONTAINER_USER}@127.0.0.1",
            "info",
        ],
        capture_output=True,
        text=True,
        timeout=SSH_TIMEOUT_S,
    )
    assert revoked.returncode == SSH_TRANSPORT_EXIT
    assert "permission denied" in revoked.stderr.lower(), revoked.stderr


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_node_add_by_address_against_real_sshd_container_pairs_and_refuses_a_shell(
    real_sshd_container, monkeypatch
):
    container = real_sshd_container["container"]
    port = real_sshd_container["port"]
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, **_kw: []))
    real_sshd_container["set_password"](real_sshd_container["password"])
    assert _run_node_add_cli("127.0.0.1", "--user", CONTAINER_USER, "--ssh-port", str(port)) == 0
    real_sshd_container["set_password"](None)

    paired = NodePairing.paired()
    assert len(paired) == 1 and paired[0]["node"] == NODE
    record = dict(paired[0], address="127.0.0.1", address_fixed=True)
    _assert_paired_key_runs_only_serve_job(record, container)


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_node_add_with_a_wrong_password_against_real_sshd_container_pairs_nothing(
    real_sshd_container, monkeypatch, capsys
):
    container = real_sshd_container["container"]
    port = real_sshd_container["port"]
    askpass_count = real_sshd_container["askpass_count"]
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, **_kw: [
                {"node": NODE, "name": CONTAINER_HOST, "address": "127.0.0.1"},
            ]
        ),
    )
    real_sshd_container["set_password"]("wrong-synthetic-password")
    prompts_before_adv = askpass_count()
    failed_before_adv = _container_failed_password_count(container)
    assert _run_node_add_cli(CONTAINER_HOST, "--user", CONTAINER_USER, "--ssh-port", str(port)) == 1
    adv_io = capsys.readouterr()
    prompts_after_adv = askpass_count()
    failed_after_adv = _container_failed_password_count(container)
    assert prompts_after_adv > prompts_before_adv
    assert failed_after_adv > failed_before_adv
    assert "❌ The node did not authorise the key." in adv_io.out
    assert "permission denied" in adv_io.err.lower()
    assert f"The login as {CONTAINER_USER!r} was refused." in adv_io.err
    assert NodePairing.paired() == []

    # Unadvertised address path (`add_by_login` / `FleetSession`) with a wrong password also pairs nothing.
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, **_kw: []))
    assert _run_node_add_cli("127.0.0.1", "--user", CONTAINER_USER, "--ssh-port", str(port)) == 1
    direct_io = capsys.readouterr()
    assert askpass_count() > prompts_after_adv
    assert _container_failed_password_count(container) > failed_after_adv
    assert f"❌ Could not log in to {CONTAINER_USER}@127.0.0.1." in direct_io.out
    assert f"The login as {CONTAINER_USER!r} was refused." in direct_io.out
    assert NodePairing.paired() == []

    _assert_container_artifact_absent(
        container, f"/home/{CONTAINER_USER}/.ssh/authorized_keys", allow_empty=True
    )


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_paired_key_check_fails_when_forced_command_restriction_is_dropped(
    real_sshd_container, monkeypatch
):
    container = real_sshd_container["container"]
    port = real_sshd_container["port"]
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, **_kw: [
                {"node": NODE, "name": CONTAINER_HOST, "address": "127.0.0.1"},
            ]
        ),
    )
    real_sshd_container["set_password"](real_sshd_container["password"])
    assert _run_node_add_cli(CONTAINER_HOST, "--user", CONTAINER_USER, "--ssh-port", str(port)) == 0
    real_sshd_container["set_password"](None)
    record = NodePairing.paired()[0]

    # Baseline: with the forced-command restriction intact, serve-job info works and shells are refused.
    _assert_paired_key_runs_only_serve_job(record, container)

    # Strip `command="...",` from the paired key line inside the container while keeping the rest of
    # the options and key intact.
    subprocess.run(
        [
            "docker",
            "exec",
            "-u",
            CONTAINER_USER,
            container,
            "sh",
            "-ceu",
            f'sed -E \'s/^command="[^"]*",//\' /home/{CONTAINER_USER}/.ssh/authorized_keys '
            f"> /home/{CONTAINER_USER}/.ssh/authorized_keys.unrestricted && "
            f"mv /home/{CONTAINER_USER}/.ssh/authorized_keys.unrestricted "
            f"/home/{CONTAINER_USER}/.ssh/authorized_keys && "
            f"chmod 600 /home/{CONTAINER_USER}/.ssh/authorized_keys && "
            f"test -s /home/{CONTAINER_USER}/.ssh/authorized_keys && "
            f"! grep -q '^command=' /home/{CONTAINER_USER}/.ssh/authorized_keys",
        ],
        timeout=DOCKER_TIMEOUT_S,
        check=True,
    )

    # Establish that the same paired key still authenticates cleanly over SSH after stripping `command=`.
    authenticated = subprocess.run(
        [
            "ssh",
            *NodePairing.ssh_options(record),
            f"{CONTAINER_USER}@127.0.0.1",
            'printf "AUTH_OK:%s" "$USER"',
        ],
        capture_output=True,
        text=True,
        timeout=SSH_TIMEOUT_S,
    )
    assert authenticated.returncode == 0, authenticated.stderr
    assert authenticated.stdout == f"AUTH_OK:{CONTAINER_USER}"

    with pytest.raises(
        AssertionError, match="paired key granted an interactive shell instead of serve-job refusal"
    ):
        _assert_paired_key_refuses_shell(record, container)
    with pytest.raises(AssertionError, match="paired key did not run serve-job info"):
        _assert_paired_key_runs_only_serve_job(record, container)


# -- `node push` against the real sshd container -------------------------------------------------------

# Stands in for the release download only: the installer it "downloads" notes its arguments, waits
# while the test holds it, and leaves the node id a real install leaves.
PUSH_CURL = """#!/bin/sh
while [ "$1" != -o ]; do shift; done
cat > "$2" <<'INSTALLER'
echo "$*" >> "$HOME/installs"
if [ -e "$HOME/hold" ]; then echo INSTALLER-HELD; sleep 120; fi
echo NODE-ID > "$HOME/.config/dreamference/node-id"
INSTALLER
""".replace("NODE-ID", NODE)
PUSH_TIMEOUT_S = 90
PUSH_INSTALL_ARGUMENTS = "--role node --no-advertise --no-app --no-model"


def _in_container(container: str, script: str, stdin: str = "") -> subprocess.CompletedProcess:
    """Runs a shell script in the container as the account the push logs in to."""
    return subprocess.run(
        [
            "docker",
            "exec",
            "-i",
            "-u",
            CONTAINER_USER,
            "-e",
            f"HOME=/home/{CONTAINER_USER}",
            container,
            "sh",
            "-c",
            script,
        ],
        input=stdin,
        capture_output=True,
        text=True,
        timeout=DOCKER_TIMEOUT_S,
        check=False,
    )


class PushTerminal:
    """`ragon-admin node push` in a process of its own, on a terminal of its own."""

    def __init__(self, port: int, *extra: str) -> None:
        import pty

        self.screen = ""
        self.master, terminal = pty.openpty()
        # The stand-in secondary never answers the certificate request, so a fresh push asks again
        # after RETRY_AFTER_PAIRING_S (100 s of silence, past PUSH_TIMEOUT_S). The asking stays; the
        # waiting does not (its own tests are in tests/test_cluster_upgrade.py).
        code = (
            "from dreamference.node import node_certificate as c; c.RETRY_AFTER_PAIRING_S = (0, 0, 0); "
            "from dreamference.cli import main; raise SystemExit(main())"
        )
        # `setsid --ctty` gives it the controlling terminal ssh reads the password from; it execs,
        # so the process id is the command's.
        self.process = subprocess.Popen(
            [
                "setsid",
                "--ctty",
                # A child inherits ignored SIGINT from a background test worker.
                "env",
                "--default-signal=INT",
                sys.executable,
                "-c",
                code,
                "node",
                "push",
                "127.0.0.1",
                "--user",
                CONTAINER_USER,
                "--ssh-port",
                str(port),
                *extra,
            ],
            stdin=terminal,
            stdout=terminal,
            stderr=terminal,
            env={**os.environ, "PYTHONPATH": str(REPO_ROOT)},
        )
        os.close(terminal)

    def _read(self, deadline: float) -> bool:
        import select
        import time

        ready, _, _ = select.select([self.master], [], [], max(0, deadline - time.monotonic()))
        assert ready, f"node push said nothing more within {PUSH_TIMEOUT_S} s: {self.screen!r}"
        try:
            data = os.read(self.master, 65536)
        except OSError:  # EIO: the last process on the terminal is gone.
            return False
        self.screen += data.decode(errors="replace")
        return bool(data)

    def until(self, text: str) -> None:
        import time

        deadline = time.monotonic() + PUSH_TIMEOUT_S
        while text not in self.screen:
            assert self._read(deadline), f"node push ended before {text!r}: {self.screen!r}"

    def type(self, text: str) -> None:
        os.write(self.master, text.encode())

    def finish(self) -> int:
        import time

        deadline = time.monotonic() + PUSH_TIMEOUT_S
        while self._read(deadline):
            pass
        return self.process.wait(timeout=PUSH_TIMEOUT_S)

    def close(self) -> None:
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=10)
        os.close(self.master)


@pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="reads /proc and uses setsid --ctty"
)
def test_the_push_terminal_can_be_interrupted_when_the_tests_ignore_sigint(monkeypatch, tmp_path):
    """A run started in the background ignores SIGINT; the push it starts must still receive it."""
    command = tmp_path / "python"
    command.write_text("#!/bin/sh\nexec grep '^SigIgn:' /proc/self/status\n")
    command.chmod(0o755)
    monkeypatch.setattr(sys, "executable", str(command))
    before = signal.signal(signal.SIGINT, signal.SIG_IGN)
    try:
        terminal = PushTerminal(1)
    finally:
        signal.signal(signal.SIGINT, before)
    try:
        assert terminal.finish() == 0, terminal.screen
    finally:
        terminal.close()
    [(name, mask)] = [line.split() for line in terminal.screen.splitlines()]
    assert name == "SigIgn:"
    assert not int(mask, 16) & 1 << (signal.SIGINT - 1), "the push ignores SIGINT"


@pytest.fixture
def push_primary(real_sshd_container, tmp_path):
    """This machine as a configured primary that trusts the container's host key, with the switch on."""
    import contextlib

    from dreamference.node.node_settings import NodeSettings

    container, port = real_sshd_container["container"], real_sshd_container["port"]
    config = Path.home() / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[features]\nnode_pairing_v2 = true\n")
    NodeIdentity.path().parent.mkdir(parents=True, exist_ok=True)
    NodeIdentity.path().write_text(PUSH_PRIMARY + "\n")
    NodeSettings.set_self_primary()
    host_key = (tmp_path / "sshd-host" / "host_key.pub").read_text()
    known = Path.home() / ".ssh" / "known_hosts"
    known.parent.mkdir(parents=True, exist_ok=True)
    known.write_text(f"[127.0.0.1]:{port} {host_key}")
    prepared = _in_container(
        container,
        'mkdir -p "$HOME/test-bin" && cat > "$HOME/test-bin/curl" && '
        'chmod 755 "$HOME/test-bin/curl" && rm "$HOME/.config/dreamference/node-id"',
        PUSH_CURL,
    )
    assert prepared.returncode == 0, prepared.stderr
    terminals: list[PushTerminal] = []

    def push(*extra: str, password: str | None = None) -> PushTerminal:
        terminal = PushTerminal(port, *extra)
        terminals.append(terminal)
        if password is not None:
            terminal.until("password:")
            terminal.type(password + "\n")
        return terminal

    yield push
    for terminal in terminals:
        with contextlib.suppress(OSError):
            terminal.close()


def _sshd_accepted(container: str, method: str) -> int:
    logs = subprocess.run(
        ["docker", "logs", container], capture_output=True, text=True, timeout=15, check=True
    )
    return f"{logs.stdout}{logs.stderr}".count(f"Accepted {method} for {CONTAINER_USER}")


def _assert_pushed_and_locked(container: str) -> dict:
    [record] = NodePairing.paired()
    assert record["node"] == NODE and record["paired_by_push"] is True
    assert record["address"] == "127.0.0.1" and record["user"] == CONTAINER_USER
    _assert_paired_key_runs_only_serve_job(record, container)
    return record


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_node_push_with_a_one_time_password_is_interrupted_and_retried_on_a_real_sshd(
    real_sshd_container, push_primary
):
    import signal
    import time

    container, password = real_sshd_container["container"], real_sshd_container["password"]
    assert _in_container(container, 'touch "$HOME/hold"').returncode == 0
    screens = []

    # Interrupted twice while the installer runs: by Ctrl-C on the terminal, which ssh passes on to
    # the secondary, and by a signal to the command itself.
    for number, interrupt in enumerate(("ctrl-c", "signal"), start=1):
        run = push_primary(password=password)
        run.until("INSTALLER-HELD")
        arguments = [
            path.read_bytes()
            for path in Path("/proc").glob("[0-9]*/cmdline")
            if path.exists() and os.access(path, os.R_OK)
        ]
        assert any(b"BatchMode=yes" in line for line in arguments), "the session's ssh is running"
        assert not any(password.encode() in line for line in arguments)
        if interrupt == "ctrl-c":
            run.type("\x03")
        else:
            run.process.send_signal(signal.SIGINT)
        assert run.finish() == 1, run.screen
        screens.append(run.screen)
        expected = "Node installation failed" if interrupt == "ctrl-c" else "To resume it: "
        assert expected in run.screen
        assert NodePairing.paired() == []
        _assert_container_artifact_absent(
            container, f"/home/{CONTAINER_USER}/.ssh/authorized_keys", allow_empty=True
        )
        assert _sshd_accepted(container, "password") == number, "one login for each password"
        # The installer the interruption left behind has gone, so the next run is not locked out.
        lock = f"/home/{CONTAINER_USER}/.local/state/dreamference/node-push.lock"
        deadline = time.monotonic() + 15
        while _in_container(container, f"flock -n {lock} true").returncode:
            assert time.monotonic() < deadline, "the interrupted install still holds its lock"
            time.sleep(0.1)

    assert _in_container(container, 'rm "$HOME/hold"').returncode == 0
    run = push_primary(password=password)
    assert run.finish() == 0, run.screen
    screens.append(run.screen)
    assert _sshd_accepted(container, "password") == 3
    installs = _in_container(container, 'cat "$HOME/installs"').stdout.splitlines()
    assert installs == [PUSH_INSTALL_ARGUMENTS] * 3
    _assert_pushed_and_locked(container)

    # From here on the locked key alone is used: the same push asks for nothing and installs nothing.
    run = push_primary()
    assert run.finish() == 0, run.screen
    screens.append(run.screen)
    assert "already paired through the locked key" in run.screen
    assert "password:" not in run.screen
    assert _sshd_accepted(container, "password") == 3
    assert _in_container(container, 'wc -l < "$HOME/installs"').stdout.strip() == "3"

    # The password was used and kept nowhere: not on the screen, on the primary or on the secondary.
    assert not any(password in screen for screen in screens)
    kept = [path for path in Path.home().rglob("*") if path.is_file() and not path.is_symlink()]
    assert NodePairing.record_path(NODE) in kept
    assert not [path for path in kept if password.encode() in path.read_bytes()]
    found = _in_container(container, 'grep -rlFf - "$HOME" /tmp', password + "\n")
    assert (found.returncode, found.stdout) == (1, ""), found.stderr


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_node_push_with_an_existing_key_on_a_real_sshd_leaves_only_the_locked_key_added(
    real_sshd_container, push_primary, tmp_path
):
    container = real_sshd_container["container"]
    identity = tmp_path / "existing-key"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "existing", "-f", str(identity)],
        timeout=15,
        check=True,
    )
    public_key = identity.with_suffix(".pub").read_text()
    # A key the node does not know is refused: no password is asked for in its place.
    run = push_primary("--identity", str(identity))
    assert run.finish() != 0, run.screen
    assert "password:" not in run.screen and "Paired with" not in run.screen
    assert _sshd_accepted(container, "publickey") == 0
    assert _in_container(container, 'test ! -e "$HOME/.ssh/authorized_keys"').returncode == 0
    assert not list(NodePairing.nodes_dir().glob("*.json"))

    enrolled = _in_container(
        container,
        'umask 077; mkdir -p "$HOME/.ssh" && cat > "$HOME/.ssh/authorized_keys"',
        public_key,
    )
    assert enrolled.returncode == 0, enrolled.stderr

    run = push_primary("--identity", str(identity))
    assert run.finish() == 0, run.screen
    assert "password:" not in run.screen and _sshd_accepted(container, "password") == 0
    record = _assert_pushed_and_locked(container)
    keys = _in_container(container, 'cat "$HOME/.ssh/authorized_keys"').stdout
    owner, locked = keys.splitlines()
    assert owner == public_key.strip()
    assert "node serve-job --key " in locked and "restrict," in locked

    # The owner's key is not needed any more, for the next push or for the node's operations.
    identity.unlink()
    assert (
        _in_container(container, 'sed -i "/ existing$/d" "$HOME/.ssh/authorized_keys"').returncode
        == 0
    )
    _assert_paired_key_runs_only_serve_job(record, container)
    run = push_primary()
    assert run.finish() == 0, run.screen
    assert "already paired through the locked key" in run.screen


FAILED_ANSWERS = {
    "no answer": answer(255, "", "temporarily unavailable"),
    "unreadable": answer(0, "{"),
    "not an object": answer(0, "[1]"),
    "no node id": answer(0, "{}"),
    "another machine": answer(0, json.dumps({"node": "99999999-2222-4333-8444-555555555555"})),
}
ATTEMPTS = ["by name", "over a session"]


@pytest.fixture
def pair_as(advertised, pairing, monkeypatch):
    """Pairs with the node as an account; each `node authorize` there gives a new wipe token."""
    tokens = iter(["first", "second", "third"])

    def give(cls, record, key, identity=None):
        record["wipe_token"] = next(tokens)
        return True

    monkeypatch.setattr(NodePairing, "authorize_on_node", classmethod(give))

    def pair(attempt: str, user: str) -> bool:
        if attempt == "by name":
            return NodePairing.add("spark-1", user=user)
        printed = answer(0, f"{node_pairing.WIPE_TOKEN_PREFIX}{next(tokens)}\n")
        session = Session(answer(0, f"{NODE}\nspark-1\n"), printed)
        session.user = user
        return NodePairing.pair_over_session(session) is not None

    return pair


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.parametrize("user", ["owner", "guest"])
@pytest.mark.parametrize("failure", FAILED_ANSWERS)
def test_a_failed_repeat_pairing_keeps_the_record_with_the_token_its_account_has(
    pair_as, pairing, failure, user, attempt
):
    """#1315: the earlier pairing was deleted, or was left with a token that its account refuses."""
    assert pair_as("by name", "owner")
    old = NodePairing.stored(NODE)
    pairing["info"] = FAILED_ANSWERS[failure]
    assert not pair_as(attempt, user)
    # By name the key may have gone to the machine that answers. A session read the node's id.
    replaced = user == "owner" and (failure, attempt) != ("another machine", "by name")
    assert NodePairing.stored(NODE) == {**old, "wipe_token": "second" if replaced else "first"}


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.parametrize("user", ["owner", "guest"])
@pytest.mark.parametrize("printed", ["whole", "cut off"])
def test_a_token_whose_login_was_cut_off_is_kept_only_when_it_came_whole(
    advertised, pairing, monkeypatch, printed, user, attempt
):
    """#1315: the node had replaced its token before the connection ended with an error."""
    token = f"{node_pairing.WIPE_TOKEN_PREFIX}{'b' * (48 if printed == 'whole' else 7)}"
    said = answer(255, token + ("\n" if printed == "whole" else ""), "Connection reset")
    old = {"node": NODE, "name": "spark-1", "user": "owner", "wipe_token": "a" * 48}
    NodePairing._save(old)
    if attempt == "by name":
        monkeypatch.setattr(NodePairing, "authorize_on_node", AUTHORIZE_ON_NODE)
        monkeypatch.setattr(node_pairing.subprocess, "run", lambda *_, **__: said)
        assert not NodePairing.add("spark-1", user=user)
    else:
        session = Session(answer(0, f"{NODE}\nspark-1\n"), said)
        session.user = user
        assert NodePairing.pair_over_session(session) is None
    replaced = printed == "whole" and user == "owner"
    assert NodePairing.stored(NODE) == {**old, "wipe_token": ("b" if replaced else "a") * 48}


def test_a_failed_repeat_pairing_leaves_the_token_of_a_pairing_made_meanwhile(pair_as, monkeypatch):
    assert pair_as("by name", "owner")
    later = {**NodePairing.stored(NODE), "membership": "later", "wipe_token": "latest"}

    def no_answer(*_, **__):
        NodePairing._save(later)
        return answer(255)

    monkeypatch.setattr(NodePairing, "run", no_answer)
    assert not pair_as("over a session", "owner")
    assert NodePairing.stored(NODE) == later


def test_a_failed_repeat_pairing_does_not_leave_the_key_as_given_back(pair_as, pairing):
    """The node has the key again, so a removal has to ask it again."""
    assert pair_as("by name", "owner")
    ended = {node_pairing.UNPAIR_CONFIRMED: True, "wipe_confirmed": True}
    old = NodePairing.stored(NODE)
    NodePairing._save({**old, **ended})
    pairing["info"] = FAILED_ANSWERS["no answer"]
    assert not pair_as("by name", "owner")
    assert NodePairing.stored(NODE) == {**old, "wipe_token": "second"}


@pytest.mark.parametrize("attempt", ATTEMPTS)
def test_a_repeat_pairing_that_is_cut_off_leaves_the_token_that_counts(
    pair_as, attempt, monkeypatch
):
    """#1315: the node had replaced its token, and only the process that ended knew the new one."""
    assert pair_as("by name", "owner")
    old = NodePairing.stored(NODE)

    def cut_off(*_, **__):
        raise KeyboardInterrupt

    monkeypatch.setattr(NodePairing, "run", cut_off)
    with pytest.raises(KeyboardInterrupt):
        pair_as(attempt, "owner")
    assert NodePairing.stored(NODE) == {**old, "wipe_token": "second"}


@pytest.mark.parametrize("attempt", ATTEMPTS)
def test_one_pairing_with_a_node_goes_on_at_a_time(pair_as, attempt, monkeypatch, capsys):
    """#1315: the last to be confirmed saved its token, although the other's was the later one."""
    began, go_on = threading.Event(), threading.Event()
    info = NodePairing.run

    def answers(*args, **options):
        if not began.is_set():
            began.set()
            assert go_on.wait(10)
        return info(*args, **options)

    monkeypatch.setattr(NodePairing, "run", answers)
    with ThreadPoolExecutor(2) as pool:
        one = pool.submit(pair_as, attempt, "owner")
        assert began.wait(10)
        other = pool.submit(pair_as, attempt, "owner")
        said, ends = "", time.monotonic() + 10
        while "Waiting for it to end" not in said and not other.done() and time.monotonic() < ends:
            time.sleep(0.01)
            said += "".join(capsys.readouterr())
        waits = "Waiting for it to end" in said
        with pytest.raises(TimeoutError):
            other.result(timeout=0.5)
        go_on.set()
        assert one.result(10) and other.result(10)
    assert waits and NodePairing.stored(NODE)["wipe_token"] == "second"


def test_a_change_of_a_record_read_before_a_repeat_pairing_keeps_the_new_token(pair_as, pairing):
    """#1315: provisioning saved what it had read, with the token that the node refuses by now."""
    assert pair_as("by name", "owner")
    ended = {node_pairing.UNPAIR_CONFIRMED: True, "wipe_confirmed": True}
    NodePairing._save({**NodePairing.stored(NODE), **ended})
    read = NodePairing.stored(NODE)
    pairing["info"] = FAILED_ANSWERS["no answer"]
    assert not pair_as("by name", "owner")
    now = NodePairing.stored(NODE)
    read["provisioned"] = {"model": "m"}
    assert NodePairing._update(read, "provisioned")
    assert NodePairing.stored(NODE) == {**now, "provisioned": {"model": "m"}} == read


# -- nothing that is waited for under the member lock waits for ever (#1752, #1753) ------------------


def test_a_login_that_never_ends_is_given_up_and_its_token_is_kept(monkeypatch, capsys):
    asked = []

    def stalled(argv, timeout=None, **_):
        assert timeout, f"{argv[-1]} waits without an end"
        asked.append(argv[-1])
        raise subprocess.TimeoutExpired(argv, timeout, output=b"wipe-token new\nwipe-tok")

    monkeypatch.setattr(subprocess, "run", stalled)
    record = {"node": NODE, "address": "192.0.2.7", "user": "owner"}
    assert not NodePairing.authorize_on_node(record, "ssh-ed25519 AAAA", NodePairing.key_path())
    assert len(asked) == 1 and record["wipe_token"] == "new"
    assert "192.0.2.7 did not finish in 10 minutes" in capsys.readouterr().err


@pytest.mark.parametrize("held", [None, NODE])
@pytest.mark.parametrize(
    ("first_error", "reads"),
    [
        ("bash: ragon-admin: No such file or directory", 3),  # a Mac, asked who it is in between
        ("'$HOME' is not recognized as an internal or external command", 2),  # Windows
    ],
)
def test_every_step_of_a_pairing_over_a_session_has_an_end(monkeypatch, first_error, reads, held):
    steps = []

    class Session:
        host, user, ssh_port = "192.0.2.7", "owner", 22

        def run(self, line, input_text=None, timeout=None):
            steps.append(timeout)
            if len(steps) == 1:
                return answer(1, "", first_error)
            if line == "uname -s":
                return answer(0, "Darwin\n")
            return answer(0, f"{NODE}\nspark-2\n" if "node id" in line else "wipe-token new\n")

        def host_key_lines(self):
            return []

    def info(cls, record, request, timeout=None, **_):
        steps.append(timeout)
        return answer(0, json.dumps({"node": NODE}))

    monkeypatch.setattr(NodePairing, "run", classmethod(info))
    monkeypatch.setattr(NodePairing, "ensure_key", classmethod(lambda cls: "ssh-ed25519 AAAA"))
    monkeypatch.setattr(NodePairing, "pin_host_keys", classmethod(lambda cls, node, keys: True))
    for step in ("_prepare_certificate", "_certify"):
        monkeypatch.setattr(NodePairing, step, classmethod(lambda cls, record: None))
    assert NodePairing.pair_over_session(Session(), held=held)
    assert len(steps) == reads + 2 and all(steps), steps


def test_a_machine_that_became_another_node_is_not_paired_under_the_first_ones_lock(
    monkeypatch, capsys
):
    """Two such setups would each hold the lock that the other waits for."""

    class Session:
        host, user, ssh_port = "192.0.2.7", "owner", 22

        def run(self, line, input_text=None, timeout=None):
            assert "authorize" not in line
            return answer(0, f"{NODE}\nspark-2\n")

        def host_key_lines(self):
            return []

    monkeypatch.setattr(NodePairing, "ensure_key", classmethod(lambda cls: "ssh-ed25519 AAAA"))
    assert NodePairing.pair_over_session(Session(), held=NODE.replace("1", "9")) is None
    assert "another node than a moment ago. Run this again." in capsys.readouterr().out


# -- a refused key says why (#1766) ------------------------------------------------------------------


REASON = f"This node follows {PUSH_PRIMARY}. Run `ragon-admin node primary {NODE}` here first."


@pytest.mark.parametrize("stream", ["out", "err"])
def test_a_pairing_by_address_shows_why_the_node_refused_the_key(pairing, capsys, stream):
    """#1766: a Linux node gives its reason on standard output, and only its errors were shown."""
    told = f"❌ {REASON}{' The new pairing removes a key.' * 20}\n"
    refused = answer(1, **{stream: f"{node_pairing.WIPE_TOKEN_PREFIX}secret\n{told}\x1b[2Jcut"})
    if stream == "err":
        refused = answer(1, err=told)
    assert NodePairing.pair_over_session(Session(answer(0, f"{NODE}\nbox\n"), refused)) is None
    said = capsys.readouterr().out
    assert "box did not authorise the key" in said and REASON in said
    assert "secret" not in said and "\x1b" not in said


def test_a_push_shows_why_the_secondary_refused_the_key(push_recording, monkeypatch, capsys):
    from dreamference.node.node_push_session import NodePushSession

    run = NodePushSession.run

    def refuses(self, command, *args, **options):
        if command.endswith("node authorize"):
            return answer(1, f"❌ {REASON}\n")
        return run(self, command, *args, **options)

    monkeypatch.setattr(NodePushSession, "run", refuses)
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert REASON in capsys.readouterr().out


@pytest.mark.parametrize("fixed", [True, False])
def test_provisioning_saves_the_address_of_a_node_whose_address_is_fixed_only(fixed):
    """The connection of the same run goes to the address it was given, saved or not."""
    read = {"node": NODE, "name": "n", "address": "former", "address_fixed": fixed}
    NodePairing.publish(read)
    read.update(address="given", provisioned={"model": "m"})
    assert NodePairing._update(read, "address", "overlay_name", "provisioned")
    assert read["address"] == "given" and "overlay_name" not in read
    assert NodePairing.stored(NODE).get("address") == ("given" if fixed else None)


@pytest.mark.parametrize("change", ["name", "address", "provisioned", "unpair", "wipe"])
def test_a_change_of_one_field_keeps_what_was_saved_meanwhile(pairing, monkeypatch, change):
    """#1316: the whole record was written back as it had been read, with the former SSH port."""
    read = {"node": NODE, "name": "old", "user": "u", "ssh_port": 22, "wipe_token": "t"}
    NodePairing.publish(read)
    NodePairing._save({**read, "ssh_port": 2222})
    confirmed = NodePairing.stored(NODE)
    if change == "name":
        shown = {"name": "new", "address": "192.0.2.7"}
        monkeypatch.setattr(NodePairing, "_advertised", classmethod(lambda cls, _node: shown))
        NodePairing.forget_resolved()
        assert NodePairing.resolve(read) == "192.0.2.7"
        expected = {"name": "new"}
        assert read["ssh_port"] == 2222, "the connection made next uses the confirmed port"
    elif change == "address":
        NodePairing._drop_stored_address({**read, "address": "192.0.2.9"})
        expected = {}
    elif change == "provisioned":
        read["provisioned"] = {"model": "m"}
        assert NodePairing._update(read, "provisioned")
        expected = {"provisioned": {"model": "m"}}
    else:
        from dreamference.node.node_remove import WIPE_CONFIRMED, NodeRemove

        pairing.update(unpair=answer(0, "unpaired\n"), wipe=answer(0, "wiped\n"))
        if change == "wipe":
            assert NodeRemove._confirm_wipe(read, "old") is None
            expected = {WIPE_CONFIRMED: True}
        else:
            monkeypatch.setattr(
                NodePairing, "_drop_pairing", classmethod(lambda cls, _record: None)
            )
            assert NodePairing.forget(read) == ""
            expected = {node_pairing.UNPAIR_CONFIRMED: True}
    assert NodePairing.stored(NODE) == {**confirmed, **expected}


# -- a key that a node has taken is on record here until the node has given it back (#1756) -----------


class KeyHolder(Session):
    """A node that takes the key, then answers as `failure` says; `key` is what it still has."""

    def __init__(self, monkeypatch, failure, gives_back):
        super().__init__(answer(0, f"{NODE}\nspark-1\n"))
        self.key, self.gives_back, self.failure, self.asked = False, gives_back, failure, []
        monkeypatch.setattr(NodePairing, "run", self.over_the_key)
        monkeypatch.setattr(NodePairing, "authorize_on_node", self.by_name)

    def drops(self, way, word):
        self.asked.append(way)
        if way not in self.gives_back:
            return answer(255, "", "Connection timed out")
        self.key = False
        # The last word arrived, and the connection was cut before the exit code.
        return answer(255, f"{word}\n") if "cut" in self.gives_back else answer(0, f"{word}\n")

    def over_the_key(self, _record, request, *, timeout=None, **_):
        assert timeout, f"{request} waits without an end"
        if request == "unpair":
            return self.drops("key", "unpaired")
        return FAILED_ANSWERS[self.failure]

    def by_name(self, record, _key, _identity=None):
        self.key, self.known = True, NodePairing.stored(NODE)
        if self.failure == "no token":
            return None
        record["wipe_token"] = "new"
        return None if self.failure == "reply lost" else True

    def run(self, command, input_text=None, timeout=None):
        if command.endswith("hostname"):
            return self.id_answer
        if command.endswith("node authorize"):
            self.key, self.known = True, NodePairing.stored(NODE)
            if self.failure == "no token":
                return answer(255, "✅ Authorised for", "Connection reset")
            lost = self.failure == "reply lost"
            return answer(255 if lost else 0, f"{node_pairing.WIPE_TOKEN_PREFIX}new\n")
        return self.drops("session", "unpaired")

    def pair(self, attempt):
        if attempt == "by name":
            return NodePairing.add("spark-1", user="owner")
        return NodePairing.pair_over_session(self) is not None


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.parametrize("failure", [*FAILED_ANSWERS, "reply lost", "no token"])
@pytest.mark.parametrize("gives_back", [(), ("key",), ("key", "cut"), ("session",)])
@pytest.mark.usefixtures("advertised", "pairing")
def test_a_failed_first_pairing_leaves_no_key_without_a_record(
    monkeypatch, capsys, attempt, failure, gives_back
):
    """#1756: the only record went when the node did not confirm in time, and the key stayed."""
    node = KeyHolder(monkeypatch, failure, gives_back)
    assert not node.pair(attempt)
    kept = NodePairing.stored(NODE)
    assert node.known is not None, "the attempt is on record before the node can have the key"
    assert (kept is not None) == node.key
    said = capsys.readouterr().out
    if kept is None:
        assert "pairing removed" in said
    else:
        assert kept.get("wipe_token") == (None if failure == "no token" else "new")
        assert "the pairing is kept" in said
        assert "pairing removed" not in said and f"ragon-admin node remove {NODE}" in said
        assert not NodePairing.is_member(NODE), "nobody has confirmed which machine this is"


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.parametrize("failure", FAILED_ANSWERS)
def test_a_failed_repeat_pairing_leaves_the_key_of_the_earlier_one(
    advertised, pairing, monkeypatch, attempt, failure
):
    NodePairing.publish({"node": NODE, "name": "spark-1", "user": "owner"})
    node = KeyHolder(monkeypatch, failure, ("key", "session"))
    assert not node.pair(attempt)
    assert node.key and node.asked == [] and NodePairing.stored(NODE) is not None


def test_a_failed_pairing_takes_no_key_from_another_node_that_is_paired(
    advertised, pairing, monkeypatch
):
    """One key opens every node: the machine that answered needs it for its own pairing."""
    other = json.loads(FAILED_ANSWERS["another machine"].stdout)["node"]
    NodePairing.publish({"node": other, "name": "spark-9", "user": "owner"})
    node = KeyHolder(monkeypatch, "another machine", ("key",))
    assert not node.pair("by name")
    assert node.key and node.asked == []
    assert NodePairing.stored(NODE) is None and NodePairing.stored(other) is not None


class TwoAccounts(KeyHolder):
    """A node paired as `owner`; `holds` are the accounts on it that have the key."""

    def __init__(self, monkeypatch, failure, gives_back=()):
        super().__init__(monkeypatch, failure, gives_back)
        NodePairing.publish({"node": NODE, "name": "spark-1", "user": "owner"})
        self.holds, self.user = {"owner"}, "guest"

    def over_the_key(self, record, request, **options):
        done = super().over_the_key(record, request, **options)
        if request == "unpair" and "key" in self.gives_back:
            self.holds.discard(record["user"])
        return done

    def by_name(self, record, *_):
        self.holds.add(record["user"])
        return super().by_name(record, *_)

    def run(self, command, input_text=None, timeout=None):
        done = super().run(command, input_text, timeout)
        if command.endswith("node authorize"):
            self.holds.add(self.user)
        elif "authorize" in command and "session" in self.gives_back:
            self.holds.discard(self.user)
        return done

    def pair(self, attempt):
        if attempt == "by name":
            return NodePairing.add("spark-1", user=self.user)
        return NodePairing.pair_over_session(self) is not None

    def on_record(self):
        kept = NodePairing.stored(NODE)
        return {kept["user"], *kept.get("other_accounts", {})}


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.parametrize("failure", ["no answer", "no node id", "reply lost", "no token"])
@pytest.mark.parametrize("gives_back", [(), ("key",), ("session",)])
@pytest.mark.usefixtures("advertised", "pairing")
def test_a_failed_pairing_as_another_account_leaves_no_key_without_a_record(
    monkeypatch, capsys, attempt, failure, gives_back
):
    """#1756: only the first account was on record, and `node remove` left the other one's key."""
    node = TwoAccounts(monkeypatch, failure, gives_back)
    assert not node.pair(attempt)
    assert "guest" in node.known["other_accounts"], "on record before the node can have the key"
    assert node.on_record() == node.holds
    kept = NodePairing.stored(NODE)
    assert kept["user"] == "owner" and NodePairing.is_member(NODE)
    said = capsys.readouterr().out
    assert ("The account guest on spark-1 may still have" in said) is ("guest" in node.holds)

    def dropped(record, _request, **_):
        node.holds.discard(record["user"])
        return answer(0, "unpaired\n")

    monkeypatch.setattr(NodePairing, "run", dropped)
    assert NodePairing.forget(kept) == ""
    assert node.holds == set() and NodePairing.stored(NODE) is None


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.usefixtures("advertised", "pairing")
def test_a_pairing_as_another_account_names_the_first_until_its_key_is_gone(monkeypatch, attempt):
    """#1834: the new record replaced the one that named the first account."""
    node = TwoAccounts(monkeypatch, "no answer")
    monkeypatch.setitem(FAILED_ANSWERS, "no answer", answer(0, json.dumps({"node": NODE})))
    assert node.pair(attempt)
    assert NodePairing.stored(NODE)["user"] == "guest"
    assert node.on_record() == node.holds == {"owner", "guest"}

    def only_the_guest(record, request, **_):
        if record["user"] == "owner":
            return answer(255, "", "No route to host")
        node.holds.discard("guest")
        return answer(0, "unpaired\n")

    monkeypatch.setattr(NodePairing, "run", only_the_guest)
    warning = NodePairing.forget(NodePairing.stored(NODE))
    assert "account owner" in warning and "The pairing was kept" in warning
    assert NodePairing.stored(NODE)["other_accounts"].keys() == {"owner"}
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: answer(0, "unpaired\n"))
    assert NodePairing.forget(NodePairing.stored(NODE)) == "" and not NodePairing.on_record()


@pytest.mark.parametrize(("steps", "named"), [(["node"], True), (["pin"], False)])
@pytest.mark.usefixtures("advertised", "pairing")
def test_a_pairing_over_an_open_removal_names_its_account_until_the_node_has_left(
    monkeypatch, steps, named
):
    node = TwoAccounts(monkeypatch, "no answer")
    removal = NodePairing.removal_path(NODE)
    removal.parent.mkdir(parents=True, exist_ok=True)
    removal.write_text(json.dumps({**NodePairing.stored(NODE), "open": steps}))
    NodePairing.record_path(NODE).unlink()
    assert not node.pair("by name")
    assert "guest" in json.loads(removal.read_text())["other_accounts"]
    monkeypatch.setitem(FAILED_ANSWERS, "no answer", answer(0, json.dumps({"node": NODE})))
    assert node.pair("by name") and not removal.exists()
    assert ("owner" in NodePairing.stored(NODE).get("other_accounts", {})) is named


@pytest.mark.usefixtures("advertised", "pairing")
def test_a_login_refused_as_another_account_strikes_out_only_its_own_note(monkeypatch):
    node = TwoAccounts(monkeypatch, "no answer")
    monkeypatch.setattr(NodePairing, "authorize_on_node", lambda *_: False)
    assert not node.pair("by name")
    assert node.on_record() == {"owner"} and node.asked == []
    monkeypatch.setattr(NodePairing, "authorize_on_node", node.by_name)
    assert not node.pair("by name")
    monkeypatch.setattr(NodePairing, "authorize_on_node", lambda *_: False)
    assert not node.pair("by name")
    assert node.on_record() == {"owner", "guest"}, "the attempt before may have left its key"


@pytest.mark.usefixtures("advertised", "pairing")
def test_a_login_refused_after_an_attempt_that_was_kept_leaves_its_record(monkeypatch):
    node = KeyHolder(monkeypatch, "no answer", ())
    assert not node.pair("by name")
    kept = NodePairing.stored(NODE)
    monkeypatch.setattr(NodePairing, "authorize_on_node", lambda *_: False)
    assert not node.pair("by name")
    assert NodePairing.stored(NODE) == kept


def _ssh_pins(monkeypatch, said):
    """`node authorize` by name ends as `said`, and ssh saves the host key it was shown first."""

    def run(argv, *given, **options):
        if argv[0] != "ssh":
            return subprocess_run(argv, *given, **options)
        if not NodePairing._pinned_host_keys(NodePairing.known_hosts(), NODE):
            assert NodePairing.pin_host_keys(NODE, ["ssh-ed25519 AAAAone"])
        return said

    subprocess_run = subprocess.run
    monkeypatch.setattr(NodePairing, "authorize_on_node", AUTHORIZE_ON_NODE)
    monkeypatch.setattr(node_pairing.subprocess, "run", run)


REINSTALLED = ("ssh-ed25519 AAAAtwo",)
needs_ssh_keygen = pytest.mark.skipif(not shutil.which("ssh-keygen"), reason="needs ssh-keygen")


@needs_ssh_keygen
@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.parametrize("ends", ["key given back", "login refused"])
def test_a_first_pairing_that_failed_leaves_no_host_pin_that_refuses_the_next(
    advertised, pairing, monkeypatch, attempt, ends
):
    """#1962: the record went and the pin stayed, so the machine set up again was refused."""
    refused = answer(255, "", "owner@192.0.2.7: Permission denied (publickey,password).")
    session = Session(answer(0, f"{NODE}\nspark-1\n"), refused if ends == "login refused" else None)
    _ssh_pins(monkeypatch, session.authorize)
    pairing["info"] = answer(255, "", "temporarily unavailable")
    pairing["unpair"] = answer(0, "unpaired\n")
    by_name = attempt == "by name"
    assert not (NodePairing.add("spark-1", user="owner") if by_name else session_pairs(session))
    assert NodePairing.stored(NODE) is None
    pairing["info"] = answer(0, json.dumps({"node": NODE}))
    assert session_pairs(Session(answer(0, f"{NODE}\nspark-1\n"), host_keys=REINSTALLED))


def session_pairs(session):
    return NodePairing.pair_over_session(session) is not None


@pytest.mark.usefixtures("advertised", "pairing")
def test_an_attempt_that_a_changed_host_key_refused_keeps_the_pin_from_before(monkeypatch):
    """#1962: only a person may say that the other host key is right, by `node remove <id>`."""
    assert NodePairing.pin_host_keys(NODE, ["ssh-ed25519 AAAAone"])
    _ssh_pins(monkeypatch, answer(255, "", "Host key verification failed."))
    assert not NodePairing.add("spark-1", user="owner")
    assert NodePairing.stored(NODE) is None
    assert not NodePairing.pin_host_keys(NODE, list(REINSTALLED))


@pytest.mark.parametrize("ends", ["key given back", "login refused"])
def test_a_pin_that_cannot_be_removed_keeps_the_record_that_names_it(
    advertised, pairing, monkeypatch, capsys, ends
):
    """#1962: with the record gone, nothing would say which node the pin is of."""
    refused = answer(255, "", "owner@192.0.2.7: Permission denied (publickey,password).")
    session = Session(answer(0, f"{NODE}\nspark-1\n"), refused if ends == "login refused" else None)
    pairing["info"] = answer(255, "", "temporarily unavailable")
    pairing["unpair"] = answer(0, "unpaired\n")
    monkeypatch.setattr(node_pairing.subprocess, "run", lambda *_, **__: answer(1))
    assert not session_pairs(session)
    assert NodePairing.find_on_record("spark-1")["node"] == NODE and not NodePairing.paired()
    assert "Could not remove the node's host pin" in capsys.readouterr().out


@pytest.mark.usefixtures("advertised", "pairing")
def test_an_attempt_that_was_not_confirmed_is_no_paired_node(monkeypatch):
    """#1756: `node.jobs` counted it as a member and asked it for its jobs."""
    from dreamference.admin.runner import AdminRunner

    assert not KeyHolder(monkeypatch, "no answer", ()).pair("by name")
    asked = []
    monkeypatch.setattr(NodePairing, "run", lambda *given, **_: asked.append(given) or answer())
    assert AdminRunner.node_jobs_report({})["summary"] == "No node is paired."
    for name in ("spark-1", NODE):
        for report in (AdminRunner.node_jobs_report, AdminRunner.node_status_report):
            assert report({"name": name})["summary"] == f"{name} is not a paired node."
    assert NodePairing.paired() == [] and asked == []
    for name in ("spark-1", NODE):
        assert NodePairing.find_on_record(name)["node"] == NODE, "`node remove` finds it"


def test_a_pairing_that_was_kept_is_finished_by_the_next_attempt(advertised, pairing, monkeypatch):
    node = KeyHolder(monkeypatch, "no answer", ())
    assert not node.pair("by name")
    monkeypatch.setattr(NodePairing, "run", lambda *_, **__: answer(0, json.dumps({"node": NODE})))
    assert node.pair("by name") and NodePairing.stored(NODE)["wipe_token"] == "new"
    assert NodePairing.is_member(NODE) and "unconfirmed" not in NodePairing.stored(NODE)


def test_a_pairing_that_was_kept_gets_no_certificate(advertised, pairing, monkeypatch):
    from dreamference.node.cluster_tls import ClusterTlsError
    from dreamference.node.node_certificate import NodeCertificate

    assert not KeyHolder(monkeypatch, "another machine", ()).pair("by name")
    assert NodePairing.stored(NODE) is not None
    with pytest.raises(ClusterTlsError):
        NodeCertificate._sign(NodePairing.stored(NODE), "request")


def test_a_mac_or_windows_node_gives_the_key_back_by_its_own_command(pairing):
    class Launcher(WindowsSession):
        def run(self, command, input_text=None, timeout=None):
            answered = super().run(command, input_text, timeout)
            return answer(0, "unpaired\n") if " unauthorize " in command else answered

    pairing["info"], pairing["unpair"] = answer(255), answer(255)
    session = Launcher(answer(0, f"{NODE}\nWINNODE\n"))
    assert NodePairing.pair_over_session(session) is None
    tag = NodeServe.key_tag(NodePairing.ensure_key())
    assert session.commands[-1][0] == f"ragon node unauthorize {tag}"
    assert NodePairing.stored(NODE) is None


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.usefixtures("advertised", "pairing")
def test_a_pairing_that_ends_while_the_key_is_sent_stays_on_record(monkeypatch, capsys, attempt):
    """#1756: the process ends in the middle, and the node goes on with the key."""
    node = KeyHolder(monkeypatch, "no token", ())

    def ends(*_, **__):
        raise KeyboardInterrupt

    monkeypatch.setattr(NodePairing, "_keep_new_token", ends)
    with pytest.raises(KeyboardInterrupt):
        node.pair(attempt)
    assert node.key and NodePairing.stored(NODE) is not None and not NodePairing.is_member(NODE)
    assert "the pairing is kept" in capsys.readouterr().out


UNTAKEN = {
    "wrong password": answer(255, "", "owner@192.0.2.7: Permission denied (publickey,password)."),
    "off": answer(255, "", "ssh: connect to host 192.0.2.7 port 22: No route to host"),
    "no such name": answer(255, "", "ssh: Could not resolve hostname spark-1: Name not known"),
    "another host key": answer(255, "", "Host key verification failed."),
    "refused": answer(1, "❌ This node follows another primary.\n"),
}
OPEN_ENDED = {
    "cut": answer(255, "", "client_loop: send disconnect: Broken pipe"),
    "given up": answer(124),
    "failed after the key": answer(1, "✅ Authorised for Ragon node operations only (x).\n"),
    "killed": answer(137),
}


@pytest.mark.parametrize("attempt", ATTEMPTS)
@pytest.mark.parametrize("end", [*UNTAKEN, *OPEN_ENDED])
def test_only_a_key_that_was_certainly_not_taken_leaves_no_record(
    advertised, pairing, monkeypatch, attempt, end
):
    """#1756: a wrong password leaves nothing here, an end that says nothing leaves the record."""
    asked = []

    def unreachable(_record, request, **_):
        asked.append(request)
        return answer(255, "", "u@h: Permission denied (publickey).")

    monkeypatch.setattr(NodePairing, "run", unreachable)
    said = {**UNTAKEN, **OPEN_ENDED}[end]
    if attempt == "by name":
        monkeypatch.setattr(NodePairing, "authorize_on_node", AUTHORIZE_ON_NODE)
        monkeypatch.setattr(node_pairing.subprocess, "run", lambda *_, **__: said)
        assert not NodePairing.add("spark-1", user="owner")
    else:

        class Login(Session):
            def run(self, command, input_text=None, timeout=None):
                sent = super().run(command, input_text, timeout)
                return answer(255) if "--revoke-push" in command else sent

        assert NodePairing.pair_over_session(Login(answer(0, f"{NODE}\nspark-1\n"), said)) is None
    # A key refused right after a cut connection proves nothing: the node may still be at it.
    assert (NodePairing.stored(NODE) is not None) == (end in OPEN_ENDED)
    assert asked == (["unpair"] if end in OPEN_ENDED else [])


def _push_without_the_word(push_recording, monkeypatch, revoked):
    """A push whose connection ends after the key is installed and before the node says so."""
    from dreamference.node.node_push_session import NodePushSession

    run, known, refused = NodePushSession.run, [], {"back": not revoked}

    def cut(self, command, *args, **options):
        if command.endswith("node authorize"):
            known.append(NodePairing.stored(NODE))
            run(self, command, *args, **options)
            return answer(255, "", "Connection reset")
        if "--revoke-push" in command and refused["back"]:
            return answer(255, "", "Connection reset")
        return run(self, command, *args, **options)

    over_the_key = NodePairing.run

    def offline(record, request, **options):
        return answer(255) if request == "unpair" else over_the_key(record, request, **options)

    with monkeypatch.context() as broken:
        broken.setattr(NodePushSession, "run", cut)
        broken.setattr(NodePairing, "run", offline)
        assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    [before] = known
    assert before is not None and before["unconfirmed"] is True


@pytest.mark.parametrize("revoked", [True, False])
def test_a_push_without_the_nodes_word_leaves_no_key_without_a_record(
    push_recording, monkeypatch, revoked, capsys
):
    """#1756: the same for a push; the next one finishes it."""
    _push_without_the_word(push_recording, monkeypatch, revoked)
    kept, has_key = NodePairing.stored(NODE), PUSH_KEY in push_recording.authorized.read_text()
    assert (kept is not None) == has_key == (not revoked)
    assert not NodePairing.is_member(NODE)
    # `node remove` asks over the key, so the host key that the login used has to be known.
    assert NodePairing.known_hosts().exists() is not revoked
    assert ("the pairing is kept" in capsys.readouterr().out) is not revoked
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert NodePairing.is_member(NODE) and "unconfirmed" not in NodePairing.stored(NODE)


def test_a_push_that_ends_leaves_the_record_of_another_account_with_the_key(
    push_recording, monkeypatch, capsys
):
    """#1756: the retry took back the first account's key, and the only trace of the second went."""
    noted = {"guest": "its attempt"}
    first = {"node": NODE, "name": "n", "user": PUSH_USER, "ssh_port": PUSH_PORT}
    first |= {"other_accounts": noted, "unconfirmed": True}
    NodePairing.publish(first, confirmed=False)
    _push_without_the_word(push_recording, monkeypatch, revoked=True)
    kept = NodePairing.stored(NODE)
    assert KeyAccounts.may_have(kept) == noted
    assert "The account guest on" in capsys.readouterr().out
    _push_without_the_word(push_recording, monkeypatch, revoked=False)
    assert KeyAccounts.may_have(NodePairing.stored(NODE)).keys() == {PUSH_USER, "guest"}, (
        "the first account has the key again"
    )
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert NodePairing.is_member(NODE) and NodePairing.stored(NODE)["other_accounts"] == noted


@pytest.mark.parametrize("silent", [{"owner"}, {"guest"}, {"owner", "guest"}, set()])
@pytest.mark.usefixtures("pairing")
def test_a_removal_asks_each_account_and_says_what_each_confirmed(monkeypatch, silent):
    """#1756: it stopped at the first account that did not answer, and never asked the others."""
    asked, left = [], set(silent)
    NodePairing.publish(
        {"node": NODE, "name": "spark-1", "user": "owner", "other_accounts": {"guest": "", "x": ""}}
    )

    def run(record, request, **_):
        asked.append((record["user"], request))
        lost = record["user"] in left
        return answer(255, "", "No route to host") if lost else answer(0, "unpaired\n")

    monkeypatch.setattr(NodePairing, "run", run)
    said = NodePairing.forget(NodePairing.stored(NODE))
    assert sorted(asked) == [(user, "unpair") for user in ("guest", "owner", "x")]
    kept = NodePairing.stored(NODE)
    assert set(KeyAccounts.may_have(kept) if kept else ()) == silent
    if not silent:
        assert said == "" and kept is None
        return
    assert "ts account x does not have this machine's key any more" in said
    assert ("account guest may still have" in said) is ("guest" in silent)
    assert ("confirm removal of the locked SSH key" in said) is ("owner" in silent)
    asked.clear()
    left.clear()
    assert NodePairing.forget(kept) == "" and NodePairing.stored(NODE) is None
    assert {user for user, _ in asked} == silent, "who confirmed takes no request any more"


def test_each_account_is_asked_itself_while_the_node_has_a_new_name(monkeypatch):
    """#1756: the new name was saved, and the request to one account went to the record's own one."""
    NodePairing.publish(
        {"node": NODE, "name": "old", "user": "owner", "other_accounts": {"guest": "", "x": ""}}
    )
    shown = {"name": "new", "address": "192.0.2.7"}
    monkeypatch.setattr(NodePairing, "_advertised", classmethod(lambda _cls, _node: shown))
    monkeypatch.setattr(NodePairing, "_reused", classmethod(lambda _cls, _node: None))
    reached = []

    def ssh(argv, **_):
        if argv[0] == "ssh" and argv[-1] == "unpair":
            reached.append(argv[-2])
        return answer(255, "", "No route to host")

    monkeypatch.setattr(node_pairing.subprocess, "run", ssh)
    assert "may still have" in NodePairing.forget(NodePairing.stored(NODE))
    assert sorted(reached) == [f"{user}@192.0.2.7" for user in ("guest", "owner", "x")]
    kept = NodePairing.stored(NODE)
    assert kept["name"] == "new" and kept["user"] == "owner"
    assert KeyAccounts.may_have(kept).keys() == {"owner", "guest", "x"}


@pytest.mark.usefixtures("advertised", "pairing")
def test_a_key_sent_again_to_an_account_that_gave_it_back_is_on_record(monkeypatch):
    """#1756: the record went on saying that the account does not have the key."""
    node = KeyHolder(monkeypatch, "no answer", ())
    owner = {"node": NODE, "name": "spark-1", "user": "owner", "unpair_confirmed": True}
    NodePairing.publish({**owner, "other_accounts": {"guest": ""}})
    earlier = NodePairing.stored(NODE)
    monkeypatch.setattr(NodePairing, "authorize_on_node", lambda *_: False)
    assert not node.pair("by name")
    assert NodePairing.stored(NODE) == earlier, "it was certainly not taken"
    monkeypatch.setattr(NodePairing, "authorize_on_node", node.by_name)
    assert not node.pair("by name")
    assert "owner" in KeyAccounts.may_have(node.known), "before the node can have it"
    assert KeyAccounts.may_have(NodePairing.stored(NODE)).keys() == {"owner", "guest"}


def test_push_replaces_an_imported_fleet_placeholder(push_recording):
    from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

    AdminClusterIndexActions._apply_nodes([{"node": NODE, "name": "Imported secondary"}])
    assert NodePairing.stored(NODE)["imported"] is True
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert NodePairing.is_member(NODE)
    assert NodePairing.stored(NODE).get("imported") is None


def test_a_push_leaves_the_unconfirmed_record_of_another_account(push_recording, capsys):
    """#1756: that record is all that is known here of the key which the other account may have."""
    other = {"node": NODE, "name": "n", "user": "someone-else", "unconfirmed": True}
    NodePairing.publish(other, confirmed=False)
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert "already has a pairing" in capsys.readouterr().out
    assert NodePairing.stored(NODE)["user"] == "someone-else"
    assert not push_recording.authorized.exists()


# -- a pairing an older release saved (#1871) -----------------------------------------------------


class OldPairing:
    """The record 0.9.10 wrote once the node had taken the key, and what the node is then asked.

    It wrote it before the node had answered through the key, and nothing more once it had, so a
    pairing that was stopped there and a finished one look the same.
    """

    def __init__(self, monkeypatch, tmp_path):
        monkeypatch.setattr(NodePairing, "nodes_dir", classmethod(lambda cls: tmp_path))
        monkeypatch.setattr(NodePairing, "resolve", classmethod(lambda cls, record: "node.invalid"))
        self.record = {"node": NODE, "name": "spark-1", "user": "owner", "ssh_port": 22}
        NodePairing.record_path(NODE).write_text(json.dumps(self.record))
        self.info = answer(0, json.dumps({"node": NODE}))
        self.asked = []

        def ssh(argv, **_):
            self.asked.append(argv[-1])
            return self.info if argv[-1] == "info" else answer()

        monkeypatch.setattr(node_pairing.subprocess, "run", ssh)

    def ask(self, request="job-list"):
        return NodePairing.run(self.record, request).returncode


def test_a_pairing_of_an_older_release_is_checked_once_before_its_first_request(
    monkeypatch, tmp_path
):
    old = OldPairing(monkeypatch, tmp_path)
    assert (old.ask(), old.ask()) == (0, 0)
    assert old.asked == ["info", "job-list", "job-list"]
    assert [record["node"] for record in NodePairing.paired()] == [NODE]


@pytest.mark.parametrize(
    "info", [answer(255, "", "ssh: connect: timed out"), answer(0, "not ragon")]
)
def test_an_older_pairing_stays_paired_while_its_node_cannot_be_checked(
    monkeypatch, tmp_path, info
):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = info
    assert old.ask() == 255
    assert old.asked == ["info"]
    assert [record["node"] for record in NodePairing.paired()] == [NODE]
    old.info = answer(0, json.dumps({"node": NODE}))
    assert old.ask() == 0
    assert old.asked == ["info", "info", "job-list"]


def test_an_older_pairing_that_another_machine_answers_is_not_confirmed(monkeypatch, tmp_path):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps({"node": "99999999-2222-4333-8444-555555555555"}))
    assert (old.ask(), old.ask()) == (255, 255)
    assert old.asked == ["info"]
    assert NodePairing.paired() == []


def test_a_pairing_of_this_release_is_not_checked_again(monkeypatch, tmp_path):
    old = OldPairing(monkeypatch, tmp_path)
    NodePairing.record_path(NODE).write_text(json.dumps({**old.record, "old_way": False}))
    assert old.ask() == 0
    assert old.asked == ["job-list"]


@pytest.mark.parametrize(
    "said", [NODE, "99999999-2222-4333-8444-555555555555"], ids=["own id", "another machine"]
)
def test_a_wipe_asks_an_older_pairing_who_the_node_is_before_its_token_goes(
    monkeypatch, tmp_path, said
):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps({"node": said}))
    code = NodePairing.run(old.record, "wipe", input_text="tok\n").returncode
    assert (code, old.asked) == ((0, ["info", "wipe"]) if said == NODE else (255, ["info"]))


@pytest.mark.parametrize(
    "info", [{"node": "99999999-2222-4333-8444-555555555555"}, {}], ids=["another id", "no id"]
)
def test_a_replica_probe_gets_nothing_from_an_older_pairing_whose_node_is_not_it(
    monkeypatch, tmp_path, info
):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps(info))
    assert NodeLanes.info(old.record) is None
    if info:  # another machine's answer ends the pairing's confirmation
        assert NodePairing.paired() == []


def test_the_check_at_the_start_leaves_a_half_made_pairing_not_confirmed(monkeypatch, tmp_path):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps({"node": "99999999-2222-4333-8444-555555555555"}))
    NodePairing.check_older_pairings()
    assert NodePairing.paired() == [] and NodePairing.stored(NODE)["unconfirmed"] is True


@pytest.mark.parametrize(
    "info", [answer(0, json.dumps({"node": NODE})), answer(255, "", "ssh: timed out")]
)
def test_a_finished_older_pairing_stays_usable_through_the_check_at_the_start(
    monkeypatch, tmp_path, info
):
    old = OldPairing(monkeypatch, tmp_path)
    old.record["address"], old.record["address_fixed"] = "192.168.50.2", True
    NodePairing.record_path(NODE).write_text(json.dumps(old.record))
    usable = []

    def look():
        usable.append(
            [r["node"] for r in NodePairing.paired()] == [NODE]
            and list(NodePairing.monitor_ssh_routes([NODE], lookup=False)) == [NODE]
            and NodePairing.model_probe_addresses([NODE]) == {NODE: ["192.168.50.2:8000"]}
        )

    def ssh(argv, **_):
        look()  # while the check is under way
        old.asked.append(argv[-1])
        return info

    monkeypatch.setattr(node_pairing.subprocess, "run", ssh)
    look()
    NodePairing.check_older_pairings()
    look()
    assert usable == [True, True, True] and old.asked == ["info"]
    NodePairing.check_older_pairings()  # the next start asks only a node that has not answered
    assert old.asked == ["info"] if info.returncode == 0 else ["info", "info"]


@pytest.mark.parametrize(
    "mark", [{"unconfirmed": True}, {"unpair_confirmed": True}, {"wipe_confirmed": True}]
)
def test_a_record_that_offers_no_work_is_no_paired_node(monkeypatch, tmp_path, mark):
    old = OldPairing(monkeypatch, tmp_path)
    assert [record["node"] for record in NodePairing.paired()] == [NODE]
    NodePairing.record_path(NODE).write_text(json.dumps({**old.record, **mark}))
    assert NodePairing.paired() == [] and NodePairing.find("spark-1", browse=False) is None
    assert not NodePairing.is_member(NODE)
    assert [record["node"] for record in NodePairing.on_record()] == [NODE]


@pytest.mark.parametrize(
    "mark", [{"unconfirmed": True}, {"unpair_confirmed": True}, {"wipe_confirmed": True}]
)
def test_the_monitor_command_lists_no_node_that_offers_no_work(monkeypatch, tmp_path, mark):
    old = OldPairing(monkeypatch, tmp_path)
    assert MonitorCommand.paired_nodes() == sorted([NODE, "spark-1"])
    NodePairing.record_path(NODE).write_text(json.dumps({**old.record, **mark}))
    assert MonitorCommand.paired_nodes() == []


ANOTHER = "99999999-2222-4333-8444-555555555555"


@pytest.mark.parametrize(
    "said", [True, 7, "", "spark-1", f"{ANOTHER}x", ANOTHER.replace("-", ""), None]
)
def test_an_answer_that_names_no_other_machine_leaves_an_older_pairing_as_it_is(
    monkeypatch, tmp_path, said
):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps({"node": said}))
    assert (old.ask(), old.asked) == (255, ["info"])
    assert NodePairing.stored(NODE) == old.record
    assert [record["node"] for record in NodePairing.paired()] == [NODE]


def test_an_answer_that_is_not_text_does_not_end_the_check_of_the_other_nodes(
    monkeypatch, tmp_path
):
    real = subprocess.run
    old = OldPairing(monkeypatch, tmp_path)
    second = {**old.record, "node": ANOTHER, "name": "spark-2", "user": "second"}
    NodePairing.record_path(ANOTHER).write_text(json.dumps(second))
    own = json.dumps({"node": ANOTHER})
    says = f"case \"$*\" in *second@*) echo '{own}';; *) printf '\\377\\n';; esac"
    monkeypatch.setattr(
        node_pairing.subprocess,
        "run",
        lambda argv, **more: real(["sh", "-c", says, *argv], **more),
    )
    NodePairing.check_older_pairings()
    assert NodePairing.stored(NODE) == old.record
    assert NodePairing.stored(ANOTHER)["checked_after_upgrade"] is True


def while_asked(monkeypatch, old, change):
    """Has `change` happen while the node is asked for its id."""
    ssh = node_pairing.subprocess.run

    def run(argv, **more):
        if argv[-1] == "info":
            change()
        return ssh(argv, **more)

    monkeypatch.setattr(node_pairing.subprocess, "run", run)


def test_a_repeat_pairing_that_another_machine_answers_leaves_the_earlier_record(
    monkeypatch, tmp_path
):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps({"node": ANOTHER}))
    attempt = {**old.record, "user": "second", "membership": "attempt", "old_way": False}
    said = NodePairing.run(attempt, "info")
    assert (said.returncode, json.loads(said.stdout)["node"]) == (0, ANOTHER)
    assert NodePairing.stored(NODE) == old.record


@pytest.mark.parametrize("said", [NODE, ANOTHER], ids=["own id", "another machine"])
@pytest.mark.parametrize(
    "change", [{"user": "second"}, {"ssh_port": 2200}, {"overlay_name": "a.invalid"}]
)
def test_a_result_counts_only_for_the_account_and_route_that_were_asked(
    monkeypatch, tmp_path, said, change
):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps({"node": said}))
    new = {**old.record, **change}
    path = NodePairing.record_path(NODE)
    while_asked(monkeypatch, old, lambda: path.write_text(json.dumps(new)))
    assert (old.ask(), old.asked, NodePairing.stored(NODE)) == (255, ["info"], new)


@pytest.mark.parametrize("info", [NODE, ANOTHER, None], ids=["own id", "another machine", "silent"])
@pytest.mark.parametrize("then", ["gone", "replaced"])
def test_a_request_whose_record_goes_while_the_node_is_asked_is_not_sent(
    monkeypatch, tmp_path, info, then
):
    old = OldPairing(monkeypatch, tmp_path)
    old.info = answer(0, json.dumps({"node": info})) if info else answer(255, "", "timed out")
    path = NodePairing.record_path(NODE)
    new = {**old.record, "user": "second", "membership": "new", "old_way": False}
    while_asked(
        monkeypatch,
        old,
        path.unlink if then == "gone" else lambda: path.write_text(json.dumps(new)),
    )
    said = NodePairing.run(old.record, "job-list")
    assert (said.returncode, old.asked) == (255, ["info"])
    assert "nothing was sent" in said.stderr
    assert NodePairing.stored(NODE) == (None if then == "gone" else new)


def test_an_older_record_with_a_stored_address_and_an_old_name_is_checked_in_one_go(
    monkeypatch, tmp_path
):
    resolve = NodePairing.resolve
    old = OldPairing(monkeypatch, tmp_path)
    monkeypatch.setattr(NodePairing, "resolve", resolve)
    advert = {"node": NODE, "name": "renamed", "address": "192.0.2.8"}
    monkeypatch.setattr(NodePairing, "_advertised", classmethod(lambda cls, node_id: advert))
    monkeypatch.setattr(NodePairing, "_resolved", {})
    old.record["address"] = "192.0.2.7"
    NodePairing.record_path(NODE).write_text(json.dumps(old.record))
    assert (old.ask(), old.asked) == (0, ["info", "job-list"])
    stored = NodePairing.stored(NODE)
    assert stored["checked_after_upgrade"] is True and stored["name"] == "renamed"


_KILLED_PUSH_EXIT = 137
_KILLED_PUSH_SCRIPT = """
import os, subprocess, sys
from pathlib import Path
from conftest import A_RAGON_ADMIN
from dreamference.accounts.accounts_service import AccountsService
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings
from tests.test_node_pairing import PUSH_HOST, PUSH_PORT, PUSH_USER, PushRecording

root, stop_after = Path(sys.argv[1]), sys.argv[2]
recording = PushRecording(root)
NodeServiceFile.service_path = root / "node.service"
NodeServiceFile.net_interfaces = root / "net"
if sys.platform == "linux" and stop_after == "--follow-primary":
    NodeServiceFile.service_path.write_text(NodeServiceFile.render(8000, NodeIdentity.read(), "1"))
    NodeServiceFile.net_interfaces.mkdir()
NodeSettings.features = staticmethod(lambda: {NODE_PAIRING_V2: True})
AccountsService.follow_role = classmethod(lambda cls: None)
NodeServe.admin_executable = classmethod(lambda cls: A_RAGON_ADMIN)
NodeServe.info = classmethod(lambda cls: {"node": NodeIdentity.read()})

def transport(argv, **kwargs):
    if argv == ["ip", "-j", "address", "show", "up"]:
        return subprocess.CompletedProcess(argv, 0, stdout="[]", stderr="")
    result = recording.transport(argv, **kwargs)
    if argv[0] == "ssh" and argv[-1].endswith(stop_after):
        os._exit(137)
    return result

subprocess.run = transport
NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
"""


@pytest.mark.parametrize(
    ("stop_after", "how"),
    [
        ("node authorize", "cli"),
        ("--follow-primary", "cli"),
        ("node authorize", "pairing"),
    ],
)
def test_a_killed_push_leaves_a_host_key_that_node_remove_reaches(
    push_recording, tmp_path, monkeypatch, stop_after, how
):
    """#1843: a push killed outright after authorizing the key can be removed at the node."""
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
    from dreamference.node.node_admin_hop import NodeAdminHop
    from dreamference.node.node_certificate import NodeCertificate
    from dreamference.node.node_pool_timer import NodePoolTimer
    from dreamference.node.node_settings import NodeSettings
    from dreamference.node.removed_nodes import RemovedNodes
    from dreamference.vllm_server import model_gate

    repo = Path(__file__).resolve().parents[1]
    env = {
        **os.environ,
        "HOME": str(Path.home()),
        "USERPROFILE": str(Path.home()),
        "PYTHONPATH": os.pathsep.join([str(repo / "tests"), str(repo)]),
    }
    killed = REAL_SUBPROCESS_RUN(
        [sys.executable, "-c", _KILLED_PUSH_SCRIPT, str(tmp_path), stop_after],
        cwd=repo / "tests",
        env=env,
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    assert killed.returncode == _KILLED_PUSH_EXIT, killed.stderr
    assert (NodePairing.stored(NODE) or {}).get("unconfirmed") is True
    assert PUSH_KEY in push_recording.authorized.read_text()

    monkeypatch.setattr(NodeCertificate, "revoke", classmethod(lambda cls, _node_id: None))
    monkeypatch.setattr(NodePoolTimer, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(ClusterCertificateTimer, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate-state")
    if how == "cli":
        with pytest.raises(SystemExit) as ended:
            DreamferenceCLIController.run_cli(["node", "remove", "--yes", NODE])
        assert ended.value.code == 0
    else:
        assert NodePairing.remove(NODE)

    assert NodePairing.stored(NODE) is None
    assert RemovedNodes.all() == []
    assert not NodePairing.known_hosts().exists() or (
        NodePairing.host_alias(NODE) not in NodePairing.known_hosts().read_text()
    )
    assert PUSH_KEY not in push_recording.authorized.read_text()
    with patch.dict(
        os.environ, HOME=str(push_recording.home), USERPROFILE=str(push_recording.home)
    ):
        assert NodeSettings.role() == "single"
        assert not NodeAdminHop.primary_key_path().exists()


@pytest.mark.parametrize("preexisting", [False, True])
def test_retry_of_interrupted_push_preserves_only_preexisting_pin(
    push_recording, tmp_path, preexisting
):
    """#1843: a retry that revokes a killed push's key also drops its provisional host pin."""
    pins = NodePairing.known_hosts()
    pinned = f"{NodePairing.host_alias(NODE)} ssh-ed25519 AAAAhost\n"
    if preexisting:
        pins.parent.mkdir(parents=True, exist_ok=True)
        pins.write_text(pinned)
    repo = Path(__file__).resolve().parents[1]
    env = {
        **os.environ,
        "HOME": str(Path.home()),
        "USERPROFILE": str(Path.home()),
        "PYTHONPATH": os.pathsep.join([str(repo / "tests"), str(repo)]),
    }
    killed = REAL_SUBPROCESS_RUN(
        [sys.executable, "-c", _KILLED_PUSH_SCRIPT, str(tmp_path), "node authorize"],
        cwd=repo / "tests",
        env=env,
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    assert killed.returncode == _KILLED_PUSH_EXIT, killed.stderr
    assert NodePairing.host_alias(NODE) in NodePairing.known_hosts().read_text()

    push_recording.failure = "interrupt"
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert NodePairing.stored(NODE) is None
    assert (pins.read_text() if pins.exists() else None) == (pinned if preexisting else None)
    assert not push_recording.authorized.read_text()


def test_a_push_whose_provisional_save_fails_leaves_no_host_pin(
    push_recording, monkeypatch, capsys
):
    """#1843: if writing the provisional record fails before authorization, the host pin goes too."""

    def fail_provisional(_cls, _record):
        raise OSError("disk full")

    monkeypatch.setattr(NodePairing, "_publish_provisional", classmethod(fail_provisional))
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert "could not read or write" in capsys.readouterr().out
    assert NodePairing.stored(NODE) is None
    assert not NodePairing.known_hosts().exists()
    assert not push_recording.authorized.exists()
