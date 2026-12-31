"""Tests for provisioning's network choice, OS update and start-and-verify steps.

Every ssh command, HTTP request and sleep is a stand-in.
"""

import http.server
import io
import json
import socket
import subprocess
import sys
import threading
import urllib.request
from types import SimpleNamespace

import pytest

from dreamference.config.ports import SEARXNG_PORT
from dreamference.node import node_provisioner
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_provisioner import NodeProvisioner


@pytest.fixture
def provisioner(tmp_path, monkeypatch):
    """A provisioner for `node-b` that never sleeps."""
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setattr(node_provisioner.time, "sleep", lambda seconds: None)
    made = NodeProvisioner(["node-b"], {"user": "owner", "model": "org/model"})
    made.results["node-b"] = {
        "host": "node-b",
        "done": [],
        "paired_record": {"node": "n1", "address": "node-b"},
    }
    return made


@pytest.fixture
def web(monkeypatch):
    """Answers HTTP requests from a table of URL to body (bytes) or exception."""
    answers: dict = {}
    asked: list = []

    def urlopen(request, timeout=None):
        url = request.full_url if isinstance(request, urllib.request.Request) else request
        asked.append(url)
        answer = answers.get(url, ConnectionRefusedError(url))
        if isinstance(answer, Exception):
            raise answer
        return io.BytesIO(answer)

    monkeypatch.setattr(NodeProvisioner, "urlopen", staticmethod(urlopen))
    return SimpleNamespace(answers=answers, asked=asked)


MODELS = "http://node-b:8000/v1/models"
CHAT = "http://node-b:8000/v1/chat/completions"
SEARCH = f"http://node-b:{SEARXNG_PORT}/search?q=ragon&format=json"


def test_the_served_model_is_the_first_one_listed(provisioner, web):
    web.answers[MODELS] = json.dumps({"data": [{"id": "org/model"}, {"id": "other"}]}).encode()
    assert provisioner._served_model("node-b", 8000) == "org/model"


@pytest.mark.parametrize("body", [b"<html>", b'{"data": []}', b"{}"])
def test_a_model_server_listing_nothing_serves_nothing(provisioner, web, body):
    web.answers[MODELS] = body
    assert provisioner._served_model("node-b", 8000) is None


def test_a_model_server_that_does_not_answer_serves_nothing(provisioner, web):
    assert provisioner._served_model("node-b", 8000) is None


def test_waiting_for_the_model_gives_up_at_the_start_timeout(provisioner, web, monkeypatch):
    clock = iter([0.0, 0.0, 30.0, 61.0])
    monkeypatch.setattr(node_provisioner.time, "monotonic", lambda: next(clock))
    provisioner.options["start_timeout"] = 60
    assert provisioner._wait_for_model("node-b", 8000) is None
    assert web.asked == [MODELS, MODELS]


def test_a_node_that_answers_a_completion_and_a_search_is_verified(provisioner, web):
    web.answers[CHAT] = json.dumps({"choices": [{"message": {"content": "ok"}}]}).encode()
    web.answers[SEARCH] = b'{"results": []}'
    assert provisioner._verify("node-b", 8000, "org/model") == "ok"


def test_a_node_whose_model_answers_no_choices_is_not_verified(provisioner, web):
    web.answers[CHAT] = b'{"choices": []}'
    assert provisioner._verify("node-b", 8000, "org/model") == "no completion"
    assert web.asked == [CHAT]


def test_a_node_whose_search_does_not_answer_is_not_verified(provisioner, web):
    web.answers[CHAT] = b'{"choices": [1]}'
    assert provisioner._verify("node-b", 8000, "org/model").startswith("failed: ")


