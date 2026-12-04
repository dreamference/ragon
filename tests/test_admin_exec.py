"""The Admin mode runner: Namespace, secrets, air gap, show command and platform (T4, T12, T17, T26, T27)."""

import argparse
import io
import json
import shlex

import pytest

from dreamference.admin import catalogue
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController


@pytest.fixture(autouse=True)
def _no_wired_steps_leak(monkeypatch):
    """`wire_here` registers into a class attribute; each test starts with none registered."""
    from dreamference.node.move_primary import MovePrimary

    monkeypatch.setattr(MovePrimary, "WIRED", {})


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


@pytest.mark.parametrize("ok", [True, False])
def test_admin_exec_delivers_one_time_results_from_a_long_action(monkeypatch, ok):
    qr, code = "planted-pairing-qr", "planted-pairing-code"

    def setup(inputs):
        AdminRunner.emit_once("code", code)
        print(f"Pairing values: {qr} {code}")
        return {
            "ok": ok,
            "summary": f"Pairing code: {code}",
            "fields": {"preview": [qr]},
            "once": {"qr": {"value": qr}},
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, "signal.setup", setup)
    monkeypatch.setattr(AdminRunner, "platform_name", lambda: "linux")
    monkeypatch.setattr(AdminRunner, "airgap_level", lambda: "off")
    request = {
        "action": "signal.setup",
        "inputs": {"voice": False, "refresh": False, "dryRun": False},
    }
    sink = io.StringIO()

    assert AdminRunner.main(io.StringIO(json.dumps(request)), sink) == 0
    answer = json.loads(sink.getvalue())
    assert answer["ok"] is ok
    assert answer.pop("once") == ({"code": code, "qr": {"value": qr}} if ok else {})
    public = json.dumps(answer)
    assert qr not in public and code not in public
    assert answer["log"] == ["Pairing values: <secret> <secret>"]


def test_emitting_a_one_time_value_requires_an_inline_caller():
    with pytest.raises(RuntimeError, match="requires a synchronous one-time result") as error:
        AdminRunner.emit_once("code", "planted-pairing-code")
    assert "planted-pairing-code" not in str(error.value)


def test_signal_setup_without_a_structured_handler_is_greyed_out(monkeypatch):
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: pytest.fail("ran"))
    answer = AdminRunner.run(
        {"action": "signal.setup", "inputs": {"voice": False, "refresh": False, "dryRun": False}},
        platform="linux",
        airgapped=False,
    )
    assert answer["greyed"] is True and answer["once"] == {}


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


def _t4_sample(kind):
    kind = str(kind).rstrip("?")
    if kind == "secret":
        return "<secret>"
    if kind.startswith("one:"):
        return kind.removeprefix("one:").split("|")[0]
    if kind.startswith("list:"):
        return [_t4_sample(kind.removeprefix("list:"))]
    if kind == "bool":
        return True
    if kind == "port" or kind.startswith("int"):
        return _sample(kind)
    return "x"


def _sample_inputs(entry):
    return {f: _t4_sample(k) for f, k in entry["inputs"].items()}


def test_every_wired_action_builds_what_the_shown_command_parses():
    """T4 over the whole catalogue, not seven examples."""
    from dreamference.admin.catalogue import AdminRefusalError

    checked, refused, mismatched = 0, [], []
    for action, entry in catalogue.load_catalogue()["actions"].items():
        inputs = _sample_inputs(entry)
        if not AdminRunner.wired(action, inputs):
            continue
        try:
            built = vars(AdminRunner.build_namespace(action, inputs))
        except AdminRefusalError:
            refused.append(action)
            continue
        try:
            text = AdminRunner.show_command(action, inputs)
            expected = vars(
                DreamferenceCLIController.build_parser().parse_args(shlex.split(text)[1:])
            )
        except SystemExit:
            mismatched.append(action + " (parser refuses the shown text)")
            continue
        if built != expected:
            mismatched.append(action)
        checked += 1
    assert mismatched == []
    # Refused on purpose: the catalogue lacks a required input (node.add `name`, forge.password
    # `show`), the parser takes a text where the catalogue has a bool (night.every.add `test`,
    # swe-bench.run `compat`), or the sample is no choice of the parser's own list.
    assert set(refused) <= {
        "node.add",
        "forge.password",
        "night.every.add",
        "swe-bench.run",
        "server.start",
        "matrix.start",
        "node.provision",
        "swe-bench.pin-images",
        "adapter.train",
    }, refused
    assert checked > 60, (checked, refused)


