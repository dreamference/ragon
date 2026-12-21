"""Pairing with a node, and the forced command a paired key runs.

The refusals, the failures half way through a pairing, and what a machine on the network may report
(its id, its answers).
"""

import json
import socket
import subprocess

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
    assert json.loads(NodePairing.record_path(NODE).read_text()) == record
    assert f"ragon-node-{NODE} ssh-ed25519 AAAAone" in NodePairing.known_hosts().read_text()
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
    assert len(calls) == asked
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
    assert calls[0][calls[0].index("-i") + 1] == "/keys/spark"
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
    key.write_text("private, without its public half")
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
    assert user is None and str(identity).endswith(".ssh/id_ed25519")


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


def test_a_corrupt_or_incomplete_node_record_is_skipped(tmp_path):
    folder = NodePairing.nodes_dir()
    folder.mkdir(parents=True)
    (folder / "broken.json").write_text("{not json")
    (folder / "partial.json").write_text(json.dumps({"node": "x"}))
    (folder / "escaped.json").write_text(json.dumps({"node": "../../x", "address": "192.0.2.9"}))
    (folder / f"{NODE}.json").write_text(
        json.dumps({"node": NODE, "address": "192.0.2.7", "name": "spark-1"})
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
    lines = NodeServe.authorized_keys().read_text()
    assert "AAAAfirst" not in lines and "AAAAsecond" in lines
    assert "unpaired" in capsys.readouterr().out


@pytest.mark.parametrize("tag", [None, "", "not-a-tag", "0123456789abcdef --key x"])
def test_unpairing_without_the_connecting_keys_tag_removes_nothing(tag, capsys):
    assert NodeServe.authorize("ssh-ed25519 AAAAfirst a")
    before = NodeServe.authorized_keys().read_text()
    assert NodeServe.serve("unpair", key_tag=tag) == 1
    assert NodeServe.authorized_keys().read_text() == before
    assert "no such key" in capsys.readouterr().out


def test_a_users_own_line_naming_the_same_tag_is_never_removed():
    tag = NodeServe.key_tag("ssh-ed25519 AAAAfirst a")
    path = NodeServe.authorized_keys()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"ssh-ed25519 AAAAown my laptop --key {tag}\n")
    assert not NodeServe.unauthorize(tag)
    assert "AAAAown" in path.read_text()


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
    path.write_text(json.dumps(record))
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
        path.write_text(json.dumps(record))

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
    NodePairing.record_path(NODE).write_text(json.dumps(record))
    _browse_shows(monkeypatch, {"node": NODE, "name": "spark-1", "address": "192.0.2.99"})
    assert NodePairing.resolve(record) == "192.0.2.99"
    assert "address" not in json.loads(NodePairing.record_path(NODE).read_text())