@pytest.fixture
def node_runs(monkeypatch):
    """Records each `NodePairing.run` operation and answers `info` with `{}`."""
    operations: list = []

    def run(cls, record, operation, *args, capture=False):
        operations.append(operation)
        return subprocess.CompletedProcess([], 0, "{}", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    return operations


def test_no_start_leaves_the_node_stopped_and_complete(provisioner, node_runs, web):
    provisioner.options["no_start"] = True
    provisioner._start_and_verify("node-b")
    assert (
        provisioner.results["node-b"]["state"] == "stopped"
        and provisioner.results["node-b"]["complete"]
    )
    assert node_runs == ["info"] and web.asked == []


def test_a_model_already_served_is_verified_without_a_start(provisioner, node_runs, monkeypatch):
    monkeypatch.setattr(NodeProvisioner, "_served_model", lambda self, host, port: "org/model")
    monkeypatch.setattr(NodeProvisioner, "_verify", lambda self, host, port, model: "ok")
    provisioner._start_and_verify("node-b")
    assert node_runs == ["info"]
    assert (
        provisioner.results["node-b"]["state"] == "ready"
        and provisioner.results["node-b"]["complete"]
    )


def test_a_model_that_never_answers_after_the_start_fails_the_start(
    provisioner, node_runs, monkeypatch
):
    monkeypatch.setattr(NodeProvisioner, "_served_model", lambda self, host, port: None)
    monkeypatch.setattr(NodeProvisioner, "_wait_for_model", lambda self, host, port: None)
    provisioner._start_and_verify("node-b")
    assert node_runs == ["info", "start"]
    result = provisioner.results["node-b"]
    assert result["failed"] == "start" and result["left"] == "ragon-admin node start node-b"


def test_a_restart_starts_a_served_model_again_and_a_failed_check_is_left_to_status(
    provisioner, node_runs, monkeypatch
):
    provisioner.options["restart"] = True
    monkeypatch.setattr(NodeProvisioner, "_served_model", lambda self, host, port: "org/model")
    monkeypatch.setattr(NodeProvisioner, "_wait_for_model", lambda self, host, port: "org/model")
    monkeypatch.setattr(NodeProvisioner, "_verify", lambda self, host, port, model: "no completion")
    provisioner._start_and_verify("node-b")
    assert node_runs == ["info", "start"]
    result = provisioner.results["node-b"]
    assert result["complete"] is False and result["left"] == "ragon-admin node status node-b"


@pytest.mark.parametrize(("code", "stdout"), [(1, '{"model_port": 9000}'), (0, "not json")])
def test_node_info_that_failed_or_is_not_json_is_empty(provisioner, monkeypatch, code, stdout):
    monkeypatch.setattr(
        NodePairing,
        "run",
        classmethod(lambda cls, *a, **k: subprocess.CompletedProcess([], code, stdout, "")),
    )
    assert provisioner._info({"node": "n1"}) == {}


@pytest.fixture
def browse(monkeypatch):
    """Sets what a browse for unprovisioned machines finds."""
    from dreamference.node.node_browser import NodeBrowser

    found: list = []
    monkeypatch.setattr(NodeBrowser, "unprovisioned", classmethod(lambda cls, match=None: found))
    return found


def test_choosing_from_an_empty_network_names_the_command_instead(provisioner, browse, capsys):
    assert provisioner._choose_from_network() is False
    assert "No unprovisioned GB10" in capsys.readouterr().out


def test_choosing_without_a_terminal_lists_the_machines_and_asks_nothing(
    provisioner, browse, monkeypatch, capsys
):
    browse.append({"host": "spark-1a2b.local", "address": "192.0.2.4"})
    monkeypatch.setattr("sys.stdin", io.StringIO())
    monkeypatch.setattr("builtins.input", lambda prompt: pytest.fail("asked"))
    assert provisioner._choose_from_network() is False
    assert "1. spark-1a2b.local (192.0.2.4)" in capsys.readouterr().out


def test_choosing_keeps_only_numbers_that_name_a_listed_machine(provisioner, browse, monkeypatch):
    browse += [
        {"host": "spark-a", "address": "192.0.2.4"},
        {"host": "spark-b", "address": "192.0.2.5"},
    ]
    monkeypatch.setattr("sys.stdin", SimpleNamespace(isatty=lambda: True))
    monkeypatch.setattr("builtins.input", lambda prompt: "2, 0, 3, x, -1, 1")
    assert provisioner._choose_from_network() is True
    assert provisioner.hosts == ["spark-b", "spark-a"]
    monkeypatch.setattr("builtins.input", lambda prompt: "")
    assert provisioner._choose_from_network() is False


class Session:
    """Stands in for a `FleetSession`, recording what it is asked to run."""

    def __init__(self, update_code: int = 0) -> None:
        self.host = "node-b"
        self.update_code = update_code
        self.ran: list = []

    def sudo(self, line, password):
        """Records a sudo line and answers the update with `update_code`."""
        self.ran.append(line)
        return subprocess.CompletedProcess(
            [], self.update_code if "dist-upgrade" in line else 0, "", ""
        )

    def run(self, script, **kwargs):
        """Records a plain command apart from the sudo lines."""
        self.commands = [*getattr(self, "commands", []), script]
        return subprocess.CompletedProcess([], 0, "", "")

    def run_admin(self, args, docker=False):
        """Records an admin command."""
        self.ran.append(" ".join(args))
        return subprocess.CompletedProcess(args, 0, "", "")

    def close(self):
        """Records the close."""
        self.ran.append("close")


def test_no_os_update_unless_asked(provisioner):
    session = Session()
    assert provisioner._step_os_update("node-b", session) is True
    assert session.ran == []


def test_a_failed_os_update_does_not_reboot(provisioner):
    provisioner.options["os_update"] = True
    session = Session(update_code=100)
    assert provisioner._step_os_update("node-b", session) is False
    assert "systemctl reboot" not in session.ran
    assert provisioner.results["node-b"]["left"] == "ragon-admin node provision node-b --os-update"


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="executes Ubuntu apt-get/fwupdmgr provisioning shell line in POSIX /bin/sh",
)
@pytest.mark.parametrize("failing", ["apt-get", "fwupdmgr"])
def test_the_os_update_line_fails_when_apt_fails_and_only_then(provisioner, tmp_path, failing):
    # The line runs in a shell whose PATH holds only stand-ins: an apt that fails must fail the
    # step, a firmware tool with nothing to do (exit 2) must not.
    stubs = tmp_path / "stubs"
    stubs.mkdir()
    (stubs / "sh").symlink_to("/bin/sh")
    for tool, code in (("apt-get", 100), ("fwupdmgr", 2)):
        (stubs / tool).write_text(
            f"#!/bin/sh\nexit {code if tool == failing else 0}\n", encoding="utf-8"
        )
        (stubs / tool).chmod(0o755)

    class Shell(Session):
        def sudo(self, line, password):
            self.ran.append(line)
            if "dist-upgrade" not in line:
                return subprocess.CompletedProcess([], 0, "", "")
            return subprocess.run(
                ["/bin/sh", "-c", line], env={"PATH": str(stubs)}, capture_output=True, check=False
            )

    provisioner.options["os_update"] = True
    session = Shell()
    provisioner._wait_for_ssh = lambda session: False
    provisioner._step_os_update("node-b", session)
    assert ("systemctl reboot" in session.ran) is (failing == "fwupdmgr")