def test_matrix_push_on_is_a_state_and_night_every_task_is_a_list():
    on = AdminRunner.build_namespace("matrix.push", {"on": True})
    off = AdminRunner.build_namespace("matrix.push", {"on": False})
    assert (on.state, off.state) == ("on", "off")
    task = AdminRunner.build_namespace(
        "night.every.add", {"task": "fix the bug", "daily": True, "test": False}
    )
    assert " ".join(task.task) == "fix the bug"


def test_a_pick_without_a_list_is_refused_and_choices_are_enforced(monkeypatch):
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: pytest.fail("ran"))
    out = AdminRunner.run(
        {"action": "server.start", "inputs": {"dockerImage": "--privileged"}},
        platform="linux",
        airgapped=False,
    )
    assert out["ok"] is False and out["refused"] == "inputs"
    out = AdminRunner.run(
        {"action": "server.start", "inputs": {"engine": "zzz"}}, platform="linux", airgapped=False
    )
    assert out["ok"] is False and out["refused"] == "inputs"


def test_a_child_process_writing_to_fd_1_is_captured_and_scrubbed(monkeypatch, capfd):
    import subprocess

    def command(namespace):
        subprocess.run(["echo", "token hf_CHILDSECRET_1"], check=False)

    monkeypatch.setattr(AdminRunner, "_call_command", command)
    out = AdminRunner.run(
        {"action": "server.start", "inputs": {"hfToken": "hf_CHILDSECRET_1"}},
        platform="linux",
        airgapped=False,
    )
    assert "hf_CHILDSECRET_1" not in json.dumps(out)
    assert "<secret>" in " ".join(out["log"])
    assert "hf_CHILDSECRET_1" not in capfd.readouterr().out


def test_a_multi_line_secret_is_scrubbed_whole(monkeypatch):
    pem = "-----BEGIN\nABCDEFSECRETLINE\n-----END"
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: print(pem))
    monkeypatch.setattr(AdminRunner, "handler", classmethod(lambda cls, a: None))
    monkeypatch.setattr(AdminRunner, "build_namespace", classmethod(lambda cls, a, i: None))
    text = AdminRunner._clean(pem + "\nafter", [pem])
    assert "ABCDEFSECRETLINE" not in json.dumps(text)


def test_an_action_that_prints_a_secret_is_greyed_until_it_has_a_result_function(monkeypatch):
    from dreamference.admin.runner import NO_SECRET_OUTPUT, SECRET_OUTPUT

    actions = catalogue.load_catalogue()["actions"]
    no_key = {a for a, e in actions.items() if e.get("noKey")}
    assert no_key <= SECRET_OUTPUT | NO_SECRET_OUTPUT
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: pytest.fail("ran"))
    for action in SECRET_OUTPUT:
        if "planned" in actions[action]:
            continue
        inputs = {
            f: _sample(k) for f, k in actions[action]["inputs"].items() if not str(k).endswith("?")
        }
        out = AdminRunner.run(
            {"action": action, "inputs": inputs}, platform="linux", airgapped=False
        )
        assert out["ok"] is False and out["once"] == {}, action
        assert out.get("greyed") or out.get("refused"), action


def test_the_api_key_input_never_reaches_the_command(monkeypatch):
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: pytest.fail("ran"))
    out = AdminRunner.run(
        {"action": "server.start", "inputs": {"apiKey": "sk_APIKEYVALUE"}},
        platform="linux",
        airgapped=False,
    )
    assert out["ok"] is False and out["refused"] == "inputs"
    assert "sk_APIKEYVALUE" not in json.dumps(out)


def test_a_list_pick_without_its_list_is_refused(monkeypatch):
    # Review round 2, BLOCKING 1: `list:pick:` inputs get the same no-list refusal as `pick:`.
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: pytest.fail("ran"))
    out = AdminRunner.run(
        {"action": "node.migrate", "inputs": {"secondary": ["node-b"]}},
        platform="linux",
        airgapped=False,
    )
    assert out["ok"] is False and out["refused"] == "inputs"