def test_a_renamed_node_stays_paired_and_the_record_takes_its_new_name(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    NodePairing.nodes_dir().mkdir(parents=True)
    NodePairing.record_path(NODE).write_text(
        json.dumps({"node": NODE, "name": "old-name", "user": "owner"})
    )
    _browse_shows(monkeypatch, {"node": NODE, "name": "new-name", "address": "192.0.2.5"})
    record = NodePairing.find("old-name")
    assert record is not None
    command = NodePairing.ssh_command(record, "info")
    assert "owner@192.0.2.5" in command
    saved = json.loads(NodePairing.record_path(NODE).read_text())
    assert saved["name"] == "new-name" and "address" not in saved


def test_a_record_written_by_add_carries_no_address(advertised, pairing):
    pairing["info"] = answer(0, json.dumps({"node": NODE}))
    assert NodePairing.add("spark-1", user="owner")
    saved = json.loads(NodePairing.record_path(NODE).read_text())
    assert "address" not in saved and saved["node"] == NODE and saved["name"] == "spark-1"


def test_existing_paired_info_binds_the_gate_leaf_and_refuses_unattested_replies(monkeypatch):
    from pathlib import Path

    record = {"node": NODE, "user": "peer", "name": "paired", "ssh_port": 22}
    NodePairing._save(record)
    alias = NodePairing.host_alias(NODE)
    key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    NodePairing.known_hosts().write_text(f"{alias} {key}\n")
    identity = NodePairing.key_path()
    identity.parent.mkdir(exist_ok=True)
    identity.write_text("test identity")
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
            assert Path(snapshot).read_text() == f"{alias} {key}\n"
            strict_calls.append(1)
        return reply

    monkeypatch.setattr(subprocess, "run", synthetic_peer)
    assert NodePairing.run(record, "info") == reply
    proof = json.loads(target.read_text())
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
        target.write_text(json.dumps(proof))
        assert NodePairing.run(record, "info") == reply
        assert not target.exists()
    # Ordinary info still works with a different transport, but its output cannot seed a pin.
    direct_config = False
    reply = answer(0, json.dumps(doc))
    assert NodePairing.run(record, "info") == reply
    assert not target.exists()
    direct_config = True
    NodePairing.known_hosts().write_text(f"* {key}\n")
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
    identity.write_text("test identity")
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
        "".join(f"{NodePairing.host_alias(node_id)} {key}\n" for node_id, _, _ in specs)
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
    NodePairing.known_hosts().write_text(f"{NodePairing.host_alias('fixed-overlay')} {key}\n")
    assert NodePairing.model_probe_addresses(["overlay-only"]) == {
        "overlay-only": [f"{overlay_only}:{DEFAULT_MODEL_PORT}"]
    }
    identity.unlink()
    identity.write_text("rotated identity")
    assert NodePairing.model_probe_addresses(["fixed-overlay"]) == {
        "fixed-overlay": [f"{overlay_fixed}:{DEFAULT_MODEL_PORT}"]
    }


# -- real sshd in a container --------------------------------------------------------------------------

REPO_ROOT = __import__("pathlib").Path(__file__).resolve().parent.parent
CONTAINER_USER = "peer"
CONTAINER_HOST = "peer-spark"
CONTAINER_PORT = 2222
CONTAINER_UID = 1000


def _sshd_container_unavailable() -> str | None:
    import os
    import shutil
    import sys
    from pathlib import Path

    if sys.platform != "linux":
        return "throwaway Linux sshd container requires Linux"
    for tool in ("docker", "ssh", "ssh-keygen", "openssl"):
        if not shutil.which(tool):
            return f"{tool} is not installed"
    if not Path("/usr/sbin/sshd").is_file():
        return "/usr/sbin/sshd is not installed"
    info = subprocess.run(["docker", "info"], capture_output=True, text=True, timeout=15)
    if info.returncode != 0:
        return f"docker daemon is not reachable: {info.stderr.strip()[:120]}"
    if os.environ.get("RAGON_SSHD_CONTAINER_TESTS") == "0":
        return "RAGON_SSHD_CONTAINER_TESTS=0"
    return None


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
        "ListenAddress 0.0.0.0\n"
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


def _sshd_ro_mounts() -> list[str]:
    import sys
    from pathlib import Path

    args = ["-v", "/usr:/usr:ro"]
    for top in ("bin", "sbin", "lib", "lib64"):
        host_top = Path(f"/{top}")
        if host_top.is_dir() and not host_top.is_symlink():
            args.extend(["-v", f"/{top}:/{top}:ro"])
    roots = {
        REPO_ROOT,
        Path(sys.prefix).resolve(),
        Path(sys.base_prefix).resolve(),
        Path(sys.executable).resolve().parent.parent,
    }
    for folder in sorted(roots):
        text = str(folder)
        if folder.is_dir() and text != "/" and text != "/usr" and not text.startswith("/usr/"):
            args.extend(["-v", f"{text}:{text}:ro"])
    return args


def _ssh_banner_ready(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.5) as probe:
            probe.settimeout(0.5)
            return probe.recv(16).startswith(b"SSH-2.0-")
    except OSError:
        return False


def _wait_for_ssh_banner(port: int, container: str, timeout_s: float = 10.0) -> None:
    import time

    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if _ssh_banner_ready(port):
            return
        time.sleep(0.05)
    logs = subprocess.run(["docker", "logs", container], capture_output=True, text=True)
    pytest.fail(f"sshd container {container} never answered on 127.0.0.1:{port}: {logs.stderr}")


def _make_password_setter(tmp_path, monkeypatch):
    import contextlib
    import secrets
    import shutil
    import sys
    import tempfile
    from pathlib import Path

    from dreamference.node.fleet_askpass import FleetAskpass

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
        ):
            monkeypatch.delenv(key, raising=False)
        if secret is None:
            return
        run_dir = ask_root / secrets.token_hex(4)
        run_dir.mkdir(mode=0o700)
        askpass = FleetAskpass(run_dir, {"127.0.0.1": secret})
        askpass.start(str(client_admin))
        active_askpass.append(askpass)
        for key, value in askpass.environment("127.0.0.1").items():
            monkeypatch.setenv(key, value)

    def cleanup() -> None:
        set_password(None)
        with contextlib.suppress(OSError):
            shutil.rmtree(ask_root, ignore_errors=True)

    return set_password, cleanup