def test_an_os_update_stops_a_running_server_and_fails_when_the_machine_does_not_come_back(
    provisioner, monkeypatch
):
    provisioner.options["os_update"] = True
    provisioner.results["node-b"]["probe"] = {"admin": "1"}
    monkeypatch.setattr(NodeProvisioner, "_wait_for_ssh", lambda self, session: False)
    session = Session()
    assert provisioner._step_os_update("node-b", session) is False
    assert session.ran[0] == "server stop" and session.ran[-2:] == ["systemctl reboot", "close"]
    assert "reboots.json" in session.commands[0] and '"update"' in session.commands[0]
    assert (
        provisioner.results["node-b"]["reason"] == "the machine did not come back after the reboot"
    )


def test_an_os_update_probes_the_machine_again_after_the_reboot(provisioner, monkeypatch):
    provisioner.options["os_update"] = True
    monkeypatch.setattr(NodeProvisioner, "_wait_for_ssh", lambda self, session: True)
    monkeypatch.setattr(NodeProvisioner, "_step_probe", lambda self, host, session: "probed")
    assert provisioner._step_os_update("node-b", Session()) == "probed"
    assert "OS and firmware updated" in provisioner.results["node-b"]["done"][-1]


@pytest.mark.parametrize("body", [b"[1]", b'{"data": ["org/model"]}', b'{"data": {"id": "x"}}'])
def test_a_model_list_of_the_wrong_shape_serves_nothing(provisioner, web, body):
    # The node's server answers over the network: a shape other than OpenAI's used to raise out of
    # the whole provisioning run.
    web.answers[MODELS] = body
    assert provisioner._served_model("node-b", 8000) is None