def test_actions_that_print_a_generated_secret_are_on_the_secret_output_list():
    # Review round 2, BLOCKING 2: the list is checked by name, not derived from `noKey`
    # (matrix.add-user prints the password it generates and is not a noKey action).
    from dreamference.admin.runner import SECRET_OUTPUT

    printed_secrets = {
        "node.join-code",
        "node.user.invite",
        "node.user.key",
        "node.user.reset",
        "node.service-key.rotate",
        "remote.code",
        "chat.telegram.pair",
        "signal.pair-code",
        "chat.pair-code",
        "forge.password",
        "admin.key.mint",
        "matrix.add-user",
    }
    assert printed_secrets <= SECRET_OUTPUT


# ---- node steps (row A30 wiring): carried by the hop, never paged


def test_node_steps_are_not_catalogue_actions():
    from dreamference.node.move_primary import NODE_STEPS

    actions = catalogue.load_catalogue()["actions"]
    assert not [step for step in NODE_STEPS if step in actions]
    assert AdminRunner.node_step("node.primary") is None


def test_a_node_step_runs_its_move_primary_function(monkeypatch):
    seen = []

    def fake(cls, action, inputs):
        seen.append((action, dict(inputs)))
        return {"ok": False, "summary": "no", "refused": "kept"}

    monkeypatch.setattr("dreamference.node.move_primary.MovePrimary.node_step", classmethod(fake))
    answer = AdminRunner.run({"action": "move-primary.check", "inputs": {"jwtKey": "k"}})
    assert answer == {"ok": False, "summary": "no", "refused": "kept"}
    assert seen == [("move-primary.check", {"jwtKey": "k"})]


@pytest.mark.parametrize("raised", [OSError(28, "No space left"), PermissionError("x")])
def test_a_node_step_that_raises_answers_failed(monkeypatch, raised):
    def fake(cls, action, inputs):
        raise raised

    monkeypatch.setattr("dreamference.node.move_primary.MovePrimary.node_step", classmethod(fake))
    answer = AdminRunner.run({"action": "move-primary.snapshot", "inputs": {}})
    assert answer == {"ok": False, "summary": "The action failed."}


def test_a_node_step_has_no_show_command():
    answer = AdminRunner.run({"op": "show", "action": "move-primary.check", "inputs": {}})
    assert answer["ok"] is False and answer["refused"] == "request"


def test_only_a_node_step_may_pass_one_mib(monkeypatch):
    monkeypatch.setattr(
        "dreamference.node.move_primary.MovePrimary.node_step",
        classmethod(lambda cls, action, inputs: {"ok": True, "size": len(inputs["accounts"])}),
    )
    big = "A" * (2 * 1024 * 1024)
    sink = io.StringIO()
    request = {"action": "move-primary.accounts-take", "inputs": {"accounts": big}}
    AdminRunner.main(io.StringIO(json.dumps(request)), sink)
    assert json.loads(sink.getvalue()) == {"ok": True, "size": len(big)}
    sink = io.StringIO()
    request = {"action": "dashboard.summary", "inputs": {"x": big}}
    AdminRunner.main(io.StringIO(json.dumps(request)), sink)
    assert json.loads(sink.getvalue())["refused"] == "request"


def test_a_request_past_the_step_cap_is_refused_unread(monkeypatch):
    monkeypatch.setattr("dreamference.node.move_primary.MAX_STEP_BYTES", 64)
    sink = io.StringIO()
    request = {"action": "move-primary.accounts-take", "inputs": {"accounts": "A" * 100}}
    AdminRunner.main(io.StringIO(json.dumps(request)), sink)
    answer = json.loads(sink.getvalue())
    assert answer["ok"] is False and answer["refused"] == "request"


