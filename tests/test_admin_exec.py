"""The Admin mode runner: Namespace, secrets, air gap, show command and platform (T4, T12, T17, T26, T27)."""

import argparse
import io
import json
import shlex
import sqlite3
import time
from pathlib import Path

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


def test_dashboard_summary_metrics_and_tags_from_local_state():
    from dreamference.node.node_identity import NodeIdentity

    now = int(time.time())
    home = Path.home()
    node_id = NodeIdentity.ensure()

    admin_dir = home / ".local/share/dreamference/admin"
    admin_dir.mkdir(parents=True, exist_ok=True)
    (admin_dir / "backup-status.json").write_text(
        json.dumps({"state": "failed", "when": "2026-12-04", "detail": "share full"}),
        encoding="utf-8",
    )
    (admin_dir / "update-status.json").write_text(
        json.dumps({"state": "failed", "detail": "checksum"}),
        encoding="utf-8",
    )
    (home / ".ragon").mkdir(parents=True, exist_ok=True)
    (home / ".ragon/chat.toml").write_text("enabled = true\n", encoding="utf-8")

    db_path = home / ".local/share/dreamference/monitor/node/monitor.sqlite"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    with sqlite3.connect(db_path) as conn:
        conn.execute(
            "CREATE TABLE samples(ts INTEGER NOT NULL, item TEXT NOT NULL, "
            "state TEXT NOT NULL, rank INTEGER NOT NULL, detail TEXT NOT NULL, vals TEXT NOT NULL)"
        )
        conn.execute(
            "CREATE TABLE metrics(ts INTEGER PRIMARY KEY, sessions REAL, tokens_per_sec REAL, "
            "mem_used_bytes INTEGER, mem_total_bytes INTEGER, temp_c REAL, "
            "disk_used_bytes INTEGER, disk_total_bytes INTEGER, watts REAL)"
        )
        conn.executemany(
            "INSERT INTO samples VALUES (?, ?, ?, ?, ?, ?)",
            [
                (now, "liveness", "ok", 0, "up", "{}"),
                (
                    now,
                    "server",
                    "ok",
                    0,
                    "ready",
                    json.dumps({"model": "qwen3.8-27b-nvfp4-dflash2", "sessions": 3}),
                ),
                (now, "gpu", "ok", 0, "GB10", json.dumps({"name": "NVIDIA GB10", "in_use": True})),
                (now, "psi", "degraded", 2, "memory stall", "{}"),
            ],
        )
        conn.executemany(
            "INSERT INTO metrics VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            [
                (now - 600, 2.0, 41.5, 80 * 10**9, 128 * 10**9, 52.0, 400 * 10**9, 10**12, 74.0),
                (now - 60, 3.0, 44.0, 86 * 10**9, 128 * 10**9, 55.0, 401 * 10**9, 10**12, 79.0),
            ],
        )

    lists = {"node.list": [node_id]}
    tag_out = AdminRunner.run(
        {"action": "fleet.tag.set", "inputs": {"node": node_id, "tag": "canary"}},
        lists=lists,
        platform="linux",
        airgapped=False,
    )
    assert tag_out["ok"] is True and tag_out["fields"]["tags"] == ["canary"]

    summary = AdminRunner.run(
        {"action": "dashboard.summary", "inputs": {}}, platform="linux", airgapped=False
    )
    assert summary["ok"] is True
    fields = summary["fields"]
    assert fields["nodeId"] == node_id
    assert fields["up"] is True
    assert fields["serverUp"] is True
    assert fields["model"] == "qwen3.8-27b-nvfp4-dflash2"
    assert fields["sessions"] == 3
    assert fields["gpu"] == {"name": "NVIDIA GB10", "inUse": True}
    assert fields["temperatureC"] == 55.0
    assert fields["watts"] == 79.0
    assert fields["lastBackup"]["state"] == "failed"
    assert fields["bridges"]["telegram"] is True
    assert fields["tags"] == ["canary"]
    assert len(fields["history"]) >= 1
    problem_kinds = {item["kind"] for item in fields["problems"]}
    assert {"memory-pressure", "backup-failed", "update-failed"} <= problem_kinds

    hist = AdminRunner.run(
        {
            "action": "metrics.history",
            "inputs": {"node": node_id, "period": "24h", "kinds": ["sessions", "watts"]},
        },
        lists=lists,
        platform="linux",
        airgapped=False,
    )
    assert hist["ok"] is True
    series = hist["fields"]["series"]
    assert len(series) >= 1
    assert set(series[-1]) == {"ts", "sessions", "watts"}

    rm_out = AdminRunner.run(
        {"action": "fleet.tag.remove", "inputs": {"node": node_id, "tag": "canary"}},
        lists=lists,
        platform="linux",
        airgapped=False,
    )
    assert rm_out["ok"] is True and rm_out["fields"]["tags"] == []
    rm_missing = AdminRunner.run(
        {"action": "fleet.tag.remove", "inputs": {"node": node_id, "tag": "canary"}},
        lists=lists,
        platform="linux",
        airgapped=False,
    )
    assert rm_missing["ok"] is False
