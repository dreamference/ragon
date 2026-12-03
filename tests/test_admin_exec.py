"""The Admin mode runner: Namespace, secrets, air gap, show command and platform (T4, T12, T17, T26, T27)."""

import argparse
import io
import json
import shlex

import pytest

from dreamference.admin import catalogue
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

# (action, inputs, the equal argument list the parser is given in the test)
EXAMPLES = [
    ("status", {}, ["status"]),
    ("node.list", {}, ["node", "list"]),
    ("server.stop", {"port": 8001}, ["server", "stop", "--port", "8001"]),
    (
        "server.start",
        {"model": "owner/name", "noGate": True, "numSpeculativeTokens": 4},
        ["server", "start", "--model", "owner/name", "--no-gate", "--num-speculative-tokens", "4"],
    ),
    ("model.download", {"all": True}, ["model", "download", "--all"]),
    ("night.pause", {"for": "2h"}, ["night", "pause", "--for", "2h"]),
    ("gmail.read", {"id": "abc123"}, ["gmail", "read", "abc123"]),
]


def parsed(argv: list[str]) -> argparse.Namespace:
    return DreamferenceCLIController.build_parser().parse_args(argv)


@pytest.mark.parametrize(("action", "inputs", "argv"), EXAMPLES)
def test_t4_the_namespace_equals_the_parsers_own(action, inputs, argv):
    assert vars(AdminRunner.build_namespace(action, inputs)) == vars(parsed(argv))


def test_t4_every_wired_action_with_no_inputs_matches_the_parser_defaults():
    checked = 0
    parser = DreamferenceCLIController.build_parser()
    for action, entry in catalogue.load_catalogue()["actions"].items():
        required = [f for f, kind in entry["inputs"].items() if not str(kind).endswith("?")]
        if required or not AdminRunner.wired(action, {}):
            continue
        try:
            expected = vars(parser.parse_args(action.split(".")))
        except SystemExit:
            continue  # the parser itself needs an argument the catalogue marks optional
        assert vars(AdminRunner.build_namespace(action, {})) == expected, action
        checked += 1
    assert checked > 10


def test_t4_no_argument_string_is_built(monkeypatch):
    seen = {}
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: seen.update(ns=ns))
    out = AdminRunner.run(
        {"action": "server.stop", "inputs": {"port": 8001}}, platform="linux", airgapped=False
    )
    assert out["ok"] is True
    assert seen["ns"].port == 8001


def run(monkeypatch, action, inputs, **kw):
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: None)
    return AdminRunner.run({"action": action, "inputs": inputs}, **kw)


def test_t12_secrets_and_once_stay_out_of_every_recorded_place(monkeypatch):
    recorded = {}

    def command(namespace):
        recorded["argv"] = list(__import__("sys").argv)
        recorded["ns"] = namespace
        print(f"token {namespace.hf_token} accepted")
        AdminRunner.emit_once("code", "ONCE-VALUE-77")
        print("the code is ONCE-VALUE-77")

    monkeypatch.setattr(AdminRunner, "_call_command", command)
    out = AdminRunner.run(
        {"action": "server.start", "inputs": {"hfToken": "hf_SECRET_9", "noGate": True}},
        platform="linux",
        airgapped=False,
    )
    assert recorded["ns"].hf_token == "hf_SECRET_9"  # the function gets it as a value
    assert "hf_SECRET_9" not in " ".join(recorded["argv"])
    wire = json.dumps({k: v for k, v in out.items() if k != "once"})
    assert "hf_SECRET_9" not in wire and "ONCE-VALUE-77" not in wire
    assert out["once"] == {"code": "ONCE-VALUE-77"}
    assert "<secret>" in " ".join(out["log"])
    shown = AdminRunner.run(
        {"op": "show", "action": "server.start", "inputs": {"hfToken": "hf_SECRET_9"}},
        airgapped=False,
    )
    assert "hf_SECRET_9" not in json.dumps(shown)


def test_t12_a_failure_names_no_message_and_drops_once(monkeypatch):
    def command(namespace):
        AdminRunner.emit_once("code", "LEAK")
        raise RuntimeError("boom hf_X")

    monkeypatch.setattr(AdminRunner, "_call_command", command)
    out = AdminRunner.run(
        {"action": "server.stop", "inputs": {}}, platform="linux", airgapped=False
    )
    assert out["ok"] is False and out["once"] == {}
    assert "boom" not in json.dumps(out)


def test_t17_every_net_action_is_refused_on_an_air_gapped_node(monkeypatch):
    called = []
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: called.append(ns))
    actions = catalogue.load_catalogue()["actions"]
    net = [a for a, e in actions.items() if e["network"] and "planned" not in e]
    assert len(net) > 20
    for action in net:
        inputs = {
            f: _sample(k) for f, k in actions[action]["inputs"].items() if not str(k).endswith("?")
        }
        out = AdminRunner.run(
            {"action": action, "inputs": inputs}, platform="linux", airgapped=True
        )
        if out.get("refused") == "inputs":
            continue  # a sample the checks refuse says nothing about the rule
        assert out["refused"] == "airgapped", action
    assert called == []