def test_admin_exec_refuses_a_large_request_of_many_containers_unparsed(monkeypatch):
    from dreamference.admin import runner as runner_module

    def never(*_args, **_kwargs):
        raise AssertionError("parsed")

    body = "[" + "{}," * 400_000 + "{}]"
    request = json.dumps({"action": "move-primary.check", "inputs": {"x": body}})
    monkeypatch.setattr(runner_module.json, "loads", never)
    assert len(request) > 1024 * 1024
    out = io.StringIO()
    assert AdminRunner.main(io.StringIO(request), out) == 0
    monkeypatch.undo()
    assert json.loads(out.getvalue())["refused"] == "request"


def test_admin_exec_cap_counts_bytes(monkeypatch):
    monkeypatch.setattr("dreamference.node.move_primary.MAX_STEP_BYTES", 2 * 1024 * 1024)
    request = json.dumps(
        {"action": "move-primary.check", "inputs": {"x": "\U0001f600" * 600_000}},
        ensure_ascii=False,
    )
    data = io.BytesIO(request.encode("utf-8"))
    out = io.StringIO()
    stream = io.TextIOWrapper(data, encoding="utf-8")
    assert AdminRunner.main(stream, out) == 0
    assert data.tell() == 2 * 1024 * 1024 + 1
    assert json.loads(out.getvalue())["refused"] == "request"


def test_t15_labs_are_all_off_by_default_and_say_effect_and_rollback(monkeypatch, tmp_path):
    from dreamference.config.config_path_resolver import ConfigPathResolver

    monkeypatch.setattr(
        ConfigPathResolver, "user_path", classmethod(lambda cls: tmp_path / "config.toml")
    )
    out = run(monkeypatch, "labs.list", {}, platform="linux")
    switches = out["fields"]["switches"]
    assert out["ok"] and switches
    assert all(s["on"] is False and s["effect"] and s["rollback"] for s in switches)
    assert "diffusion_sidecar" in {s["name"] for s in switches}


def labs_request(action, inputs):
    sink = io.StringIO()
    request = io.StringIO(json.dumps({"action": action, "inputs": inputs}))
    assert AdminRunner.main(request, sink) == 0
    return json.loads(sink.getvalue())


def test_t15_labs_set_persists_and_labs_list_reads_it_back(monkeypatch, tmp_path):
    from dreamference.config.config_path_resolver import ConfigPathResolver
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_DIFFUSION_MODEL_ALIAS,
        ModelMatrixRegistry,
    )

    path = tmp_path / "config.toml"
    path.write_text("[night]\nbest_of = 2\n")
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: path))
    assert not ModelMatrixRegistry.is_offered(DEFAULT_DIFFUSION_MODEL_ALIAS)
    for on in (True, False):
        out = labs_request("labs.set", {"switch": "diffusion_sidecar", "on": on})
        assert out["ok"] and out["summary"].startswith("Switched on" if on else "Switched off")
        listed = labs_request("labs.list", {})["fields"]["switches"]
        assert [s["on"] for s in listed if s["name"] == "diffusion_sidecar"] == [on]
        assert ModelMatrixRegistry.is_offered(DEFAULT_DIFFUSION_MODEL_ALIAS) is on
    assert "[night]\nbest_of = 2" in path.read_text()


@pytest.mark.parametrize(
    ("name", "on"), [("nope", True), ("diffusion_sidecar", "true"), ("diffusion_sidecar", 1)]
)
def test_t15_labs_set_refuses_unlisted_switches_and_non_booleans(monkeypatch, tmp_path, name, on):
    from dreamference.config.config_path_resolver import ConfigPathResolver

    path = tmp_path / "config.toml"
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: path))
    out = labs_request("labs.set", {"switch": name, "on": on})
    assert not out["ok"] and out["refused"] == "inputs"
    assert not path.exists()


def test_t15_invalid_labs_config_fails_closed_and_is_not_overwritten(monkeypatch, tmp_path):
    from dreamference.config.config_path_resolver import ConfigPathResolver
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

    path = tmp_path / "config.toml"
    broken = "[labs\ndiffusion_sidecar = true\n"
    path.write_text(broken)
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: path))
    assert ModelMatrixRegistry.diffusion_enabled() is False
    assert labs_request("labs.list", {})["ok"] is False
    assert labs_request("labs.set", {"switch": "diffusion_sidecar", "on": True})["ok"] is False
    assert path.read_text() == broken
