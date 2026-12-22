"""Pairing with a node, and the forced command a paired key runs.

The refusals, the failures half way through a pairing, and what a machine on the network may report
(its id, its answers).
"""

import json
import os
import socket
import subprocess
import sys
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from unittest.mock import patch

import pytest

from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_serve import NodeServe

REAL_BROWSE = NodeBrowser.browse

NODE = "11111111-2222-4333-8444-555555555555"


def answer(code=0, out="", err=""):
    return subprocess.CompletedProcess([], code, out, err)


class Session:
    """An open provisioning session as `pair_over_session` sees it."""

    def __init__(
        self, id_answer, authorize=None, host_keys=("ssh-ed25519 AAAAone",), host="spark-1.local"
    ):
        self.host, self.user, self.ssh_port = host, "owner", 22
        self.id_answer, self.authorize = id_answer, authorize or answer()
        self.keys = list(host_keys)
        self.commands = []

    def run(self, command, input_text=None):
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
    answers = {"info": answer(0, json.dumps({"node": NODE}))}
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
    }
    assert json.loads(NodePairing.record_path(NODE).read_text(encoding="utf-8")) == record
    assert f"ragon-node-{NODE} ssh-ed25519 AAAAone" in NodePairing.known_hosts().read_text(
        encoding="utf-8"
    )
    command, key = session.commands[-1]
    assert command.endswith("node authorize") and key == "ssh-ed25519 AAAAsender ragon-node\n"


class WindowsSession(Session):
    """A Windows node: its shell does not know the Linux path; `ragon node id` answers both lines."""

    def run(self, command, input_text=None):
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
        def run(self, command, input_text=None):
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
PUSH_PUBLIC_KEY = "ssh-ed25519 AAAAfixture ragon-node"
PASSWORD_CANARY = "fixture-password-canary"


class PushRecording:
    """Replace SSH and record both ends of a pairing in disposable directories."""

    def __init__(self, tmp_path):
        self.target = f"{PUSH_USER}@{PUSH_HOST}"
        self.host_line = f"[{PUSH_HOST}]:{PUSH_PORT} ssh-ed25519 AAAAhost"
        self.home = tmp_path / "secondary"
        self.authorized = self.home / ".ssh" / "authorized_keys"
        with patch.dict(os.environ, HOME=str(self.home)):
            NodeIdentity.path().parent.mkdir(parents=True)
            NodeIdentity.path().write_text(NODE + "\n")
        self.events = []
        self.roles = []
        self.needs_sudo = False
        self.failure = None

    def transport(self, argv, **kwargs):
        self.events.append((argv, kwargs))
        if argv[0] == "ssh-keygen":
            lines = Path(argv[-1]).read_text().splitlines()
            return answer(out="\n".join(line for line in lines if line.split()[0] == argv[2]))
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

        if command not in {"info", "true"}:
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

            with patch.dict(os.environ, HOME=str(self.home)):
                followed = NodeAdminRuntime.push_follow(
                    StringIO(kwargs["input"]), check_only=command.endswith("--check-primary")
                )
            return answer(0 if followed else 1)
        if " node authorize --revoke-push " in command:
            with patch.dict(os.environ, HOME=str(self.home)):
                revoked = NodeServe.revoke_push(command.rsplit(" ", 1)[-1])
            return answer(0 if revoked else 1)
        return self.locked(command, argv)

    def locked(self, command, argv):
        assert command in {"info", "true"}, command
        assert "ProxyCommand=false" not in argv
        assert "ControlPath=none" in argv
        known_hosts_argument = next(arg for arg in argv if arg.startswith("UserKnownHostsFile="))
        known_hosts = Path(known_hosts_argument.split("=", 1)[1].strip('"'))
        if NodePairing.record_path(NODE).is_file():
            assert known_hosts == NodePairing.known_hosts() or known_hosts.name == "pins"
        else:
            assert known_hosts.name == "verify_known_hosts"
        assert known_hosts.read_text() == f"{NodePairing.host_alias(NODE)} ssh-ed25519 AAAAhost\n"
        assert argv[argv.index("-i") + 1] == str(NodePairing.key_path())
        if self.failure == "interrupt":
            raise KeyboardInterrupt
        if self.failure == "unrestricted" and command == "true":
            return answer()
        if self.failure == "rust" and command == "true":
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
        output, error = StringIO(), StringIO()
        with (
            patch.dict(os.environ, HOME=str(self.home)),
            redirect_stdout(output),
            redirect_stderr(error),
        ):
            code = NodeServe.serve(command)
        return answer(code, output.getvalue(), error.getvalue())

    def authorize(self, data):
        assert data == PUSH_PUBLIC_KEY + "\n"
        output = StringIO()
        with patch.dict(os.environ, HOME=str(self.home)), redirect_stdout(output):
            authorized = NodeServe.authorize(data.strip())
        return answer(0 if authorized else 1, out=output.getvalue())