@pytest.mark.parametrize("body", [b"[]", b'"ok"'])
def test_a_completion_of_the_wrong_shape_is_not_verified(provisioner, web, body):
    web.answers[CHAT] = body
    assert provisioner._verify("node-b", 8000, "org/model") != "ok"


@pytest.fixture
def lan_node(monkeypatch):
    """A node's model server and search on a real loopback port; yields the port."""

    class Node(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self._answer({"data": [{"id": "org/model"}]})

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self._answer({"choices": [{}]})

        def _answer(self, body):
            data = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Node) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        monkeypatch.setattr(node_provisioner, "SEARXNG_PORT", server.server_port)
        # urllib keeps its first default opener, with the proxies of that moment.
        monkeypatch.setattr(urllib.request, "_opener", None)
        for name in ("http_proxy", "HTTP_PROXY", "no_proxy", "NO_PROXY"):
            monkeypatch.delenv(name, raising=False)
        try:
            yield server.server_port
        finally:
            server.shutdown()
            thread.join()


def test_a_node_on_the_lan_is_asked_and_verified(provisioner, lan_node):
    assert provisioner._served_model("127.0.0.1", lan_node) == "org/model"
    assert provisioner._verify("127.0.0.1", lan_node, "org/model") == "ok"


def test_served_model_and_verify_bypass_http_proxy(provisioner, lan_node, monkeypatch):
    with socket.socket() as closed:
        closed.bind(("127.0.0.1", 0))  # bound, not listening: a proxy that refuses
        proxy = f"http://127.0.0.1:{closed.getsockname()[1]}"
        monkeypatch.setenv("http_proxy", proxy)
        monkeypatch.setenv("HTTP_PROXY", proxy)
        monkeypatch.setenv("no_proxy", "")
        monkeypatch.setenv("NO_PROXY", "")
        assert provisioner._served_model("127.0.0.1", lan_node) == "org/model"
        assert provisioner._verify("127.0.0.1", lan_node, "org/model") == "ok"


def test_an_advisor_node_skips_model_start_and_completes(provisioner, node_runs, web, monkeypatch):
    monkeypatch.setattr(NodeProvisioner, "_wait_for_model", lambda self, host, port: None)
    provisioner.results["node-b"]["probe"] = {"advisor": "1"}
    provisioner._start_and_verify("node-b")
    result = provisioner.results["node-b"]
    assert node_runs == ["info"] and web.asked == []
    assert result["state"] == "advisor" and result["complete"] is True


def _start_fails(monkeypatch):
    """`node start` exits 1 with a refusal; everything else answers `{}`."""

    def run(cls, record, operation, *args, capture=False):
        if operation == "start":
            return subprocess.CompletedProcess([], 1, "", "host memory guard refused\n")
        return subprocess.CompletedProcess([], 0, "{}", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))


@pytest.mark.xfail(strict=True, reason="bug #6770: a failed node start waits out the whole timeout")
def test_an_immediate_node_start_failure_does_not_wait_for_timeout(provisioner, web, monkeypatch):
    _start_fails(monkeypatch)
    monkeypatch.setattr(
        NodeProvisioner,
        "_wait_for_model",
        lambda self, host, port: pytest.fail("waited for a server that was never started"),
    )
    provisioner._start_and_verify("node-b")
    result = provisioner.results["node-b"]
    assert result["failed"] == "start" and result["reason"] == "host memory guard refused"
    assert result["left"] == "ragon-admin node start node-b" and result["complete"] is False


def test_a_refused_restart_of_a_server_that_still_answers_is_verified(provisioner, monkeypatch):
    _start_fails(monkeypatch)
    provisioner.options["restart"] = True
    monkeypatch.setattr(NodeProvisioner, "_served_model", lambda self, host, port: "org/model")
    monkeypatch.setattr(NodeProvisioner, "_verify", lambda self, host, port, model: "ok")
    provisioner._start_and_verify("node-b")
    assert provisioner.results["node-b"]["complete"] is True