def test_t17_the_level_of_the_node_decides_when_not_given(monkeypatch):
    monkeypatch.setattr(AdminRunner, "airgap_level", classmethod(lambda cls: "on"))
    out = run(monkeypatch, "update.check", {}, platform="linux")
    assert out["refused"] == "airgapped"
    monkeypatch.setattr(AdminRunner, "airgap_level", classmethod(lambda cls: "off"))
    assert run(monkeypatch, "update.check", {}, platform="linux").get("refused") is None


def _sample(kind):
    if isinstance(kind, list):
        return kind[0]
    kind = str(kind).rstrip("?")
    return {
        "bool": True,
        "port": 8001,
        "model": "owner/name",
        "secret": "s3cret",
        "duration": "1h",
    }.get(kind, "x" if kind.startswith(("text", "pick", "name")) else 1)


@pytest.mark.parametrize(("action", "inputs", "argv"), EXAMPLES[2:6])
def test_t26_the_shown_command_parses_to_the_same_namespace(action, inputs, argv):
    text = AdminRunner.show_command(action, inputs)
    assert text.startswith("ragon-admin ")
    words = shlex.split(text)[1:]
    assert vars(parsed(words)) == vars(parsed(argv))


def test_t26_secrets_are_placeholders_and_the_page_runs_the_typed_action():
    inputs = {"hfToken": "hf_SECRET_9", "noGate": True}
    text = AdminRunner.show_command("server.start", inputs)
    assert "hf_SECRET_9" not in text and "<secret>" in text
    expected = vars(
        AdminRunner.build_namespace("server.start", {"hfToken": "<secret>", "noGate": True})
    )
    assert vars(parsed(shlex.split(text)[1:])) == expected


def test_t26_the_runner_answers_show_without_running(monkeypatch):
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: pytest.fail("ran"))
    out = AdminRunner.run({"op": "show", "action": "node.list", "inputs": {}})
    assert out["fields"]["command"] == "ragon-admin node list"


@pytest.mark.parametrize("platform", ["win32", "darwin"])
def test_t27_a_platform_that_cannot_do_it_gets_a_greyed_answer(monkeypatch, platform):
    for action in ("server.start", "host.setup", "host.root-helper.install"):
        inputs = {
            f: _sample(k)
            for f, k in catalogue.load_catalogue()["actions"][action]["inputs"].items()
            if not str(k).endswith("?")
        }
        out = run(monkeypatch, action, inputs, platform=platform, airgapped=False)
        assert out["ok"] is False and out["greyed"] is True and out["reason"]
        assert "Windows" in out["reason"] or "macOS" in out["reason"]
    assert run(monkeypatch, "node.list", {}, platform=platform, airgapped=False)["ok"] is True


def test_t27_every_catalogue_action_gets_an_answer_never_a_hole(monkeypatch):
    actions = catalogue.load_catalogue()["actions"]
    for action, entry in actions.items():
        inputs = {f: _sample(k) for f, k in entry["inputs"].items() if not str(k).endswith("?")}
        out = run(monkeypatch, action, inputs, platform="win32", airgapped=False)
        assert {"ok", "summary", "fields", "log", "once"} <= set(out), action


def test_planned_and_unwired_actions_are_greyed(monkeypatch):
    out = run(monkeypatch, "node.drain", {"name": "n1"}, platform="linux", airgapped=False)
    assert out["greyed"] is True and "SINGLE_ENDPOINT" in out["reason"]
    out = run(monkeypatch, "alerts.list", {}, platform="linux", airgapped=False)
    assert out["greyed"] is True


def test_refusals_name_no_value(monkeypatch):
    out = run(monkeypatch, "server.stop", {"port": "SECRETISH"}, platform="linux")
    assert out["refused"] == "inputs" and "SECRETISH" not in json.dumps(out)
    assert run(monkeypatch, "no.such", {}, platform="linux")["refused"] == "unknown_action"


def test_dashboard_summary_reads_the_node(monkeypatch):
    out = AdminRunner.run(
        {"action": "dashboard.summary", "inputs": {}}, platform="linux", airgapped=False
    )
    assert out["ok"] is True
    assert {"nodeId", "version", "platform", "airgapped", "disk", "problems"} <= set(out["fields"])


def test_main_reads_one_request_and_writes_one_answer():
    sink = io.StringIO()
    code = AdminRunner.main(
        io.StringIO(json.dumps({"action": "dashboard.summary", "inputs": {}})), sink
    )
    assert code == 0 and json.loads(sink.getvalue())["ok"] is True
    sink = io.StringIO()
    assert AdminRunner.main(io.StringIO("not json"), sink) == 0
    assert json.loads(sink.getvalue())["refused"] == "request"


def test_the_hidden_command_dispatches_to_the_runner(monkeypatch):
    monkeypatch.setattr(
        "sys.stdin", io.StringIO(json.dumps({"action": "dashboard.summary", "inputs": {}}))
    )
    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(["admin-exec"])
    assert stop.value.code == 0