@pytest.fixture
def push_recording(tmp_path, monkeypatch):
    from dreamference.accounts.accounts_service import AccountsService
    from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

    recording = PushRecording(tmp_path)
    known = Path.home() / ".ssh" / "known_hosts"
    known.parent.mkdir(parents=True, exist_ok=True)
    known.write_text(recording.host_line + "\n")
    key = NodePairing.key_path()
    key.parent.mkdir(parents=True, exist_ok=True)
    key.write_text("fixture locked key")
    key.with_suffix(".pub").write_text(PUSH_PUBLIC_KEY)
    NodeIdentity.path().parent.mkdir(parents=True)
    NodeIdentity.path().write_text(PUSH_PRIMARY + "\n")
    NodeSettings.set_self_primary()
    monkeypatch.setattr(NodeSettings, "features", lambda: {NODE_PAIRING_V2: True})
    monkeypatch.setattr(
        AccountsService, "follow_role", lambda: recording.roles.append(NodeSettings.role())
    )
    monkeypatch.setattr(NodeServe, "admin_executable", lambda: "/fixture/ragon-admin")
    monkeypatch.setattr(NodeServe, "info", lambda: {"node": NodeIdentity.read()})
    monkeypatch.setattr(subprocess, "run", recording.transport)
    return recording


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
    ca = (ModelGateTls.directory() / CA_CERT).read_bytes()
    with patch.dict(os.environ, HOME=str(push_recording.home)):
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
    assert requests == ["info", "true"]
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
    with patch.dict(os.environ, HOME=str(push_recording.home)):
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


def test_node_push_refuses_a_secondary_following_another_primary(push_recording):
    from dreamference.node.node_settings import NodeSettings

    previous = "cccccccc-2222-4333-8444-555555555555"
    with patch.dict(os.environ, HOME=str(push_recording.home)):
        NodeSettings.set_pinned_primary(previous)
    assert not NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)
    assert not NodePairing.known_hosts().exists()
    assert not push_recording.authorized.exists()
    with patch.dict(os.environ, HOME=str(push_recording.home)):
        assert NodeSettings.pinned_primary() == previous


def test_node_push_hostname_can_be_monitored(push_recording, monkeypatch):
    assert NodePairing.push(PUSH_HOST, PUSH_USER, PUSH_PORT, None)

    def lookup(host, port, **kwargs):
        assert host == PUSH_HOST and kwargs == {"type": socket.SOCK_STREAM}
        return [
            (socket.AF_INET, socket.SOCK_STREAM, 0, "", ("203.0.113.2", port)),
            (socket.AF_INET, socket.SOCK_STREAM, 0, "", ("192.168.10.2", port)),
        ]

    monkeypatch.setattr(socket, "getaddrinfo", lookup)
    assert NodePairing.model_probe_addresses([NODE]) == {NODE: ["192.168.10.2:8000"]}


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


def test_node_push_installer_retries_failure_and_skips_a_completed_install(tmp_path):
    from dreamference.node.node_push_session import INSTALL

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

    env = {"HOME": str(tmp_path), "TMPDIR": str(tmp_path), "PATH": f"{commands}:/usr/bin:/bin"}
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


def test_a_half_written_key_pair_is_replaced_and_a_failing_ssh_keygen_is_reported(monkeypatch):
    key = NodePairing.key_path()
    key.parent.mkdir(parents=True)
    key.write_text("private, without its public half", encoding="utf-8")
    calls = []
    monkeypatch.setattr(subprocess, "run", lambda argv, **_: calls.append(argv) or answer(1))
    assert NodePairing.ensure_key() is None
    assert not key.exists()
    assert calls[0][0] == "ssh-keygen"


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
    folder.mkdir(parents=True)
    (folder / "broken.json").write_text("{not json", encoding="utf-8")
    (folder / "partial.json").write_text(json.dumps({"node": "x"}), encoding="utf-8")
    (folder / "escaped.json").write_text(
        json.dumps({"node": "../../x", "address": "192.0.2.9"}), encoding="utf-8"
    )
    (folder / f"{NODE}.json").write_text(
        json.dumps({"node": NODE, "address": "192.0.2.7", "name": "spark-1"}), encoding="utf-8"
    )
    assert [record["node"] for record in NodePairing.paired()] == [NODE]


def test_removing_a_pairing_forgets_the_node_even_when_it_does_not_confirm(monkeypatch, capsys):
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
    assert NodePairing.remove("spark-1")
    assert browsed == []
    out = capsys.readouterr().out
    assert "did not confirm" in out and "no longer paired" in out
    assert not NodePairing.record_path(NODE).exists()
    assert calls == [
        ["ssh-keygen", "-q", "-R", f"ragon-node-{NODE}", "-f", str(NodePairing.known_hosts())]
    ]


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


# -- the forced command ------------------------------------------------------------------------------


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
    record = {"node": NODE, "name": "paired", "overlay_name": name}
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
        path.write_text(json.dumps(record), encoding="utf-8")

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
    NodePairing.nodes_dir().mkdir(parents=True)
    NodePairing.record_path(NODE).write_text(json.dumps(record), encoding="utf-8")
    _browse_shows(monkeypatch, {"node": NODE, "name": "spark-1", "address": "192.0.2.99"})
    assert NodePairing.resolve(record) == "192.0.2.99"
    assert "address" not in json.loads(NodePairing.record_path(NODE).read_text(encoding="utf-8"))


def test_a_renamed_node_stays_paired_and_the_record_takes_its_new_name(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    NodePairing.nodes_dir().mkdir(parents=True)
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

    def run(self, command, input_text=None):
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