@pytest.fixture
def real_sshd_container(tmp_path, monkeypatch):
    import os
    import secrets

    reason = _sshd_container_unavailable()
    if reason is not None:
        if os.environ.get("RAGON_REQUIRE_SSHD_CONTAINER") == "1":
            pytest.fail(reason)
        pytest.skip(reason)
    NodePairing.forget_resolved()
    tag = f"ragon-sshd-test-{os.getpid()}-{secrets.token_hex(4)}"
    image = f"{tag}:latest"
    password = f"ragon-synth-{secrets.token_hex(12)}"
    hashed = subprocess.run(
        ["openssl", "passwd", "-6", "-salt", secrets.token_hex(6), "-stdin"],
        input=password + "\n",
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    key_dir = tmp_path / "sshd-host"
    key_dir.mkdir()
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key_dir / "host_key")],
        check=True,
    )
    rootfs = _build_sshd_rootfs(key_dir, hashed)
    set_password, cleanup_password = _make_password_setter(tmp_path, monkeypatch)
    imported = False
    started = False
    try:
        subprocess.run(
            ["docker", "import", "-", image], input=rootfs, capture_output=True, check=True
        )
        imported = True
        subprocess.run(
            [
                "docker",
                "run",
                "-d",
                "--name",
                tag,
                "--hostname",
                CONTAINER_HOST,
                "-p",
                f"127.0.0.1::{CONTAINER_PORT}",
                *_sshd_ro_mounts(),
                image,
                "/usr/sbin/sshd",
                "-D",
                "-e",
                "-f",
                "/etc/ssh/sshd_config",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        started = True
        mapped = subprocess.run(
            ["docker", "port", tag, f"{CONTAINER_PORT}/tcp"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        port = int(mapped.splitlines()[0].rsplit(":", 1)[1])
        _wait_for_ssh_banner(port, tag)
        yield {
            "container": tag,
            "port": port,
            "password": password,
            "set_password": set_password,
        }
    finally:
        cleanup_password()
        if started:
            subprocess.run(["docker", "rm", "-f", tag], capture_output=True)
        if imported:
            subprocess.run(["docker", "rmi", "-f", image], capture_output=True)
        NodePairing.forget_resolved()


def _run_node_add_cli(*extra: str) -> int:
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController.run_cli(["node", "add", *extra])
    return int(exited.value.code or 0)


def _assert_paired_key_refuses_shell(record: dict, container: str) -> None:
    from dreamference.node.node_serve import REFUSAL

    # Asking sshd for an interactive/login shell (no remote command) runs serve-job instead and is refused.
    shell = subprocess.run(
        ["ssh", *NodePairing.ssh_options(record), f"{CONTAINER_USER}@127.0.0.1"],
        input="echo SHELL_OPEN\n",
        capture_output=True,
        text=True,
    )
    assert shell.returncode == 2
    assert "SHELL_OPEN" not in shell.stdout
    assert REFUSAL in shell.stderr

    # Asking sshd to run a shell command with the paired key is also intercepted by serve-job and refused.
    escaped = f"/home/{CONTAINER_USER}/escaped"
    command = NodePairing.run(record, f"echo SHELL_COMMAND && touch {escaped}")
    assert command.returncode == 2
    assert "SHELL_COMMAND" not in command.stdout
    assert REFUSAL in command.stderr
    marker = subprocess.run(
        ["docker", "exec", container, "test", "-e", escaped], capture_output=True
    )
    assert marker.returncode != 0


def _assert_paired_key_runs_only_serve_job(record: dict, container: str) -> None:
    info = NodePairing.run(record, "info")
    assert info.returncode == 0, info.stderr
    try:
        payload = json.loads(info.stdout)
    except ValueError:
        payload = {}
    assert isinstance(payload, dict) and payload.get("node") == NODE, info.stdout
    _assert_paired_key_refuses_shell(record, container)


@pytest.mark.sshd_container
@pytest.mark.loopback_ssh
def test_node_add_against_real_sshd_container_pairs_and_refuses_a_shell(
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
    # Remove the password helper completely: every later call must authenticate by the restricted key alone.
    real_sshd_container["set_password"](None)

    paired = NodePairing.paired()
    assert len(paired) == 1 and paired[0]["node"] == NODE
    record = paired[0]
    _assert_paired_key_runs_only_serve_job(record, container)

    assert NodePairing.remove(CONTAINER_HOST) is True
    revoked = subprocess.run(
        ["ssh", *NodePairing.ssh_options(record), f"{CONTAINER_USER}@127.0.0.1", "info"],
        capture_output=True,
        text=True,
    )
    assert revoked.returncode != 0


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
    real_sshd_container["set_password"]("wrong-synthetic-password")
    assert _run_node_add_cli(CONTAINER_HOST, "--user", CONTAINER_USER, "--ssh-port", str(port)) == 1
    assert NodePairing.paired() == []

    # Unadvertised address path (`add_by_login` / `FleetSession`) with a wrong password also pairs nothing.
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, **_kw: []))
    assert _run_node_add_cli("127.0.0.1", "--user", CONTAINER_USER, "--ssh-port", str(port)) == 1
    assert NodePairing.paired() == []

    key_check = subprocess.run(
        ["docker", "exec", container, "test", "-s", f"/home/{CONTAINER_USER}/.ssh/authorized_keys"],
        capture_output=True,
    )
    assert key_check.returncode != 0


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

    # Strip `command="...",` from the paired key line inside the container while keeping the rest of
    # the options and key intact: real sshd now grants a shell, and the serve-job check must fail.
    subprocess.run(
        [
            "docker",
            "exec",
            "-u",
            CONTAINER_USER,
            container,
            "sh",
            "-c",
            f'sed -E \'s/^command="[^"]*",//\' /home/{CONTAINER_USER}/.ssh/authorized_keys '
            f"> /home/{CONTAINER_USER}/.ssh/authorized_keys.unrestricted && "
            f"mv /home/{CONTAINER_USER}/.ssh/authorized_keys.unrestricted "
            f"/home/{CONTAINER_USER}/.ssh/authorized_keys && "
            f"chmod 600 /home/{CONTAINER_USER}/.ssh/authorized_keys",
        ],
        check=True,
    )
    with pytest.raises(AssertionError):
        _assert_paired_key_refuses_shell(record, container)
    with pytest.raises(AssertionError):
        _assert_paired_key_runs_only_serve_job(record, container)
