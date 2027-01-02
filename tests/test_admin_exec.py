"""The Admin mode runner: Namespace, secrets, air gap, show command and platform (T4, T12, T17, T26, T27)."""

import argparse
import io
import json
import re
import shlex
import shutil
import sqlite3
import sys
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.admin import catalogue
from dreamference.admin.backups import AdminBackups
from dreamference.admin.runner import ALWAYS_ON, AdminRunner
from dreamference.admin.update_power_actions import AdminUpdatePowerActions
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

try:
    from dreamference.audit.egress_audit import EgressAudit
except ImportError:
    EgressAudit = None  # type: ignore[assignment,misc]


@pytest.fixture(autouse=True)
def _no_node_of_this_machine(monkeypatch, tmp_path):
    """A node installed here is not the test's: Windows looks for one in `%ProgramData%` (#3479)."""
    monkeypatch.setenv("PROGRAMDATA", str(tmp_path / "ProgramData"))


@pytest.fixture(autouse=True)
def _no_wired_steps_leak(monkeypatch):
    """`wire_here` registers into a class attribute; each test starts with none registered."""
    from dreamference.node.move_primary import MovePrimary

    monkeypatch.setattr(MovePrimary, "WIRED", {})


@pytest.fixture(autouse=True)
def messenger_systemd(monkeypatch, tmp_path):
    """Provide an isolated systemd unit store for dashboard reads."""
    if EgressAudit is None:
        return
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", str(tmp_path))
    monkeypatch.setattr(EgressAudit, "_unit_enabled", lambda _unit, *, user: False)


@pytest.fixture(autouse=True)
def isolate_sidecar_probes(monkeypatch):
    """Keep default tests off the host's live Docker sidecars unless a test sets its own stub."""
    monkeypatch.setattr(
        AdminRunner,
        "_sidecar_container_info",
        classmethod(lambda cls, _container: ("", None)),
    )
    monkeypatch.setattr(
        AdminRunner,
        "_searxng_engine_counts",
        classmethod(
            lambda cls, _running: {
                "healthyEngines": None,
                "suspendedEngines": None,
                "failingEngines": None,
            }
        ),
    )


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
            switches = [f"--{switch}" for switch in ALWAYS_ON.get(action, ())]
            expected = vars(parser.parse_args([*action.split("."), *switches]))
        except SystemExit:
            continue  # the parser itself needs an argument the catalogue marks optional
        expected.update(dict.fromkeys(ALWAYS_ON.get(action, ()), True))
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
    # No real release feed: a build host without a route to it would refuse as unavailable.
    monkeypatch.setattr(
        AdminUpdatePowerActions,
        "_fetch_latest_release",
        classmethod(lambda cls, repo: {"tag_name": "v0.0.1", "assets": []}),
    )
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
    for action in ("server.start", "host.setup", "host.root-helper.install", "backup.set"):
        inputs = (
            {"every": "day", "at": "02:30"}
            if action == "backup.set"
            else {
                f: _sample(k)
                for f, k in catalogue.load_catalogue()["actions"][action]["inputs"].items()
                if not str(k).endswith("?")
            }
        )
        out = run(monkeypatch, action, inputs, platform=platform, airgapped=False)
        assert out["ok"] is False and out["greyed"] is True and out["reason"]
        assert "Windows" in out["reason"] or "macOS" in out["reason"]
    assert run(monkeypatch, "node.list", {}, platform=platform, airgapped=False)["ok"] is True
    assert run(monkeypatch, "backup.status", {}, platform=platform, airgapped=False)["ok"] is True


def test_dashboard_reads_the_tags_fleet_wrote_without_importing_fleet(tmp_path):
    """The runner reads the tags `Fleet` wrote without importing `Fleet`.

    Same place, same parsing, in a fresh interpreter in which the fleet module is never imported,
    so the Windows runner never needs its SSH side.
    """
    import json
    import os
    import subprocess
    import sys

    pytest.importorskip("fcntl")  # Fleet.tag_set takes its lock with fcntl: POSIX only
    home = tmp_path / "home"
    home.mkdir()
    repo = str(Path(__file__).resolve().parents[1])
    env = {**os.environ, "HOME": str(home), "USERPROFILE": str(home)}
    env.pop("PYTHONPATH", None)
    seed = (
        "import sys\n"
        "sys.path.insert(0, sys.argv[1])\n"
        "from dreamference.admin.fleet import Fleet\n"
        "Fleet.tag_set('node-a', 'canary', known=['node-a'])\n"
        "Fleet.tag_set('node-a', 'edge', known=['node-a'])\n"
        "print(Fleet.tags_path())\n"
    )
    written = subprocess.run(
        [sys.executable, "-I", "-c", seed, repo],
        env=env,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    assert written.startswith(str(home))
    read = (
        "import json, sys\n"
        "sys.path.insert(0, sys.argv[1])\n"
        "from dreamference.admin.runner import AdminRunner\n"
        "tags = AdminRunner._read_fleet_tags()\n"
        "assert 'dreamference.admin.fleet' not in sys.modules\n"
        "print(json.dumps(tags))\n"
    )
    out = subprocess.run(
        [sys.executable, "-I", "-c", read, repo],
        env=env,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    assert json.loads(out) == {"node-a": ["canary", "edge"]}


def test_windows_without_fcntl_imports_runner_and_answers_actions(tmp_path):
    import json
    import os
    import subprocess
    import sys
    import textwrap
    from pathlib import Path

    win_home = tmp_path / "win-home"
    (win_home / ".config" / "dreamference" / "nodes").mkdir(parents=True)
    (win_home / ".config" / "dreamference" / "node-id").write_text("win-local\n", encoding="utf-8")
    (win_home / ".config" / "dreamference" / "nodes" / "linux-peer.json").write_text(
        json.dumps({"node": "linux-peer", "name": "spark-peer", "user": "ops", "ssh_port": 22}),
        encoding="utf-8",
    )
    script = textwrap.dedent(
        """
        import sys
        sys.modules["fcntl"] = None
        from dreamference.admin.runner import AdminRunner

        dash = AdminRunner.run(
            {"action": "dashboard.summary", "inputs": {}}, platform="win32", airgapped=False
        )
        assert dash["ok"] is True
        sched = AdminRunner.run(
            {"action": "backup.set", "inputs": {"every": "day", "at": "02:30"}},
            platform="win32",
            airgapped=False,
        )
        assert sched["ok"] is False and sched["greyed"] is True and "Windows" in sched["reason"]
        set_dest = AdminRunner.run(
            {
                "action": "backup.destination",
                "inputs": {"destination": "this-node", "passphrase": "correct horse battery"},
            },
            platform="win32",
            airgapped=False,
        )
        assert set_dest["ok"] is True
        local_now = AdminRunner.run(
            {"action": "backup.now", "inputs": {"nodes": ["win-local"]}},
            platform="win32",
            airgapped=False,
        )
        assert local_now["ok"] is True and local_now["fields"]["file"].endswith(".bak")
        assert sys.modules.get("fcntl") is None
        remote_now = AdminRunner.run(
            {"action": "backup.now", "inputs": {"nodes": ["linux-peer"]}},
            platform="win32",
            airgapped=False,
        )
        assert (
            remote_now["ok"] is False
            and remote_now["greyed"] is True
            and "Windows" in remote_now["reason"]
        )
        lists = {"node.list": ["win-local"]}
        expected_reason = AdminRunner._text("platform", platform="Windows")
        for tag_action in ("fleet.tag.set", "fleet.tag.remove"):
            tag_out = AdminRunner.run(
                {"action": tag_action, "inputs": {"node": "win-local", "tag": "canary"}},
                lists=lists,
                platform="win32",
                airgapped=False,
            )
            if sys.platform == "win32":
                # A real Windows host takes the fleet lock natively, so the tag action is answered.
                assert tag_out["ok"] is True
                continue
            assert (
                tag_out["ok"] is False
                and tag_out["greyed"] is True
                and tag_out["reason"] == expected_reason
                and tag_out["summary"] == expected_reason
            )
        # The fleet module now loads on Windows (its lock imports `fcntl` where it is taken, and the
        # tag actions above reached it and greyed from that ImportError), so it may be in sys.modules.
        summary = AdminRunner.run(
            {"action": "dashboard.summary", "inputs": {}},
            platform="win32",
            airgapped=False,
        )
        assert summary["ok"] is True
        assert isinstance(summary["fields"]["hasSource"], bool)
        assert set(summary["fields"]["sources"]) == {"codex", "desktop"}
        egress = AdminRunner.run(
            {"action": "audit.egress", "inputs": {"surface": "web"}},
            platform="win32",
            airgapped=False,
        )
        assert (
            egress["ok"] is False
            and egress["greyed"] is True
            and egress["reason"] == expected_reason
        )
        # The audit modules now load on Windows (their lock imports `fcntl` where it is taken), so
        # the dashboard may have imported egress_audit; the action itself stays greyed, above.
        """
    )
    repo = str(Path(__file__).resolve().parents[1])
    env = {
        **os.environ,
        "HOME": str(win_home),
        "USERPROFILE": str(win_home),
        "PYTHONPATH": os.pathsep.join(filter(None, [repo, os.environ.get("PYTHONPATH", "")])),
    }
    subprocess.run([sys.executable, "-B", "-c", script], env=env, check=True)
    collect_script = textwrap.dedent(
        """
        import importlib.util
        import sys
        from pathlib import Path

        sys.modules["fcntl"] = None
        path = Path(sys.argv[1])
        spec = importlib.util.spec_from_file_location("test_admin_exec", path)
        assert spec is not None and spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        assert module.EgressAudit is not None  # the audit modules load without fcntl since the lock imports it lazily
        """
    )
    subprocess.run(
        [sys.executable, "-B", "-c", collect_script, str(Path(__file__).resolve())],
        env=env,
        check=True,
    )


def test_t27_every_catalogue_action_gets_an_answer_never_a_hole(monkeypatch):
    actions = catalogue.load_catalogue()["actions"]
    for action, entry in actions.items():
        inputs = {f: _sample(k) for f, k in entry["inputs"].items() if not str(k).endswith("?")}
        out = run(monkeypatch, action, inputs, platform="win32", airgapped=False)
        assert {"ok", "summary", "fields", "log", "once"} <= set(out), action


def test_planned_and_unwired_actions_are_greyed(monkeypatch):
    out = run(monkeypatch, "node.promote", {"name": "n1"}, platform="linux", airgapped=False)
    assert out["greyed"] is True and "SINGLE_ENDPOINT" in out["reason"]
    out = run(monkeypatch, "admin.key.list", {}, platform="linux", airgapped=False)
    assert out["greyed"] is True


@pytest.mark.parametrize(
    ("route", "action", "inputs", "forge_command", "extra"),
    [
        ("forge:backup", "forge.backup", {}, "backup", {}),
        ("forge:restore", "forge.restore", {"check": True}, "restore", {"check": True}),
        ("forge:restore", "forge.restore", {"check": False}, "restore", {"check": False}),
    ],
)
def test_the_forge_backup_and_restore_routes_reach_their_command(
    monkeypatch, route, action, inputs, forge_command, extra
):
    """The forge:backup and forge:restore routes (#3328, #3333) are not greyed and reach their command."""
    rest = json.loads(
        (Path(__file__).resolve().parents[1] / "ragon-rs/web/admin-rest.json").read_text()
    )
    routes = [r for r in rest if r["id"] == action]
    assert [r["path"] for r in routes] == [f"/nodes/{{nodeId}}/{route}"]
    reached: list[argparse.Namespace] = []
    monkeypatch.setattr(AdminRunner, "_call_command", lambda ns: reached.append(ns))
    out = AdminRunner.run({"action": action, "inputs": inputs}, platform="linux", airgapped=False)
    assert out["ok"] is True and not out.get("greyed") and not out.get("refused"), out
    assert len(reached) == 1
    assert (reached[0].command, reached[0].forge_command) == ("forge", forge_command)
    for field, value in extra.items():
        assert getattr(reached[0], field) is value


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
    if isinstance(kind, list):
        return kind[0]
    kind = str(kind).rstrip("?")
    fixed = {"secret": "<secret>", "bool": True}
    if kind in fixed:
        return fixed[kind]
    if kind.startswith("one:"):
        return kind.removeprefix("one:").split("|")[0]
    if kind.startswith("list:"):
        return [_t4_sample(kind.removeprefix("list:"))]
    return _sample(kind) if kind == "port" or kind.startswith("int") else "x"


def _sample_inputs(entry):
    return {f: _t4_sample(k) for f, k in entry["inputs"].items()}


def _samples(action, entry):
    """Every input at once, but never two flags the parser refuses together."""
    inputs = _sample_inputs(entry)
    if action != "node.remove":
        return [inputs]
    return [
        {k: v for k, v in inputs.items() if k != left_out} for left_out in ("wipe", "localOnly")
    ]


def test_every_wired_action_builds_what_the_shown_command_parses():
    """T4 over the whole catalogue, not seven examples."""
    from dreamference.admin.catalogue import AdminRefusalError

    checked, refused, mismatched = 0, [], []
    samples = [
        (action, inputs)
        for action, entry in catalogue.load_catalogue()["actions"].items()
        for inputs in _samples(action, entry)
    ]
    for action, inputs in samples:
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
    # swe-bench.run `compat`), or the sample is no choice of the parser's own list. The company
    # sign-in changes run through their handlers; their CLI takes `--admin` for its second step,
    # which the API proves with step-up instead.
    assert set(refused) <= {
        "node.sso.mode",
        "node.sso.temp-password",
        "node.sso.approve-link",
        "node.sso.clear-deny",
        "node.sso.recheck.interval",
        "node.sso.recheck.confirm",
        "node.sso.recheck.release",
        "node.sso.recheck.on",
        "node.sso.recheck.off",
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
        subprocess.run([sys.executable, "-c", "print('token hf_CHILDSECRET_1')"], check=False)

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


@pytest.mark.skipif(
    EgressAudit is None or sys.platform == "win32",
    reason="the bridges are read from systemd units, which Windows has not",
)
def test_dashboard_summary_reads_enabled_primary_messengers(monkeypatch, tmp_path):
    from dreamference.node.node_settings import NodeSettings

    home = Path.home()
    monkeypatch.setattr("dreamference.admin.runner.shutil.which", lambda _: "systemctl")
    enabled = {
        ("ragon-signal@fixture.service", False),
        ("ragon-chat.service", True),
        ("ragon-matrix-proxy.socket", True),
    }
    monkeypatch.setattr(EgressAudit, "_unit_enabled", lambda unit, *, user: (unit, user) in enabled)
    wants = tmp_path / "multi-user.target.wants"
    wants.mkdir()
    (wants / "ragon-signal@fixture.service").symlink_to(tmp_path / "ragon-signal@.service")
    chat = home / ".ragon/chat"
    chat.mkdir(parents=True, exist_ok=True)
    for service in ("telegram", "discord"):
        (chat / f"{service}.json").write_text('{"token": "fixture"}', encoding="utf-8")
    (chat / "matrix.json").write_text(
        json.dumps(
            {"homeserver": "http://localhost", "user_id": "@bot:test", "access_token": "fixture"}
        ),
        encoding="utf-8",
    )

    summary = AdminRunner.run(
        {"action": "dashboard.summary", "inputs": {}}, platform="linux", airgapped=False
    )
    assert summary["ok"] is True
    assert summary["fields"]["bridges"] == {
        "signal": True,
        "telegram": True,
        "discord": True,
        "matrix": True,
    }
    enabled.remove(("ragon-chat.service", True))
    assert AdminRunner._read_bridges() == {
        "signal": True,
        "telegram": False,
        "discord": False,
        "matrix": True,
    }

    NodeSettings.set_pinned_primary("fixture-primary")
    assert AdminRunner._read_bridges() == dict.fromkeys(summary["fields"]["bridges"], False)


def test_tags_and_history_know_the_fleet_without_a_list_from_the_caller():
    """The web server sends an action's inputs alone, so the runner brings the nodes itself."""
    from dreamference.node.node_identity import NodeIdentity

    node = {"node": NodeIdentity.ensure()}
    for action, inputs, field in (
        ("fleet.tag.set", {**node, "tag": "canary"}, ("tags", ["canary"])),
        ("fleet.tag.remove", {**node, "tag": "canary"}, ("tags", [])),
        ("metrics.history", {**node, "period": "24h"}, ("series", [])),
    ):
        answer = AdminRunner.run(
            {"action": action, "inputs": inputs}, platform="linux", airgapped=False
        )
        assert answer["ok"] is True, answer
        assert answer["fields"][field[0]] == field[1]
        stranger = AdminRunner.run(
            {"action": action, "inputs": {**inputs, "node": "another-fleet"}},
            platform="linux",
            airgapped=False,
        )
        assert stranger["refused"] == "inputs", stranger


def test_dashboard_summary_metrics_and_tags_from_local_state(monkeypatch):
    from dreamference.hardware.hardware_manager import HardwareManager
    from dreamference.node.node_identity import NodeIdentity

    now = int(time.time())
    home = Path.home()
    node_id = NodeIdentity.ensure()

    admin_dir = home / ".local/share/dreamference/admin"
    admin_dir.mkdir(parents=True, exist_ok=True)
    # A backup that really fails: nobody chose a destination yet.
    failed = AdminBackups().run()
    (admin_dir / "update-status.json").write_text(
        json.dumps({"state": "failed", "detail": "checksum"}),
        encoding="utf-8",
    )
    monkeypatch.setattr(HardwareManager, "gb10_on_pci", lambda: True)
    monkeypatch.setattr(
        HardwareManager,
        "get_system_memory",
        lambda: SimpleNamespace(used_gb=86.0, total_gb=128.0, available_gb=42.0),
    )
    monkeypatch.setattr(
        "dreamference.admin.runner.shutil.disk_usage",
        lambda _: SimpleNamespace(total=1000 * 10**9, free=600 * 10**9),
    )

    db_path = home / ".local/share/dreamference/monitor/node/monitor.sqlite"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    with sqlite3.connect(db_path) as conn:
        conn.execute(
            "CREATE TABLE samples(ts INTEGER NOT NULL, item TEXT NOT NULL, "
            "state TEXT NOT NULL, rank INTEGER NOT NULL, detail TEXT NOT NULL, vals TEXT NOT NULL)"
        )
        conn.execute("CREATE INDEX samples_item_ts ON samples(item, ts)")
        conn.execute("CREATE INDEX samples_ts ON samples(ts)")
        conn.execute(
            "CREATE TABLE metrics(ts INTEGER PRIMARY KEY, sessions REAL, tokens_per_sec REAL, "
            "mem_used_bytes INTEGER, mem_total_bytes INTEGER, temp_c REAL, "
            "disk_used_bytes INTEGER, disk_total_bytes INTEGER, watts REAL)"
        )
        conn.executemany(
            "INSERT INTO samples VALUES (?, ?, ?, ?, ?, ?)",
            [
                (now - 60, "liveness", "ok", 0, "up", "{}"),
                (now - 20, "engine_health", "down", 3, "old failure", "{}"),
                (now - 5, "engine_health", "degraded", 2, "/health 200 but slow", '{"ms":1000}'),
                (
                    now - 5,
                    "models",
                    "ok",
                    0,
                    "ready",
                    json.dumps({"ids": ["qwen3.8-27b-nvfp4-dflash2"]}),
                ),
                (
                    now - 5,
                    "engine_counters",
                    "ok",
                    0,
                    "ready",
                    '{"sessions":8,"num_running_reqs":3}',
                ),
                (now - 5, "gpu_errors", "ok", 0, "no errors", "{}"),
                (now - 120, "disk:/test", "degraded", 2, "sample disk full", "{}"),
                (now - 49 * 3600, "disk:/expired", "down", 3, "expired", "{}"),
                (now, "psi", "degraded", 2, "memory stall", "{}"),
            ],
        )
        conn.executemany(
            "INSERT INTO metrics VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            [
                (now - 600, 2.0, 41.5, 80 * 10**9, 128 * 10**9, 52.0, 400 * 10**9, 10**12, 74.0),
                (now - 30, None, 44.0, 86 * 10**9, 128 * 10**9, 55.0, 401 * 10**9, 10**12, 79.0),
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
    assert (fields["lastBackup"]["state"], fields["lastBackup"]["detail"]) == (
        "failed",
        failed["summary"],
    )
    assert fields["tags"] == ["canary"]
    assert len(fields["history"]) >= 1
    problem_kinds = {item["kind"] for item in fields["problems"]}
    assert {"disk-full", "memory-pressure", "backup-failed", "update-failed"} <= problem_kinds
    assert [item["detail"] for item in fields["problems"] if item["kind"] == "disk-full"] == [
        "sample disk full"
    ]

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
    path.write_text("[night]\nbest_of = 2\n", encoding="utf-8")
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: path))
    assert not ModelMatrixRegistry.is_offered(DEFAULT_DIFFUSION_MODEL_ALIAS)
    for on in (True, False):
        out = labs_request("labs.set", {"switch": "diffusion_sidecar", "on": on})
        assert out["ok"] and out["summary"].startswith("Switched on" if on else "Switched off")
        listed = labs_request("labs.list", {})["fields"]["switches"]
        assert [s["on"] for s in listed if s["name"] == "diffusion_sidecar"] == [on]
        assert ModelMatrixRegistry.is_offered(DEFAULT_DIFFUSION_MODEL_ALIAS) is on
    assert "[night]\nbest_of = 2" in path.read_text(encoding="utf-8")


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
    path.write_text(broken, encoding="utf-8")
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: path))
    assert ModelMatrixRegistry.diffusion_enabled() is False
    assert labs_request("labs.list", {})["ok"] is False
    assert labs_request("labs.set", {"switch": "diffusion_sidecar", "on": True})["ok"] is False
    assert path.read_text(encoding="utf-8") == broken


def _exec_json(payload: dict) -> dict:
    import secrets

    if payload.get("op") == "job.start" and "requestKey" not in payload:
        payload = {**payload, "requestKey": secrets.token_hex(32)}
    sink = io.StringIO()
    assert AdminRunner.main(io.StringIO(json.dumps(payload)), sink) == 0
    return json.loads(sink.getvalue())


def _fake_job_units(monkeypatch, home):
    import subprocess as sp

    from dreamference.admin.jobs import AdminJobs
    from dreamference.node.node_identity import NodeIdentity

    node_id = "11111111-1111-4111-8111-111111111111"
    cfg = home / ".config" / "dreamference"
    cfg.mkdir(parents=True, exist_ok=True)
    (cfg / "node-id").write_text(node_id, encoding="utf-8")
    bin_dir = home / ".local" / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    admin_bin = bin_dir / "ragon-admin"
    admin_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    admin_bin.chmod(0o700)
    assert NodeIdentity.read() == node_id

    states: dict[str, str] = {}
    calls: list[list[str]] = []

    def fake_systemctl(_cls, arguments):
        calls.append(list(arguments))
        if arguments[0] == "daemon-reload":
            return sp.CompletedProcess(arguments, 0, "", "")
        if arguments[0] == "start":
            states[arguments[-1]] = "active"
            return sp.CompletedProcess(arguments, 0, "", "")
        if arguments[0] == "stop":
            unit = arguments[-1]
            if states.get(unit) != "deactivating":
                states[unit] = "inactive"
            return sp.CompletedProcess(arguments, 0, "", "")
        if arguments[0] == "is-active":
            state = states.get(arguments[-1], "inactive")
            return sp.CompletedProcess(arguments, 0 if state == "active" else 3, f"{state}\n", "")
        return sp.CompletedProcess(arguments, 0, "", "")

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(fake_systemctl))
    monkeypatch.setattr(AdminRunner, "platform_name", classmethod(lambda cls: "linux"))
    monkeypatch.setattr(AdminRunner, "airgap_level", classmethod(lambda cls: "off"))
    return node_id, states, calls


def test_local_job_dispatch_runs_cli_worker_scrubs_secrets_and_releases_lock(monkeypatch, tmp_path):
    from dreamference.admin.jobs import AdminJobs
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.config.config_path_resolver import ConfigPathResolver

    monkeypatch.setattr(
        ConfigPathResolver, "user_path", classmethod(lambda cls: tmp_path / "config.toml")
    )
    node_id, states, _ = _fake_job_units(monkeypatch, Path.home())
    planted_in = "hf_secret_input_marker_9911"
    planted_once = "once_secret_output_marker_8822"

    def fake_download(inputs):
        print(f"downloading with {inputs.get('hfToken')} and {planted_once}")
        # A reader while the handler is still running must see none of its raw output.
        assert _exec_json({"op": "job.log", "job": job_id})["lines"] == []
        AdminRunner.emit_once("token", planted_once)
        return {
            "ok": True,
            "summary": f"downloaded ({inputs.get('hfToken')} / {planted_once})",
            "fields": {"note": f"used {inputs.get('hfToken')} and {planted_once}"},
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, "adapter.install", fake_download)
    started = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "adapter.install",
            "inputs": {
                "repo": "sample-org/sample-adapter",
                "thirdParty": False,
                "hfToken": planted_in,
            },
            "admin": {"id": "u1", "username": "ana"},
        }
    )
    assert started["ok"] is True
    job_id = started["job"]
    assert len(job_id) == 16
    assert started["record"]["inputs"]["hfToken"] == "<secret>"
    assert planted_in not in json.dumps(started)

    # While active, both a second changing job and an inline changing action are refused, while reads pass.
    busy_job = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "server.stop",
            "inputs": {},
            "admin": {"id": "u2", "username": "bo"},
        }
    )
    assert busy_job["ok"] is False and busy_job["refused"] == "busy"
    assert "ana is running adapter.install" in busy_job["summary"]
    busy_inline = _exec_json(
        {"action": "labs.set", "inputs": {"switch": "diffusion_sidecar", "on": True}}
    )
    assert busy_inline["ok"] is False and busy_inline["refused"] == "busy"
    assert _exec_json({"action": "labs.list", "inputs": {}})["ok"] is True

    # Run the exact CLI worker command installed in ragon-admin-job@.service.
    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(["admin-exec", "--job", job_id])
    assert stop.value.code == 0
    states[AdminJobs.unit_name(job_id)] = "inactive"

    status = _exec_json({"op": "job.status", "job": job_id})
    assert status["ok"] is True and status["local"] is True
    record = status["record"]
    assert record["state"] == "done"
    assert "once" not in record.get("result", {})
    assert not (AdminJobs.job_dir(job_id) / ".secrets.json").exists()

    log = _exec_json({"op": "job.log", "job": job_id, "from": 0})
    assert log["ok"] is True and log["ended"] is True
    assert log["lines"] == []
    for secret in (planted_in, planted_once):
        assert secret not in json.dumps(record)
        assert secret not in "\n".join(log["lines"])
        assert secret not in (AdminJobs.job_dir(job_id) / "record.json").read_text(encoding="utf-8")
        assert secret not in (AdminJobs.job_dir(job_id) / "log.txt").read_text(encoding="utf-8")

    listed = _exec_json({"op": "job.list", "node": node_id})
    assert listed["ok"] is True and listed["jobs"][0]["id"] == job_id
    assert listed["jobs"][0]["state"] == "done"

    # Terminal state releases the node's change lock for subsequent changing actions.
    after = _exec_json(
        {"action": "labs.set", "inputs": {"switch": "diffusion_sidecar", "on": True}}
    )
    assert after["ok"] is True


def test_local_job_dispatch_refuses_privileged_and_unsupported_requests_without_side_effects(
    monkeypatch,
):
    from dreamference.admin.jobs import AdminJobs

    node_id, _, calls = _fake_job_units(monkeypatch, Path.home())
    for payload, expected in [
        (
            {
                "op": "job.start",
                "node": node_id,
                "action": "server.start",
                "inputs": {
                    "noGate": False,
                    "tensorize": False,
                    "noDiffusion": True,
                    "enableAutoToolChoice": False,
                },
                "admin": {"id": "u1", "username": "ana"},
            },
            "root_unavailable",
        ),
        (
            {
                "op": "job.start",
                "node": node_id,
                "action": "node.reboot",
                "inputs": {"force": False},
                "admin": {"id": "u1", "username": "ana"},
            },
            "root_unavailable",
        ),
        (
            {
                "op": "job.start",
                "node": "22222222-2222-4222-8222-222222222222",
                "action": "server.stop",
                "inputs": {},
                "admin": {"id": "u1", "username": "ana"},
            },
            "wrong_node",
        ),
        (
            {
                "op": "job.start",
                "node": node_id,
                "action": "labs.list",
                "inputs": {},
                "admin": {"id": "u1", "username": "ana"},
            },
            "not_long",
        ),
    ]:
        out = _exec_json(payload)
        assert out["ok"] is False and out["refused"] == expected
    grey = AdminRunner.run(
        {
            "op": "job.start",
            "node": node_id,
            "action": "clear.model-cache",
            "inputs": {},
            "admin": {"id": "u1", "username": "ana"},
        },
        platform="darwin",
    )
    assert grey["ok"] is False and grey["greyed"] is True
    assert AdminJobs.records() == []
    assert calls == []


def test_local_job_cancel_holds_lock_while_stopping_then_releases(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node_id, states, _ = _fake_job_units(monkeypatch, Path.home())
    started = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "server.stop",
            "inputs": {},
            "admin": {"id": "u1", "username": "ana"},
        }
    )
    job_id = started["job"]
    unit = AdminJobs.unit_name(job_id)
    states[unit] = "deactivating"
    cancelled = _exec_json(
        {"op": "job.cancel", "job": job_id, "admin": {"id": "u1", "username": "ana"}}
    )
    assert cancelled["ok"] is True and cancelled["record"]["state"] == "running"
    still_busy = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "server.stop",
            "inputs": {},
            "admin": {"id": "u2", "username": "bo"},
        }
    )
    assert still_busy["ok"] is False and still_busy["refused"] == "busy"
    states[unit] = "inactive"
    settled = _exec_json({"op": "job.status", "job": job_id})
    assert settled["ok"] is True and settled["record"]["state"] == "cancelled"


CANCEL_ADMIN = {"id": "u1", "username": "ana"}


def _job_to_cancel(monkeypatch, unit="active", stop=(0, "inactive"), action="server.stop"):
    """A started job whose unit is in the state `unit`; `stop`: the code of a stop, and the state after it.

    Returns the job's id and the unit's states; the state None is a manager that gives no answer.
    """
    import subprocess as sp

    from dreamference.admin.jobs import AdminJobs

    node, states, _ = _fake_job_units(monkeypatch, Path.home())
    job = _exec_json(
        {"op": "job.start", "node": node, "action": action, "inputs": {}, "admin": CANCEL_ADMIN}
    )["job"]
    name = AdminJobs.unit_name(job)
    states[name] = unit
    asked = AdminJobs.systemctl

    def manager(_cls, arguments):
        if arguments[0] == "stop":
            states[name] = stop[1]
            return sp.CompletedProcess(arguments, stop[0], "", "")
        if arguments[0] == "is-active" and states[name] is None:
            return sp.CompletedProcess(arguments, 1, "", "Failed to connect to bus")
        return asked(arguments)

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(manager))
    return job, states


def _cancel_and_read(job):
    answer = _exec_json({"op": "job.cancel", "job": job, "admin": CANCEL_ADMIN})
    return answer, _exec_json({"op": "job.status", "job": job})["record"]


@pytest.mark.parametrize("unit", ["inactive", "failed"])
def test_a_cancel_of_a_job_whose_unit_is_gone_says_that_nothing_was_stopped(monkeypatch, unit):
    job, _ = _job_to_cancel(monkeypatch, unit, (5, unit))
    answer, record = _cancel_and_read(job)
    assert answer["ok"] is True and answer["record"]["state"] == "cancelled"
    assert record["state"] == "cancelled"
    said = "The job was cancelled. Its program no longer ran, so nothing was stopped."
    assert answer["record"]["result"]["summary"] == record["result"]["summary"] == said


@pytest.mark.parametrize("after", ["active", None])
def test_a_failed_stop_checks_the_unit_again_after_an_inactive_read(monkeypatch, after):
    job, _ = _job_to_cancel(monkeypatch, "inactive", (1, after))
    answer, record = _cancel_and_read(job)
    assert answer["ok"] is False and answer["refused"] == "cancel", answer
    assert ("still runs" if after == "active" else "could not be read") in answer["summary"]
    assert record["state"] == "running"


def test_a_cancel_that_stops_the_unit_has_nothing_to_add(monkeypatch):
    job, _ = _job_to_cancel(monkeypatch)
    answer, record = _cancel_and_read(job)
    assert answer["ok"] is True and record["state"] == "cancelled"
    assert record.get("result") is None


def test_a_cancel_that_cannot_stop_the_unit_is_refused_and_can_be_repeated(monkeypatch):
    job, states = _job_to_cancel(monkeypatch, stop=(1, "active"))
    answer, record = _cancel_and_read(job)
    assert answer["ok"] is False and answer["refused"] == "cancel", answer
    assert "still runs" in answer["summary"] and "exit code 1" in answer["summary"]
    assert record["state"] == "running"
    # Asked again: the same, not "already ended".
    again, _ = _cancel_and_read(job)
    assert again["summary"] == answer["summary"]
    # Its program ends by itself: the page still says that the cancel did not stop it.
    states[next(iter(states))] = "inactive"
    ended = _exec_json({"op": "job.status", "job": job})["record"]
    assert ended["state"] == "cancelled"
    assert "could not be stopped" in ended["result"]["summary"]


@pytest.mark.parametrize("code", [0, 1])
def test_a_cancel_without_an_answer_of_the_manager_says_that_it_is_not_known(monkeypatch, code):
    job, _ = _job_to_cancel(monkeypatch, None, (code, None))
    answer, record = _cancel_and_read(job)
    assert answer["ok"] is False and answer["refused"] == "cancel", answer
    assert "could not be read" in answer["summary"]
    assert record["state"] == "running"


def test_a_cancel_that_cannot_run_the_manager_still_answers(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    job, _ = _job_to_cancel(monkeypatch)

    def missing(_cls, arguments):
        raise FileNotFoundError("systemctl")

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(missing))
    answer, record = _cancel_and_read(job)
    assert answer["ok"] is False and "could not be read" in answer["summary"], answer
    assert record["state"] == "running"


def test_raising_result_handler_discards_raw_output_and_failure(monkeypatch):
    import os

    from dreamference.admin.jobs import AdminJobs

    node, _, _ = _fake_job_units(monkeypatch, Path.home())
    job = _exec_json(
        {
            "op": "job.start",
            "action": "server.stop",
            "node": node,
            "admin": {"id": "a", "username": "admin"},
        }
    )["job"]

    def fails(inputs):
        os.write(2, b"private output before registration\n")
        assert AdminJobs.read_log(job)[0] == ""
        AdminRunner.emit_once("code", "private code")
        raise ValueError("private failure text")

    monkeypatch.setitem(AdminRunner.HANDLERS, "server.stop", fails)
    assert AdminRunner.execute_job(job) == 1
    record = AdminJobs.read(job)
    assert record["state"] == "failed"
    assert record["result"] == {"ok": False}
    assert "private" not in json.dumps(record)
    assert AdminJobs.read_log(job)[0] == ""


def test_local_start_replay_survives_lost_ack_and_history_pruning(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node, _, calls = _fake_job_units(monkeypatch, Path.home())
    request = {
        "op": "job.start",
        "node": node,
        "requestKey": "a" * 64,
        "action": "server.stop",
        "inputs": {},
        "admin": {"id": "u1", "username": "admin"},
    }
    unbound = {key: value for key, value in request.items() if key != "requestKey"}
    assert AdminRunner.run(unbound)["refused"] == "request"
    assert AdminJobs.records() == []
    original = AdminJobs.systemctl
    observed = []

    def systemctl(cls, args):
        if args[0] == "start":
            observed.append(AdminRunner.run({**request, "op": "job.receipt"})["job"])
        return original(args)

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(systemctl))
    job = _exec_json(request)["job"]
    assert observed == [job]
    assert _exec_json(request)["job"] == job
    AdminJobs.finish(job, "done")
    assert _exec_json(request)["job"] == job
    monkeypatch.setattr("dreamference.admin.jobs.KEEP_JOBS", 0)
    assert AdminJobs.prune() == [job]
    assert _exec_json(request)["job"] == job
    assert sum(args[0] == "start" for args in calls) == 1


def test_ambiguous_job_bindings_refuse_reads_and_mutations(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node, _, calls = _fake_job_units(monkeypatch, Path.home())
    admin = {"id": "u1", "username": "admin"}
    job = _exec_json({"op": "job.start", "node": node, "action": "server.stop", "admin": admin})[
        "job"
    ]
    record = AdminJobs.read(job)
    with pytest.raises(ValueError, match="ambiguous"):
        AdminJobs.index_record({**record, "node": "another-node"})
    path = AdminJobs.index_path()
    original = json.loads(path.read_text(encoding="utf-8"))
    original["jobs"].append({**original["jobs"][0], "node": "another-node"})
    path.write_text(json.dumps(original), encoding="utf-8")
    before = path.read_bytes()
    for op in ("job.status", "job.log", "job.cancel", "job.list"):
        answer = _exec_json({"op": op, "job": job, "admin": admin})
        assert answer["ok"] is False
    assert AdminJobs.read(job) == record
    assert path.read_bytes() == before
    assert all(call[0] != "stop" for call in calls)


def test_two_member_routes_with_the_same_id_fail_closed_after_restart(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    _fake_job_units(monkeypatch, Path.home())
    job = "1234567890abcdef"
    path = AdminJobs.index_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    entries = [{"id": job, "node": owner, "state": "running"} for owner in ("member-a", "member-b")]
    path.write_text(json.dumps({"jobs": entries}), encoding="utf-8")
    before = path.read_bytes()
    admin = {"id": "u1", "username": "admin"}
    for op in ("job.status", "job.cancel", "job.log"):
        assert _exec_json({"op": op, "job": job, "admin": admin})["refused"] == "ownership"
    assert path.read_bytes() == before


# ---- review-2 of A19/A4: once-only values in typed fields, member start bindings ---------------


def test_queued_result_scrubs_every_once_value_in_typed_fields(monkeypatch, tmp_path):
    from dreamference.admin.jobs import AdminJobs
    from dreamference.config.config_path_resolver import ConfigPathResolver

    monkeypatch.setattr(
        ConfigPathResolver, "user_path", classmethod(lambda cls: tmp_path / "config.toml")
    )
    node_id, states, _ = _fake_job_units(monkeypatch, Path.home())
    # Exercise a record timestamp that contains the short numeric fixture value.
    monkeypatch.setattr(
        "dreamference.admin.jobs.time", SimpleNamespace(time_ns=lambda: 1_798_777_731_014_337_076)
    )
    # Integer sentinels must be longer than the record's timestamps and job ID.
    code = 482_913_482_913_482_913_482_913
    pin = 773_177_317_731_773_177_317_731
    ratio = 2718.2818
    elements = ["alpha_element_secret_1", "beta_element_secret_2"]

    def handler(inputs):
        AdminRunner.emit_once("token", "first_reused_key_secret_77")
        AdminRunner.emit_once("token", "second_reused_key_secret_88")  # the same name again
        AdminRunner.emit_once("code", code)
        AdminRunner.emit_once("ratio", ratio)
        held = list(elements)
        AdminRunner.emit_once("codes", held)
        AdminRunner.emit_once("pair", {"password": "nested_once_secret_99", "pin": pin})
        held.clear()  # a later change to a registered collection drops none of its values
        return {
            "ok": True,
            "summary": f"code {code}, first first_reused_key_secret_77",
            "fields": {
                "code": code,
                "codeText": f"code={code}",
                "ratio": ratio,
                "element": elements[1],
                "elements": [elements[0], "plain"],
                "first": "first_reused_key_secret_77",
                "second": "second_reused_key_secret_88",
                "nested": {"deep": [pin, "nested_once_secret_99"], "count": 3},
                "kept": 42,
                "flag": True,
                "none": None,
            },
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, "adapter.install", handler)
    started = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "adapter.install",
            "inputs": {"repo": "sample-org/sample-adapter", "thirdParty": False},
            "admin": {"id": "u1", "username": "ana"},
        }
    )
    job_id = started["job"]
    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(["admin-exec", "--job", job_id])
    assert stop.value.code == 0
    states[AdminJobs.unit_name(job_id)] = "inactive"
    record = AdminJobs.read(job_id)
    assert record["state"] == "done"
    fields = record["result"]["fields"]
    hidden = "<secret>"
    assert fields == {
        "code": hidden,
        "codeText": f"code={hidden}",
        "ratio": hidden,
        "element": hidden,
        "elements": [hidden, "plain"],
        "first": hidden,
        "second": hidden,
        "nested": {"deep": [hidden, hidden], "count": 3},
        "kept": 42,
        "flag": True,
        "none": None,
    }
    assert record["result"]["summary"] == f"code {hidden}, first {hidden}"
    text = (AdminJobs.job_dir(job_id) / "record.json").read_text(encoding="utf-8")
    for secret in (
        str(code),
        str(ratio),
        *elements,
        "first_reused_key_secret_77",
        "second_reused_key_secret_88",
        "nested_once_secret_99",
        str(pin),
    ):
        assert secret not in text


def test_typed_scrubbing_compares_scalars_by_type():
    from dreamference.admin.jobs import AdminJobs

    fields = {"flag": True, "one": 1, "real": 1.0, "zero": 0, "off": False, "text": "1 True"}
    # A secret number hides numbers holding its text, never a boolean equal to it in Python.
    assert AdminJobs.scrub(fields, {"code": 1}) == {
        **fields,
        "one": "<secret>",
        "real": "<secret>",
        "text": "<secret> True",
    }
    # A secret boolean hides booleans equal to it, never `1`, `1.0` or the word in text.
    assert AdminJobs.scrub(fields, {"flag": True}) == {**fields, "flag": "<secret>"}
    # `1.0` holds the text `0`: a number whose text holds a secret number is hidden too.
    assert AdminJobs.scrub(fields, {"zero": 0}) == {
        **fields,
        "zero": "<secret>",
        "real": "<secret>",
    }
    assert AdminJobs.scrub(fields, {"off": False}) == {**fields, "off": "<secret>"}
    # None and empty text hold no secret.
    assert AdminJobs.scrub(fields, {"a": None, "b": "", "c": []}) == fields


def test_local_start_answers_a_record_and_a_receipt_hit_answers_none(monkeypatch):
    node, _, calls = _fake_job_units(monkeypatch, Path.home())
    request = {
        "op": "job.start",
        "node": node,
        "requestKey": "d" * 64,
        "action": "server.stop",
        "inputs": {},
        "admin": {"id": "u1", "username": "admin"},
    }
    first = _exec_json(request)
    assert first["node"] == first["record"]["node"] == node
    assert (first["record"]["id"], first["record"]["action"]) == (first["job"], "server.stop")
    hit = _exec_json(request)
    assert hit == {"ok": True, "job": first["job"], "node": node, "action": "server.stop"}
    assert sum(args[0] == "start" for args in calls) == 1


def test_member_start_binding_is_idempotent_and_answers_its_receipt(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node, _, _ = _fake_job_units(monkeypatch, Path.home())
    member, key, job = "22222222-2222-4222-8222-222222222222", "c" * 64, "abcdef0123456789"
    entry = {
        "id": job,
        "node": member,
        "action": "server.stop",
        "admin": {"id": "u1", "username": "ana"},
        "started": "2026-12-05T00:00:00Z",
        "ended": None,
        "state": "queued",
    }
    bind = {"op": "job.index", "record": entry, "requestKey": key}
    assert _exec_json(bind)["entry"]["state"] == "queued"
    receipt = {"op": "job.receipt", "node": member, "action": "server.stop", "requestKey": key}
    assert _exec_json(receipt) == {"ok": True, "job": job, "node": member, "action": "server.stop"}
    # A status read settles the entry; a recovered start keeps it and never turns it back.
    AdminJobs.index_record({**entry, "state": "done", "ended": "2026-12-05T00:01:00Z"})
    assert _exec_json(bind)["entry"]["state"] == "done"
    assert [item["state"] for item in AdminJobs.index_entries()] == ["done"]
    # The same request never binds another job, nor names a job of another node.
    other = {**entry, "id": "0123456789abcdef"}
    before = AdminJobs.index_path().read_bytes()
    assert _exec_json({**bind, "record": other})["refused"] == "request"
    assert AdminJobs.index_path().read_bytes() == before
    assert _exec_json({**receipt, "node": node})["ok"] is False
    assert _exec_json({**bind, "refresh": True})["refused"] == "request"
    assert _exec_json({**bind, "requestKey": "not-a-key"})["refused"] == "request"
    # A binding whose index entry was pruned is restored by the retried start.
    AdminJobs.index_path().write_text(json.dumps({"jobs": []}), encoding="utf-8")
    assert _exec_json(bind)["entry"]["state"] == "queued"
    assert [item["id"] for item in AdminJobs.index_entries()] == [job]


def test_a_hidden_boolean_input_never_rewrites_a_failed_result(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node, _, _ = _fake_job_units(monkeypatch, Path.home())
    record = AdminJobs.create(
        node, "server.stop", {"apiKey": False}, {"id": "u1", "username": "ana"}, ["apiKey"]
    )
    assert record["inputs"]["apiKey"] == "<secret>"
    code = AdminJobs.execute(record["id"], lambda inputs, **_: {"ok": False, "flag": False})
    assert code == 1
    ended = AdminJobs.read(record["id"])
    assert ended["state"] == "failed"
    assert ended["result"] == {"ok": False, "flag": "<secret>"}


# ---- review-3 of A19/A4: the receipt contract, destination reservations, keys and inline fields --

RECEIPTS_VECTOR = (
    Path(__file__).resolve().parents[1] / "ragon-rs" / "web" / "vectors" / "admin-job-receipts.json"
)


def test_the_real_helper_answers_every_receipt_step_web_reads(monkeypatch):
    """The real helper's replies, step by step, are the ones Web's fixtures print verbatim."""
    from dreamference.admin.jobs import AdminJobs

    node, _, calls = _fake_job_units(monkeypatch, Path.home())
    vector = json.loads(RECEIPTS_VECTOR.read_text(encoding="utf-8"))
    assert vector["primary"] == node
    for step in vector["steps"]:
        assert _exec_json(step["request"]) == step["reply"], step["name"]
    from dreamference.node.node_admin_hop import NodeAdminHop

    assert NodeAdminHop.hop_refused("intent_changed") == vector["hopIntentChanged"]
    # A primary start refused for a request reserved for a member creates no record, no unit.
    assert AdminJobs.records() == []
    assert not any(args[0] == "start" for args in calls)
    assert [(item["node"], item["id"]) for item in AdminJobs.index_entries()] == [
        (vector["node"], vector["job"])
    ]


def test_a_reservation_survives_a_failed_bind_and_only_the_receipt_replaces_it(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    _fake_job_units(monkeypatch, Path.home())
    member, other, key = (
        "22222222-2222-4222-8222-222222222222",
        "33333333-3333-4333-8333-333333333333",
        "b" * 64,
    )
    reserve = {"op": "job.reserve", "node": member, "action": "server.stop", "requestKey": key}
    assert _exec_json(reserve) == {"ok": True, "node": member, "job": None}
    entry = {
        "id": "abcdef0123456789",
        "node": member,
        "action": "server.stop",
        "state": "queued",
        "admin": {"id": "u1", "username": "sample"},
    }

    def broken(*_args, **_kwargs):
        raise OSError("disk full")

    original = AdminJobs.__dict__["index_record"]
    monkeypatch.setattr(AdminJobs, "index_record", classmethod(broken))
    assert _exec_json({"op": "job.index", "record": entry, "requestKey": key})["ok"] is False
    monkeypatch.setattr(AdminJobs, "index_record", original)
    # The failed write rolled nothing back that the reservation holds: the destination stands.
    with AdminJobs.request_receipts() as db:
        assert AdminJobs.reservation(db, key) == {"node": member, "action": "server.stop"}
        assert AdminJobs.receipt(db, key) is None
    assert _exec_json({**reserve, "node": other})["refused"] == "ownership"
    assert _exec_json({"op": "job.index", "record": entry, "requestKey": key})["ok"] is True
    with AdminJobs.request_receipts() as db:
        assert AdminJobs.reservation(db, key) is None
        assert AdminJobs.receipt(db, key) == {
            "node": member,
            "job": "abcdef0123456789",
            "action": "server.stop",
        }
    # Reservations end with the request's replay window plus a hop, never before the receipt.
    with AdminJobs.request_receipts() as db:
        AdminJobs.reserve(db, "f" * 64, member, "server.stop")
        expires = db.execute(
            "SELECT expires FROM start_reservations WHERE request = ?", ("f" * 64,)
        ).fetchone()[0]
    assert expires - AdminJobs.now().timestamp() > 24 * 60 * 60


def test_an_action_conflict_over_a_pruned_entry_leaves_the_index_file_untouched(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    _fake_job_units(monkeypatch, Path.home())
    member, key, job = "22222222-2222-4222-8222-222222222222", "9" * 64, "abcdef0123456789"
    entry = {
        "id": job,
        "node": member,
        "action": "server.stop",
        "admin": {"id": "u1", "username": "ana"},
        "started": "2026-12-05T00:00:00Z",
        "ended": None,
        "state": "queued",
    }
    bind = {"op": "job.index", "record": entry, "requestKey": key}
    assert _exec_json(bind)["ok"] is True
    path = AdminJobs.index_path()
    # Pruned, in a form a rewrite would change (no indent, no newline).
    path.write_text('{"jobs":[]}', encoding="utf-8")
    before, inode = path.read_bytes(), path.stat().st_ino
    other_action = {**bind, "record": {**entry, "action": "adapter.install"}}
    assert _exec_json(other_action)["refused"] == "request"
    assert (path.read_bytes(), path.stat().st_ino) == (before, inode)
    # An entry kept for the same job with another action is refused too, before any write.
    AdminJobs.index_record(entry)
    before, inode = path.read_bytes(), path.stat().st_ino
    assert _exec_json({**other_action, "requestKey": "8" * 64})["refused"] == "request"
    assert (path.read_bytes(), path.stat().st_ino) == (before, inode)
    for action in ("adapter.install", "", None):
        refresh = {"op": "job.index", "refresh": True, "record": {**entry, "action": action}}
        assert _exec_json(refresh)["ok"] is False
        assert (path.read_bytes(), path.stat().st_ino) == (before, inode)
    # The same tuple restores the pruned entry.
    path.write_text('{"jobs":[]}', encoding="utf-8")
    assert _exec_json(bind)["entry"]["action"] == "server.stop"
    assert [item["id"] for item in AdminJobs.index_entries()] == [job]


def test_offline_member_bindings_are_checked_before_the_index_is_replaced(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    primary, _, _ = _fake_job_units(monkeypatch, Path.home())
    member = "22222222-2222-4222-8222-222222222222"
    record = {
        "id": "abcdef0123456789",
        "node": member,
        "action": "server.stop",
        "state": "running",
        "admin": {"id": "u1", "username": "sample"},
    }
    path = AdminJobs.index_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    unknown = {"op": "job.unknown", "node": member, "job": record["id"]}
    listing = {"op": "job.list", "node": member}
    other = {**record, "id": "1111222233334444"}
    for rows in (
        [record, record],
        [record, {**record, "state": "done"}],
        [record, {key: value for key, value in other.items() if key != "admin"}],
        [record, {**other, "state": "done", "admin": {"username": "sample"}}],
        [record, {**other, "admin": {"id": "u2", "username": " "}}],
    ):
        path.write_text(json.dumps({"jobs": rows}), encoding="utf-8")
        before = path.read_bytes(), path.stat().st_ino
        for request in (unknown, listing, {"op": "job.status", "job": rows[-1]["id"]}):
            assert _exec_json(request)["ok"] is False
            assert (path.read_bytes(), path.stat().st_ino) == before

    path.write_text(json.dumps({"jobs": [record, {**other, "state": "done"}]}), encoding="utf-8")
    assert _exec_json(unknown) == {
        "ok": True,
        "node": member,
        "job": record["id"],
        "entry": {**record, "unknown": True},
    }
    jobs = _exec_json(listing)["jobs"]
    assert [(job["state"], job["admin"]) for job in jobs] == [
        ("unknown", record["admin"]),
        ("done", other["admin"]),
    ]
    # A job settled since the caller's snapshot is answered as it stands, never marked.
    settled = _exec_json({**unknown, "job": other["id"]})
    assert settled["entry"] == {**other, "state": "done"}
    assert _exec_json({**unknown, "job": "0000111122223333"})["refused"] == "no_job"
    before = path.read_bytes(), path.stat().st_ino
    for request in (
        {"op": "job.unknown", "node": member},
        {**unknown, "job": "not-a-job"},
        {**unknown, "node": "33333333-3333-4333-8333-333333333333"},
        {**unknown, "node": primary},
    ):
        assert _exec_json(request)["ok"] is False
        assert (path.read_bytes(), path.stat().st_ino) == before


def test_job_list_checks_every_row_and_settles_local_jobs_in_one_replacement(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node, _, _ = _fake_job_units(monkeypatch, Path.home())
    admin = {"id": "u1", "username": "admin"}

    def running(action: str) -> str:
        job = AdminJobs.create(node, action, {}, admin)["id"]
        AdminJobs.update(job, lambda record: record.update(state="running") is None)
        return job

    first, second = running("server.stop"), running("server.start")
    member = {
        "id": "abcdef0123456789",
        "node": "22222222-2222-4222-8222-222222222222",
        "action": "server.stop",
        "state": "done",
        "admin": admin,
    }
    local = {"id": first, "node": node, "action": "server.stop", "state": "running", "admin": admin}
    path = AdminJobs.index_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    for rows in (
        [local | {"admin": {"id": "u1", "username": " "}}],
        [local | {"admin": {"id": "u1"}}],
        [member | {"id": "not-a-job"}],
        [member | {"id": 7}],
        [member | {"node": "../member"}],
        [member | {"admin": {"id": " ", "username": "admin"}}],
        [member, local | {"action": "server.start"}],
        [member, local | {"admin": {"id": "u2", "username": "other"}}],
        [member, member | {"node": node}],
    ):
        path.write_text(json.dumps({"jobs": rows}), encoding="utf-8")
        before = path.read_bytes(), path.stat().st_ino
        answer = _exec_json({"op": "job.list"})
        assert (answer["ok"], answer["refused"]) == (False, "ownership")
        assert (path.read_bytes(), path.stat().st_ino) == before
        # Nothing settled: a refused list writes neither the index nor a local record.
        assert [AdminJobs.read(job)["state"] for job in (first, second)] == ["running"] * 2

    path.write_text(json.dumps({"jobs": [member]}), encoding="utf-8")
    jobs = {job["id"]: job for job in _exec_json({"op": "job.list"})["jobs"]}
    assert {job: jobs[job]["state"] for job in jobs} == {
        first: "interrupted",
        second: "interrupted",
        member["id"]: "done",
    }
    assert {item["id"] for item in AdminJobs.index_entries()} == set(jobs)
    before = path.read_bytes(), path.stat().st_ino
    assert _exec_json({"op": "job.list"})["ok"] is True
    assert (path.read_bytes(), path.stat().st_ino) == before


def test_member_index_repair_requires_the_callers_settled_receipt(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    primary, _, _ = _fake_job_units(monkeypatch, Path.home())
    member = "22222222-2222-4222-8222-222222222222"
    key = "a" * 64
    record = {
        "id": "abcdef0123456789",
        "node": member,
        "action": "server.stop",
        "admin": {"id": "u1", "username": "sample"},
    }
    repair = {"op": "job.repair", "requestKey": key, "record": record}
    path = AdminJobs.index_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text('{"jobs":[]}', encoding="utf-8")
    before = path.read_bytes(), path.stat().st_ino

    def unchanged(request):
        assert _exec_json(request)["ok"] is False
        assert (path.read_bytes(), path.stat().st_ino) == before

    unchanged(repair)
    reserve = {"op": "job.reserve", "requestKey": key, "node": member, "action": record["action"]}
    assert _exec_json(reserve)["ok"] is True
    unchanged(repair)
    assert _exec_json({**repair, "op": "job.index"})["ok"] is True
    path.write_bytes(before[0])
    before = path.read_bytes(), path.stat().st_ino
    unchanged({**repair, "requestKey": "b" * 64})
    for change in ({"node": primary}, {"action": "server.start"}, {"id": "1111222233334444"}):
        unchanged({**repair, "record": {**record, **change}})
    assert _exec_json(repair)["entry"]["id"] == record["id"]
    before = path.read_bytes(), path.stat().st_ino
    unchanged({**repair, "record": {**record, "admin": {"id": "u2", "username": "other"}}})

    refresh = {"op": "job.index", "refresh": True}
    partial = {field: value for field, value in record.items() if field != "admin"}
    for fields in (
        {},
        {"admin": None},
        {"admin": {"id": "u1"}},
        {"admin": {"username": "sample"}},
        {"admin": {"id": "u1", "username": "renamed"}},
    ):
        status = {"id": record["id"], "node": member, "state": "running", **fields}
        updated = _exec_json({**refresh, "record": status})
        assert updated["entry"]["action"] == record["action"]
        assert updated["entry"]["admin"] == record["admin"]
        assert AdminJobs.index_entries() == [updated["entry"]]
        assert _exec_json(repair)["entry"] == updated["entry"]

    before = path.read_bytes(), path.stat().st_ino
    unchanged({**repair, "record": partial})
    for admin in ({"id": "u2"}, {"username": "other"}, {"id": ""}, {"id": 1}, "u1"):
        unchanged({**refresh, "record": {**partial, "admin": admin}})

    for fields in (
        {},
        {"admin": None},
        {"admin": "u1"},
        {"admin": {}},
        {"admin": {"id": "u1"}},
        *({"admin": {"id": value, "username": "sample"}} for value in ("", " ", 1, None, "u2")),
    ):
        path.write_text(json.dumps({"jobs": [{**partial, **fields}]}), encoding="utf-8")
        before = path.read_bytes(), path.stat().st_ino
        unchanged(repair)
        unchanged({**repair, "op": "job.index"})
        unchanged({**refresh, "record": record})

    path.write_text(json.dumps({"jobs": [record, {**partial, "admin": None}]}), encoding="utf-8")
    before = path.read_bytes(), path.stat().st_ino
    unchanged(repair)

    path.write_text('{"jobs":[]}', encoding="utf-8")
    before = path.read_bytes(), path.stat().st_ino
    unchanged({**repair, "record": partial})
    assert _exec_json(repair)["entry"]["admin"] == record["admin"]


def test_once_values_used_as_mapping_keys_never_reach_the_record(monkeypatch, tmp_path):
    from dreamference.admin.jobs import AdminJobs
    from dreamference.config.config_path_resolver import ConfigPathResolver

    monkeypatch.setattr(
        ConfigPathResolver, "user_path", classmethod(lambda cls: tmp_path / "config.toml")
    )
    node_id, states, _ = _fake_job_units(monkeypatch, Path.home())
    code, ratio = 583104, 3141.5926

    def handler(inputs):
        AdminRunner.emit_once("code", code)
        AdminRunner.emit_once("ratio", ratio)
        AdminRunner.emit_once("flag", True)
        AdminRunner.emit_once("word", "keyed_once_secret_41")
        return {
            "ok": True,
            "fields": {
                "byCode": {code: "a", 7: "b"},
                "byRatio": {ratio: "c"},
                "byFlag": {True: "d", False: "e"},
                "nested": [{"keyed_once_secret_41": 1, None: 2}],
                "odd": {("t", 1): "f"},
            },
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, "adapter.install", handler)
    started = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "adapter.install",
            "inputs": {"repo": "sample-org/sample-adapter", "thirdParty": False},
            "admin": {"id": "u1", "username": "ana"},
        }
    )
    job_id = started["job"]
    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(["admin-exec", "--job", job_id])
    assert stop.value.code == 0
    states[AdminJobs.unit_name(job_id)] = "inactive"
    record = AdminJobs.read(job_id)
    assert record["state"] == "done"
    hidden = "<secret>"
    assert record["result"]["fields"] == {
        "byCode": {hidden: "a", "7": "b"},
        "byRatio": {hidden: "c"},
        "byFlag": {hidden: "d", "false": "e"},
        "nested": [{hidden: 1, "null": 2}],
        "odd": {"('t', 1)": "f"},
    }
    text = (AdminJobs.job_dir(job_id) / "record.json").read_text(encoding="utf-8")
    for secret in (str(code), str(ratio), "keyed_once_secret_41"):
        assert secret not in text


def test_inline_handler_fields_hide_every_once_value_and_once_is_still_delivered(monkeypatch):
    planted = {"code": 482913, "words": ["inline_once_secret_5", "inline_once_secret_6"]}

    def handler(inputs):
        AdminRunner.emit_once("code", planted["code"])
        AdminRunner.emit_once("words", list(planted["words"]))
        return {
            "ok": True,
            "summary": "done",
            "fields": {
                "copy": {"deep": [planted["code"], "inline_once_secret_6"]},
                planted["code"]: "keyed",
                "kept": 9,
            },
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, "server.stop", handler)
    out = AdminRunner.run(
        {"action": "server.stop", "inputs": {}}, platform="linux", airgapped=False
    )
    assert out["ok"] is True
    assert out["fields"] == {
        "copy": {"deep": ["<secret>", "<secret>"]},
        "<secret>": "keyed",
        "kept": 9,
    }
    assert out["once"] == planted
    cached = json.dumps({key: value for key, value in out.items() if key != "once"})
    for secret in ("482913", *planted["words"]):
        assert secret not in cached


def test_a_key_json_cannot_write_never_stops_a_result_with_nothing_hidden(monkeypatch, tmp_path):
    from dreamference.admin.jobs import AdminJobs
    from dreamference.config.config_path_resolver import ConfigPathResolver

    monkeypatch.setattr(
        ConfigPathResolver, "user_path", classmethod(lambda cls: tmp_path / "config.toml")
    )
    node, states, _ = _fake_job_units(monkeypatch, Path.home())
    record = AdminJobs.create(node, "server.stop", {}, {"id": "u1", "username": "ana"})
    work = {"fields": {("t", 1): "f", 2: "g"}}
    assert AdminJobs.execute(record["id"], lambda inputs, **_: work) == 0
    ended = AdminJobs.read(record["id"])
    assert ended["state"] == "done"
    assert ended["result"]["fields"] == {"('t', 1)": "f", "2": "g"}

    # Real queued CLI execution with zero secret inputs and zero emitted `once` values.
    def nested_handler(inputs):
        return {
            "ok": True,
            "fields": {
                "nested": [{("tuple", 1): "ok", True: "flag", None: "empty", 9: "nine"}],
                ("top", 2): "done",
            },
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, "server.stop", nested_handler)
    started = _exec_json(
        {
            "op": "job.start",
            "node": node,
            "action": "server.stop",
            "inputs": {},
            "admin": {"id": "u1", "username": "ana"},
        }
    )
    job_id = started["job"]
    assert not (AdminJobs.job_dir(job_id) / ".secrets.json").exists()
    with pytest.raises(SystemExit) as stop:
        DreamferenceCLIController.run_cli(["admin-exec", "--job", job_id])
    assert stop.value.code == 0
    states[AdminJobs.unit_name(job_id)] = "inactive"
    disk = json.loads((AdminJobs.job_dir(job_id) / "record.json").read_text(encoding="utf-8"))
    assert disk["state"] == "done"
    assert disk["result"]["fields"] == {
        "nested": [{"('tuple', 1)": "ok", "true": "flag", "null": "empty", "9": "nine"}],
        "('top', 2)": "done",
    }


def test_a_local_start_binds_its_request_so_no_retry_goes_elsewhere(monkeypatch):
    node, _, calls = _fake_job_units(monkeypatch, Path.home())
    member, key = "22222222-2222-4222-8222-222222222222", "6" * 64
    request = {
        "op": "job.start",
        "node": node,
        "requestKey": key,
        "action": "server.stop",
        "inputs": {},
        "admin": {"id": "u1", "username": "admin"},
    }
    job = _exec_json(request)["job"]
    reserve = {"op": "job.reserve", "node": member, "action": "server.stop", "requestKey": key}
    assert _exec_json(reserve)["refused"] == "ownership"
    assert _exec_json({**reserve, "op": "job.receipt"})["refused"] == "ownership"
    adapter = {"repo": "sample-org/sample-adapter", "thirdParty": False}
    other_action = {**request, "action": "adapter.install", "inputs": adapter}
    assert _exec_json(other_action)["refused"] == "intent_changed"
    assert _exec_json({**reserve, "node": node}) == {
        "ok": True,
        "job": job,
        "node": node,
        "action": "server.stop",
    }
    assert sum(args[0] == "start" for args in calls) == 1


def test_inline_action_is_refused_when_request_key_is_reserved_or_bound_to_a_job(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node, states, calls = _fake_job_units(monkeypatch, Path.home())
    member = "22222222-2222-4222-8222-222222222222"
    reserved_key, settled_key, fresh_key = "3" * 64, "4" * 64, "5" * 64
    inline_effects: list[str] = []

    def inline_change(inputs):
        inline_effects.append("ran")
        return {"ok": True, "summary": "changed", "fields": {"ran": 1}}

    monkeypatch.setitem(AdminRunner.HANDLERS, "chat.stop", inline_change)
    assert _exec_json(
        {"op": "job.reserve", "node": member, "action": "server.stop", "requestKey": reserved_key}
    ) == {"ok": True, "node": member, "job": None}
    started = _exec_json(
        {
            "op": "job.start",
            "node": node,
            "requestKey": settled_key,
            "action": "server.stop",
            "inputs": {},
            "admin": {"id": "u1", "username": "ana"},
        }
    )
    assert started["ok"] is True
    states[AdminJobs.unit_name(started["job"])] = "inactive"
    AdminJobs.finish(started["job"], "done")
    for key in (reserved_key, settled_key):
        assert _exec_json({"action": "chat.stop", "inputs": {}, "requestKey": key})["refused"] == (
            "intent_changed"
        )
        assert (
            _exec_json(
                {
                    "op": "job.receipt",
                    "node": node,
                    "action": "chat.stop",
                    "requestKey": key,
                    "inline": True,
                }
            )["refused"]
            == "intent_changed"
        )
    assert inline_effects == []
    assert sum(args[0] == "start" for args in calls) == 1
    fresh = _exec_json({"action": "chat.stop", "inputs": {}, "requestKey": fresh_key})
    assert fresh["ok"] is True
    assert inline_effects == ["ran"]


def test_inline_handler_explicit_false_ok_reports_failure_and_withholds_once(monkeypatch):
    def explicit_failure(inputs):
        print("step printed private_inline_once_99")
        AdminRunner.emit_once("code", "private_inline_once_99")
        return {
            "ok": False,
            "summary": "refused private_inline_once_99",
            "fields": {"leaked": 1},
        }

    monkeypatch.setitem(AdminRunner.HANDLERS, "chat.stop", explicit_failure)
    failed = AdminRunner.run(
        {"action": "chat.stop", "inputs": {}}, platform="linux", airgapped=False
    )
    assert failed["ok"] is False
    assert failed["once"] == {}
    assert failed["fields"] == {}
    assert failed["summary"] == "refused <secret>"
    assert failed["log"] == ["step printed <secret>"]
    assert "private_inline_once_99" not in json.dumps(failed)

    def omitted_ok(inputs):
        AdminRunner.emit_once("code", "delivered_once_42")
        return {"fields": {"kept": 7}}

    monkeypatch.setitem(AdminRunner.HANDLERS, "chat.stop", omitted_ok)
    succeeded = AdminRunner.run(
        {"action": "chat.stop", "inputs": {}}, platform="linux", airgapped=False
    )
    assert succeeded["ok"] is True
    assert succeeded["once"] == {"code": "delivered_once_42"}
    assert succeeded["fields"] == {"kept": 7}


def test_server_status_projects_aggregate_monitor_fields_only(monkeypatch):
    from http import HTTPStatus
    from subprocess import CompletedProcess
    from unittest.mock import MagicMock

    from dreamference.cli.monitor_command import MonitorCommand
    from dreamference.node.node_advertiser import NodeAdvertiser

    monkeypatch.setattr(MonitorCommand, "executable", lambda: "sample-monitor")
    monkeypatch.setattr(NodeAdvertiser, "model_port", lambda: 9123)
    metrics_connection = MagicMock()
    fake_http = MagicMock(return_value=metrics_connection)
    response = metrics_connection.getresponse.return_value.__enter__.return_value
    response.status = HTTPStatus.OK
    response.read.return_value = (
        b'ragon:kv_pages_free{model_name="sample-private-model"} 256.000000\n'
        b'ragon:kv_pages_total{model_name="sample-private-model"} 1024.000000\n'
        b'ragon:other{request="sample-private-request"} 1\n'
    )
    monkeypatch.setattr("dreamference.admin.runner.http.client.HTTPConnection", fake_http)

    def monitor(argv, **kwargs):
        if argv[1] == "status":
            assert argv == ["sample-monitor", "status", "--json", "--server", "--port", "9123"]
            payload = {
                "items": [
                    {"name": "engine_health", "state": "ok"},
                    {
                        "name": "engine_counters",
                        "values": {
                            "sessions": 12,
                            "sessions_resident": 3,
                            "num_running_reqs": 2,
                            "num_queue_reqs": 0,
                            "holders": ["sample-unverified-holder"],
                            "requests": ["sample-private-request"],
                        },
                    },
                    {"name": "mem_available", "values": {"bytes": 200}},
                ]
            }
        else:
            assert argv == ["sample-monitor", "metrics", "--days", "1"]
            payload = {"current": {"tokens_per_sec": 32.5, "unrelated": "sample-private"}}
        return CompletedProcess(argv, 0, stdout=json.dumps(payload))

    monkeypatch.setattr("dreamference.admin.runner.subprocess.run", monitor)
    answer = AdminRunner.run({"action": "status", "inputs": {}}, platform="linux", airgapped=False)
    assert answer["ok"]
    fake_http.assert_called_once_with("127.0.0.1", 19123, timeout=2)
    metrics_connection.request.assert_called_once_with(
        "GET", "/metrics", headers={"Connection": "close"}
    )
    metrics_connection.close.assert_called_once_with()
    assert answer["fields"] == {
        "port": 9123,
        "health": "ok",
        "sessions": 3,
        "running": 2,
        "queue": 0,
        "kv_pages_total": 1024,
        "kv_pages_free": 256,
        "mem_available_bytes": 200,
        "tokens_per_sec": 32.5,
    }
    assert answer["log"] == []


def test_server_status_survives_slow_hardware_probe(monkeypatch, tmp_path):
    import subprocess
    import sys

    from dreamference.cli.monitor_command import MonitorCommand
    from dreamference.node.node_advertiser import NodeAdvertiser

    stand_in = tmp_path / "monitor.py"
    stand_in.write_text(
        """import json, sys, time
args = sys.argv[1:]
if args[0] == "status":
    if "--server" not in args:
        time.sleep(20)
    print(json.dumps({"items": [
        {"name": "engine_health", "state": "ok"},
        {"name": "engine_counters", "values": {"sessions_resident": 3}},
    ]}))
else:
    print(json.dumps({"current": {"tokens_per_sec": 32.5}}))
""",
        encoding="utf-8",
    )
    real_run = subprocess.run

    def monitor(argv, **kwargs):
        # Scale the deadline for the fixture while exercising the real timeout path.
        kwargs["timeout"] = min(kwargs["timeout"], 2)
        return real_run([sys.executable, str(stand_in), *argv[1:]], **kwargs)

    monkeypatch.setattr(MonitorCommand, "executable", lambda: "sample-monitor")
    monkeypatch.setattr(NodeAdvertiser, "model_port", lambda: 9123)
    monkeypatch.setattr(AdminRunner, "_page_pool", lambda _port: {})
    monkeypatch.setattr("dreamference.admin.runner.subprocess.run", monitor)
    answer = AdminRunner.run({"action": "status", "inputs": {}}, platform="linux", airgapped=False)
    assert answer["fields"] == {"port": 9123, "health": "ok", "sessions": 3, "tokens_per_sec": 32.5}


def test_server_logs_are_bounded_and_contain_only_selected_container_events(monkeypatch):
    from dreamference.node.node_advertiser import NodeAdvertiser

    monkeypatch.setattr(NodeAdvertiser, "model_port", lambda: 9123)
    monkeypatch.setattr("dreamference.admin.jobs.AdminJobs.records", classmethod(lambda cls: []))

    def docker(argv, **kwargs):
        assert argv[:2] == ["docker", "events"]
        assert "container=dreamference-vllm-9123" in argv
        assert kwargs["timeout"] == 5
        return "\n".join(
            [
                *(["dreamference-vllm-9123 start"] * 12),
                "dreamference-vllm-9000 oom",
                "dreamference-vllm-9123 request sample-private-request",
                "dreamference-vllm-9123 die 0",
                "dreamference-vllm-9123 die 137",
                "dreamference-vllm-9123 oom",
            ]
        )

    monkeypatch.setattr("dreamference.admin.start_failure.docker_events", docker)
    answer = AdminRunner.run(
        {"action": "server.logs", "inputs": {"lines": 10}}, platform="linux", airgapped=False
    )
    assert answer["ok"]
    assert answer["fields"] == {"events": ["start"] * 8 + ["die", "oom"]}
    assert answer["log"] == []


def test_server_reads_coexist_with_active_server_stop_job_lock(monkeypatch):
    from dreamference.cli.monitor_command import MonitorCommand
    from dreamference.node.node_advertiser import NodeAdvertiser

    node_id, _states, _ = _fake_job_units(monkeypatch, Path.home())
    key = "a" * 64
    admin = {"id": "u1", "username": "ana"}
    started = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "server.stop",
            "inputs": {"port": 9123},
            "admin": admin,
            "requestKey": key,
        }
    )
    assert started["ok"] is True
    job_id = started["job"]
    assert _exec_json(
        {"op": "job.receipt", "node": node_id, "action": "server.stop", "requestKey": key}
    ) == {"ok": True, "job": job_id, "node": node_id, "action": "server.stop"}
    listed = _exec_json({"op": "job.list", "node": node_id})
    assert listed["ok"] is True
    assert [row["id"] for row in listed["jobs"]] == [job_id]

    monkeypatch.setattr(MonitorCommand, "executable", lambda: None)
    monkeypatch.setattr(NodeAdvertiser, "model_port", lambda: 9123)
    monkeypatch.setattr(
        "dreamference.admin.start_failure.docker_events",
        lambda argv, **kwargs: "dreamference-vllm-9123 stop \n",
    )
    status_read = AdminRunner.run(
        {"action": "status", "inputs": {}}, platform="linux", airgapped=False
    )
    logs_read = AdminRunner.run(
        {"action": "server.logs", "inputs": {"lines": 10}}, platform="linux", airgapped=False
    )
    assert status_read["ok"] is True
    assert status_read["fields"] == {"port": 9123}
    assert "holders" not in status_read["fields"]
    assert status_read["once"] == {}
    assert logs_read["ok"] is True
    assert logs_read["fields"] == {"events": ["stop"]}
    assert logs_read["once"] == {}

    busy_inline = AdminRunner.run(
        {"action": "server.stop", "inputs": {"port": 9123}}, platform="linux", airgapped=False
    )
    assert busy_inline["ok"] is False
    assert busy_inline["refused"] == "busy"
    busy_job = _exec_json(
        {"op": "job.start", "node": node_id, "action": "server.stop", "admin": admin}
    )
    assert busy_job["ok"] is False
    assert busy_job["refused"] == "busy"


def test_forge_structured_reads_scrub_secrets_and_preserve_password_and_platform_gates(monkeypatch):
    from dreamference.forge.forge_container import ForgeContainer
    from dreamference.forge.forge_github_mirror import ForgeGithubMirror
    from dreamference.forge.forge_repositories import ForgeRepositories
    from dreamference.forge.forge_service import ForgeService
    from dreamference.forge.forge_settings import ForgeSettings
    from dreamference.forge.forge_storage import ForgeStorage
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.node.node_settings import NodeSettings

    planted = {
        "owner-password": "forge-owner-secret-value-111",
        "admin-password": "forge-admin-secret-value-222",
        "admin-token": "a" * 40,
        "mirror-token": "b" * 40,
        "record-mirror-token": "c" * 40,
        "oauth-client-secret": "forge-oauth-secret-value-333",
    }
    for name, secret in planted.items():
        ForgeSettings.write_secret(name, secret)
    ForgeSettings.set_enabled(True)
    ForgeSettings.update_state(role="record")
    NodeSettings.save(advertise=True, web=True)
    ForgeGithubMirror.save_settings(True, "planted-github-account-secret")
    ForgeSettings.write_secret(
        "github-mirror-status.json",
        json.dumps(
            {
                "at": 1_764_900_000,
                "stopped": "token forge-mirror-hook-secret",
                "repositories": {
                    "owner/alpha": {"ok": False, "held": {"main": "added:1:secret"}},
                },
            }
        ),
    )
    ForgeSettings.write_secret(
        "backup-status.json",
        json.dumps(
            {
                "at": 1_764_890_000,
                "ok": False,
                "set": "forge-20261205-063000",
                "sent_to": ["node-b", "bad/secret-token"],
                "error": "stderr leaked forge-backup-secret-444",
            }
        ),
    )
    data = ForgeSettings.data_dir()
    (data / "git" / "owner" / "alpha.git").mkdir(parents=True)
    (data / "git" / "owner" / "alpha.git" / "objects").write_bytes(b"x" * 2048)
    (data / "log").mkdir(parents=True)
    (data / "log" / "forgejo.log").write_bytes(b"y" * 512)

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "node-primary-1"))
    monkeypatch.setattr(ForgeService, "host_name", classmethod(lambda cls: "gx10-1a2b"))
    monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeStorage, "free_gb", classmethod(lambda cls: 215.4))
    monkeypatch.setattr(
        ForgeRepositories,
        "all",
        classmethod(
            lambda cls: [
                {
                    "full_name": "owner/alpha",
                    "name": "alpha",
                    "private": False,
                    "archived": False,
                    "mirror": False,
                    "clone_url": "http://owner:forge-clone-secret@gx10-1a2b.local:3200/owner/alpha.git",
                },
                {
                    "full_name": "owner/archive-pre-rewrite",
                    "name": "archive-pre-rewrite",
                    "private": True,
                    "archived": True,
                    "mirror": False,
                },
            ]
        ),
    )

    status_out = AdminRunner.run(
        {"action": "forge.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert status_out["ok"] is True
    assert status_out["once"] == {}
    fields = status_out["fields"]
    assert fields["nodeId"] == "node-primary-1"
    assert fields["host"] == "gx10-1a2b"
    assert fields["webShared"] is True
    assert fields["enabled"] is True
    assert fields["role"] == "record"
    assert fields["running"] is True
    assert fields["ownerReady"] is True
    assert fields["repositoryCount"] == 2
    assert fields["repositories"] == [
        {"name": "owner/alpha", "private": False, "archived": False, "mirror": False},
        {"name": "owner/archive-pre-rewrite", "private": True, "archived": True, "mirror": False},
    ]
    assert fields["backup"] == {
        "recorded": True,
        "ok": False,
        "at": 1_764_890_000,
        "set": "forge-20261205-063000",
        "sentTo": ["node-b"],
        "errorCode": "failed",
        "latestHeld": None,
        "destinationWarning": "missing",
        "savedToFolder": False,
    }
    assert fields["githubMirror"] == {
        "enabled": True,
        "at": 1_764_900_000,
        "ok": False,
        "stopped": True,
        "failedCount": 1,
        "heldCount": 1,
    }

    storage_out = AdminRunner.run(
        {"action": "forge.storage", "inputs": {}}, platform="linux", airgapped=False
    )
    assert storage_out["ok"] is True
    assert storage_out["once"] == {}
    assert storage_out["fields"]["usage"]["repositories"] == 2048
    assert storage_out["fields"]["usage"]["logs_artefacts"] == 512
    assert storage_out["fields"]["freeGb"] == 215.4
    assert storage_out["fields"]["backup"]["set"] == "forge-20261205-063000"

    combined = json.dumps([status_out, storage_out])
    for marker in [
        *planted.values(),
        "planted-github-account-secret",
        "forge-mirror-hook-secret",
        "forge-backup-secret-444",
        "forge-clone-secret",
        "bad/secret-token",
    ]:
        assert marker not in combined


def test_forge_mirror_projection_password_gate_and_platform_refusals(tmp_path, monkeypatch):
    from dreamference.forge.forge_backup import ForgeBackup
    from dreamference.forge.forge_container import ForgeContainer
    from dreamference.forge.forge_phone import ForgePhone
    from dreamference.forge.forge_repositories import ForgeRepositories
    from dreamference.forge.forge_service import ForgeService
    from dreamference.forge.forge_settings import ForgeSettings
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    ForgeSettings.set_enabled(True)
    ForgeSettings.update_state(role="mirror", record_name="gx10-1a2b")
    ForgeSettings.write_secret("record-mirror-token", "mirror-token-secret-777")
    ForgePhone.write_token("phone-token-secret-888")
    received = ForgeBackup.received_dir() / "forge-20261204-063000"
    received.mkdir(parents=True)
    (received / "manifest.json").write_text('{"refs": {}}', encoding="utf-8")
    monkeypatch.setattr(ForgeService, "host_name", classmethod(lambda cls: "node-b"))
    monkeypatch.setattr(ForgeContainer, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(ForgeRepositories, "all", classmethod(lambda cls: []))

    mirror_status = AdminRunner.run(
        {"action": "forge.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert mirror_status["ok"] is True
    assert mirror_status["fields"]["role"] == "mirror"
    assert mirror_status["fields"]["recordName"] == "gx10-1a2b"
    assert mirror_status["fields"]["githubMirror"] is None
    assert mirror_status["fields"]["backup"]["latestHeld"] == "forge-20261204-063000"
    mirror_dumped = json.dumps(mirror_status)
    assert "mirror-token-secret-777" not in mirror_dumped
    assert "phone-token-secret-888" not in mirror_dumped

    def _echoing_node_id(cls) -> str:
        print("probe mirror-token-secret-777 phone-token-secret-888")
        return "mirror-token-secret-777.phone-token-secret-888"

    monkeypatch.setattr(NodeIdentity, "read", classmethod(_echoing_node_id))
    scrubbed_status = AdminRunner.run(
        {"action": "forge.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert scrubbed_status["ok"] is True
    assert scrubbed_status["fields"]["role"] == "mirror"
    assert scrubbed_status["fields"]["nodeId"] == "<secret>.<secret>"
    assert scrubbed_status["log"] == ["probe <secret> <secret>"]
    scrubbed_dumped = json.dumps(scrubbed_status)
    assert "mirror-token-secret-777" not in scrubbed_dumped
    assert "phone-token-secret-888" not in scrubbed_dumped
    assert "<secret>" in scrubbed_dumped

    # forge.password stays behind the one-time secret-output gate; non-Linux platforms refuse greyed.
    pw_out = AdminRunner.run(
        {"action": "forge.password", "inputs": {}}, platform="linux", airgapped=False
    )
    assert pw_out["ok"] is False and pw_out.get("greyed") is True
    for non_linux in ("darwin", "win32"):
        for act in ("forge.status", "forge.storage", "forge.on", "forge.off"):
            refused = AdminRunner.run(
                {"action": act, "inputs": {}}, platform=non_linux, airgapped=False
            )
            assert refused["ok"] is False and refused.get("greyed") is True


def test_forge_on_and_off_run_through_queued_jobs_without_leaking_secrets(tmp_path, monkeypatch):
    from dreamference.admin.jobs import AdminJobs
    from dreamference.forge import forge_container, forge_phone, forge_service, forge_settings

    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    node_id, _states, _ = _fake_job_units(monkeypatch, Path.home())
    admin = {"id": "u1", "username": "ana"}
    forge_settings.ForgeSettings.write_secret("record-mirror-token", "mirror-token-secret-777")
    forge_phone.ForgePhone.write_token("phone-token-secret-888")

    # Platform refusal on job.start creates no job record.
    mac_refused = AdminRunner.run(
        {
            "op": "job.start",
            "node": node_id,
            "action": "forge.on",
            "inputs": {},
            "admin": admin,
        },
        platform="darwin",
        airgapped=False,
    )
    assert mac_refused["ok"] is False and mac_refused.get("greyed") is True
    assert _exec_json({"op": "job.list", "node": node_id})["jobs"] == []

    seen_show_password: list[bool] = []
    running = [False]

    def fake_on(cls, show_password: bool = True) -> int:
        seen_show_password.append(show_password)
        forge_settings.ForgeSettings.set_enabled(True)
        forge_settings.ForgeSettings.update_state(role="record")
        forge_settings.ForgeSettings.write_secret("owner-password", "newly-minted-forge-secret-999")
        print(
            "raw output with newly-minted-forge-secret-999 "
            "mirror-token-secret-777 phone-token-secret-888"
        )
        running[0] = True
        return 0

    def fake_off(cls) -> int:
        forge_settings.ForgeSettings.set_enabled(False)
        print(
            "raw stop output newly-minted-forge-secret-999 "
            "mirror-token-secret-777 phone-token-secret-888"
        )
        running[0] = False
        return 0

    monkeypatch.setattr(forge_service.ForgeService, "on", classmethod(fake_on))
    monkeypatch.setattr(forge_service.ForgeService, "off", classmethod(fake_off))
    monkeypatch.setattr(
        forge_container.ForgeContainer, "running", classmethod(lambda cls: running[0])
    )

    on_start = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "forge.on",
            "inputs": {},
            "admin": admin,
            "requestKey": "b" * 64,
        }
    )
    assert on_start["ok"] is True
    on_job = on_start["job"]
    assert AdminRunner.execute_job(on_job) == 0
    assert seen_show_password == [False]
    on_record = AdminJobs.read(on_job)
    assert on_record is not None and on_record["state"] == "done"
    assert on_record["result"] == {
        "ok": True,
        "summary": "Forge is on.",
        "fields": {"state": "on", "enabled": True, "running": True, "role": "record"},
    }

    off_start = _exec_json(
        {
            "op": "job.start",
            "node": node_id,
            "action": "forge.off",
            "inputs": {},
            "admin": admin,
            "requestKey": "c" * 64,
        }
    )
    assert off_start["ok"] is True
    off_job = off_start["job"]
    assert AdminRunner.execute_job(off_job) == 0
    off_record = AdminJobs.read(off_job)
    assert off_record is not None and off_record["state"] == "done"
    assert off_record["result"] == {
        "ok": True,
        "summary": "Forge is off.",
        "fields": {"state": "off", "enabled": False, "running": False, "role": "record"},
    }

    for job_id, record in ((on_job, on_record), (off_job, off_record)):
        log_text = AdminJobs.read_log(job_id)[0]
        assert log_text == ""
        dumped = json.dumps(record)
        for secret in (
            "newly-minted-forge-secret-999",
            "mirror-token-secret-777",
            "phone-token-secret-888",
        ):
            assert secret not in dumped
            assert secret not in log_text


def test_developer_source_capability_gates_inline_show_and_jobs_fail_closed(monkeypatch):
    """Row A55: source capability uses CodexBrandedBuilder/DesktopRunner and fails closed."""
    from dreamference.chat.desktop_runner import DesktopRunner
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    node_id, _states, _ = _fake_job_units(monkeypatch, Path.home())
    admin = {"id": "admin-a55", "username": "ana"}
    called: list[str] = []
    monkeypatch.setattr(
        AdminRunner, "_call_command", classmethod(lambda cls, ns: called.append(str(ns.command)))
    )

    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: False))
    monkeypatch.setattr(DesktopRunner, "has_source", classmethod(lambda cls: False))

    summary = AdminRunner.run(
        {"action": "dashboard.summary", "inputs": {}}, platform="linux", airgapped=False
    )
    assert summary["ok"] is True
    assert summary["fields"]["hasSource"] is False
    assert summary["fields"]["sources"] == {"codex": False, "desktop": False}

    dev_cases: list[tuple[str, dict[str, object], bool]] = [
        ("audit.egress", {"surface": "web"}, True),
        ("codex.build", {"force": False, "noAudit": True}, True),
        ("codex.test", {"filter": "smoke"}, True),
        ("desktop.build", {}, True),
        ("swe-bench.status", {}, False),
        ("swe-bench.smoke", {}, True),
        ("swe-bench.setup", {"validate": False, "force": False}, True),
        ("swe-bench.build-images", {"force": False, "validate": False}, True),
        ("swe-bench.run", {"compat": True}, True),
        (
            "swe-bench.eval",
            {"run": "sample-run", "dropTestHunks": False, "removeImages": False},
            True,
        ),
        ("swe-bench.report", {"run": "sample-run", "dropTestHunks": False}, False),
        ("swe-bench.clean", {"images": False}, True),
        ("swe-bench.pin-images", {"new": True}, False),
        ("swe-bench.shard", {"list": "tasks.txt", "shards": 2}, False),
        ("swe-bench.merge", {"name": "merged-run", "runs": ["sample-run"]}, False),
    ]
    lists = {
        "swe-bench.runs": ["sample-run"],
        "swe-bench.lists": ["tasks.txt"],
        "swe-bench.files": ["default"],
        "swe-bench.images": ["astropy-astropy-12907"],
    }

    for index, (action, inputs, is_long) in enumerate(dev_cases):
        inline = AdminRunner.run(
            {"action": action, "inputs": dict(inputs)},
            platform="linux",
            airgapped=False,
            lists=lists,
        )
        assert inline["ok"] is False and inline["refused"] == "no_source", action
        assert "greyed" not in inline, action
        shown = AdminRunner.run(
            {"op": "show", "action": action, "inputs": dict(inputs)},
            platform="linux",
            airgapped=False,
            lists=lists,
        )
        assert shown["ok"] is False and shown["refused"] == "no_source", action
        if is_long:
            job_out = AdminRunner.run(
                {
                    "op": "job.start",
                    "node": node_id,
                    "action": action,
                    "inputs": dict(inputs),
                    "admin": admin,
                    "requestKey": f"{index:064x}",
                },
                platform="linux",
                airgapped=False,
                lists=lists,
            )
            assert job_out["ok"] is False and job_out["refused"] == "no_source", action
            assert "job" not in job_out, action

    assert called == []


def test_developer_source_capability_partial_oserror_and_worker_recheck(monkeypatch):
    """Row A55: OSError fails closed, partial source gates per tool, and execute_job rechecks."""
    from dreamference.admin.jobs import AdminJobs
    from dreamference.chat.desktop_runner import DesktopRunner
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    node_id, _states, _ = _fake_job_units(monkeypatch, Path.home())
    admin = {"id": "admin-a55", "username": "ana"}
    called: list[str] = []
    monkeypatch.setattr(
        AdminRunner, "_call_command", classmethod(lambda cls, ns: called.append(str(ns.command)))
    )

    def _boom(_cls):
        raise OSError("unreadable")

    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(_boom))
    monkeypatch.setattr(DesktopRunner, "has_source", classmethod(_boom))
    assert AdminRunner.source_capabilities() == {
        "hasSource": False,
        "codex": False,
        "desktop": False,
    }
    assert (
        AdminRunner.run({"action": "codex.build", "inputs": {}}, platform="linux", airgapped=False)[
            "refused"
        ]
        == "no_source"
    )

    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: True))
    monkeypatch.setattr(DesktopRunner, "has_source", classmethod(lambda cls: False))
    partial = AdminRunner.run(
        {"action": "dashboard.summary", "inputs": {}}, platform="linux", airgapped=False
    )
    assert partial["fields"]["hasSource"] is True
    assert partial["fields"]["sources"] == {"codex": True, "desktop": False}
    assert (
        AdminRunner.run(
            {"action": "desktop.build", "inputs": {}}, platform="linux", airgapped=False
        )["refused"]
        == "no_source"
    )
    codex_job = AdminRunner.run(
        {
            "op": "job.start",
            "node": node_id,
            "action": "codex.build",
            "inputs": {"force": True, "noAudit": True},
            "admin": admin,
            "requestKey": "d" * 64,
        },
        platform="linux",
        airgapped=False,
    )
    assert codex_job["ok"] is True
    job_id = codex_job["job"]

    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: False))
    assert AdminRunner.execute_job(job_id) == 1
    failed_record = AdminJobs.read(job_id)
    assert failed_record is not None and failed_record["state"] == "failed"
    assert called == []


def test_developer_actions_wire_surfaces_pickers_airgap_and_jobs(tmp_path, monkeypatch):
    """Row A55: audit.egress surfaces, swe-bench status/pickers/compat, airgap and A19/A4 jobs."""
    from dreamference.admin.jobs import AdminJobs
    from dreamference.chat.desktop_runner import DesktopRunner
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
    from dreamference.swe_bench import swe_bench_settings
    from dreamference.swe_bench.swe_bench_run_store import SweBenchRunStore

    node_id, _states, _ = _fake_job_units(monkeypatch, Path.home())
    admin = {"id": "admin-dev", "username": "ana"}
    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: True))
    monkeypatch.setattr(DesktopRunner, "has_source", classmethod(lambda cls: True))

    parser = DreamferenceCLIController.build_parser()
    for surface in ("tui", "app", "web", "compat", "docs", "sync"):
        inputs = (
            {"surface": surface, "prompt": "ping"} if surface != "docs" else {"surface": surface}
        )
        ns = AdminRunner.build_namespace("audit.egress", inputs)
        shown = AdminRunner.show_command("audit.egress", inputs)
        assert vars(ns) == vars(parser.parse_args(shlex.split(shown)[1:])), surface
        assert ns.json is True

    for compat_val, expected in ((True, "claude"), (False, "off")):
        ns = AdminRunner.build_namespace("swe-bench.run", {"compat": compat_val})
        shown = AdminRunner.show_command("swe-bench.run", {"compat": compat_val})
        assert ns.compat == expected
        assert vars(ns) == vars(parser.parse_args(shlex.split(shown)[1:]))

    for net_action in ("codex.build", "desktop.build", "swe-bench.setup", "swe-bench.build-images"):
        blocked = AdminRunner.run(
            {"action": net_action, "inputs": {}}, platform="linux", airgapped=True
        )
        assert blocked["ok"] is False and blocked["refused"] == "airgapped", net_action

    for linux_action, linux_inputs in (
        ("audit.egress", {"surface": "web"}),
        ("codex.build", {}),
        ("codex.test", {}),
        ("swe-bench.status", {}),
    ):
        greyed = AdminRunner.run(
            {"action": linux_action, "inputs": linux_inputs}, platform="darwin", airgapped=False
        )
        assert greyed["ok"] is False and greyed["greyed"] is True, linux_action

    results_dir = tmp_path / "swe-results"
    monkeypatch.setattr(swe_bench_settings, "RESULTS_DIR", results_dir)
    (results_dir / "lists").mkdir(parents=True)
    (results_dir / "lists" / "smoke-slice.txt").write_text(
        "astropy__astropy-12907\n", encoding="utf-8"
    )
    SweBenchRunStore("nightly-run-1").write_manifest({"dataset": "verified"})

    seen_namespaces: list[argparse.Namespace] = []

    def _fake_cli(ns: argparse.Namespace) -> None:
        seen_namespaces.append(ns)
        sub = (
            getattr(ns, "audit_command", None)
            or getattr(ns, "codex_command", None)
            or getattr(ns, "swe_bench_command", None)
        )
        print(f"executed {ns.command} {sub}")

    monkeypatch.setattr(AdminRunner, "_call_command", staticmethod(_fake_cli))

    status_out = AdminRunner.run(
        {"action": "swe-bench.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert status_out["ok"] is True
    assert "nightly-run-1" in status_out["fields"]["runs"]
    assert "smoke-slice.txt" in status_out["fields"]["lists"]
    assert "high-swe" in status_out["fields"]["files"]

    pinned = AdminRunner.run(
        {"action": "swe-bench.pin-images", "inputs": {"accept": ["astropy-astropy-12907"]}},
        platform="linux",
        airgapped=False,
        lists={"swe-bench.images": ["astropy-astropy-12907"]},
    )
    assert pinned["ok"] is True
    assert seen_namespaces[-1].accept == [
        f"{swe_bench_settings.COMMUNITY_IMAGE_REPO}:astropy-astropy-12907"
    ]

    egress_start = AdminRunner.run(
        {
            "op": "job.start",
            "node": node_id,
            "action": "audit.egress",
            "inputs": {"surface": "web"},
            "admin": admin,
            "requestKey": "e" * 64,
        },
        platform="linux",
        airgapped=False,
    )
    assert egress_start["ok"] is True
    egress_job = egress_start["job"]
    assert AdminRunner.execute_job(egress_job) == 0
    egress_record = AdminJobs.read(egress_job)
    assert egress_record is not None and egress_record["state"] == "done"
    assert "executed audit egress" in AdminJobs.read_log(egress_job)[0]


def test_a44_host_check_and_root_helper_actions(monkeypatch):
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.vllm_server.host_root_helper import HostRootHelper
    from dreamference.vllm_server.host_safety_setup import (
        MANUAL_HELPER_INSTALL,
        MANUAL_HELPER_REMOVE,
        HostSafetySetup,
    )

    node_id = "node-host-a44"
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: node_id))
    monkeypatch.setattr(
        HostRootHelper,
        "status",
        classmethod(
            lambda cls: {
                "installed": True,
                "safe": True,
                "current": True,
                "works": True,
                "path": "/usr/local/sbin/ragon-node-root",
                "verbs": ["probe", "sysstat", "earlyoom", "swap", "sysctl"],
            }
        ),
    )
    monkeypatch.setattr(
        HostSafetySetup,
        "_sysstat_step",
        classmethod(
            lambda cls: {
                "name": "install sysstat",
                "why": "sar history records host stalls",
                "commands": [["apt-get", "install", "-y", "sysstat"]],
                "helper": [["sysstat"]],
            }
        ),
    )
    monkeypatch.setattr(HostSafetySetup, "_oom_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_swap_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sysctl_steps", classmethod(lambda cls: []))
    monkeypatch.setattr(HostSafetySetup, "_container_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_strix_halo_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sandbox_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "sandbox_works", classmethod(lambda cls: True))
    monkeypatch.setattr(
        HostSafetySetup,
        "_wifi_step",
        classmethod(
            lambda cls: {
                "name": "turn off Wi-Fi power saving",
                "why": "Wi-Fi power saving drops mDNS multicast",
                "commands": [["iw", "dev", "wlan0", "set", "power_save", "off"]],
            }
        ),
    )
    monkeypatch.setattr(HostSafetySetup, "_network_retry_step", classmethod(lambda cls: None))

    checked = AdminRunner.run(
        {"action": "host.check", "inputs": {}}, platform="linux", airgapped=False
    )
    assert checked["ok"] is True
    assert checked["fields"]["node"] == node_id
    assert checked["fields"]["ok"] is False
    by_id = {item["id"]: item for item in checked["fields"]["checks"]}
    assert by_id["sysstat"]["state"] == "fail"
    assert by_id["sysstat"]["fix"]["action"] == "host.setup"
    assert by_id["wifi_power_save"]["state"] == "warn"
    assert by_id["wifi_power_save"]["fix"]["kind"] == "manual"
    assert by_id["earlyoom"]["state"] == "ok"

    install_out = AdminRunner.run(
        {"action": "host.root-helper.install", "inputs": {}}, platform="linux", airgapped=False
    )
    assert install_out["ok"] is True
    assert install_out["fields"]["manual"] == MANUAL_HELPER_INSTALL
    remove_out = AdminRunner.run(
        {"action": "host.root-helper.remove", "inputs": {}}, platform="linux", airgapped=False
    )
    assert remove_out["ok"] is True
    assert remove_out["fields"]["manual"] == MANUAL_HELPER_REMOVE
    helper_status = AdminRunner.run(
        {"action": "host.root-helper.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert helper_status["ok"] is True
    assert helper_status["fields"]["works"] is True


@pytest.mark.skipif(
    sys.platform == "darwin",
    reason="the host setup runs the Linux helper verbs, which a Darwin host does not have",
)
def test_a44_host_setup_runs_only_verified_helper_verbs(monkeypatch):
    import subprocess

    from dreamference.admin.jobs import AdminJobs
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.vllm_server.host_root_helper import HostRootHelper
    from dreamference.vllm_server.host_safety_setup import HostSafetySetup

    node_id = "node-host-a44"
    admin = {"id": "u-host", "username": "ana"}
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: node_id))
    monkeypatch.setattr(
        HostRootHelper,
        "status",
        classmethod(
            lambda cls: {
                "installed": True,
                "safe": True,
                "current": True,
                "works": True,
                "path": "/usr/local/sbin/ragon-node-root",
                "verbs": ["probe", "sysstat"],
            }
        ),
    )
    monkeypatch.setattr(
        HostSafetySetup,
        "_sysstat_step",
        classmethod(
            lambda cls: {
                "name": "install sysstat",
                "why": "sar history records host stalls",
                "commands": [["apt-get", "install", "-y", "sysstat"]],
                "helper": [["sysstat"]],
            }
        ),
    )
    monkeypatch.setattr(HostSafetySetup, "_oom_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_swap_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sysctl_steps", classmethod(lambda cls: []))
    monkeypatch.setattr(HostSafetySetup, "_container_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_strix_halo_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sandbox_step", classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "sandbox_works", classmethod(lambda cls: True))
    monkeypatch.setattr(
        HostSafetySetup,
        "_wifi_step",
        classmethod(
            lambda cls: {
                "name": "turn off Wi-Fi power saving",
                "why": "Wi-Fi power saving drops mDNS multicast",
                "commands": [["iw", "dev", "wlan0", "set", "power_save", "off"]],
            }
        ),
    )
    monkeypatch.setattr(HostSafetySetup, "_network_retry_step", classmethod(lambda cls: None))
    active_units: set[str] = set()

    def fake_systemctl(_cls, args):
        verb, unit = args[0], args[-1]
        if verb == "start":
            active_units.add(unit)
        elif verb == "stop":
            active_units.discard(unit)
        elif verb == "is-active":
            return subprocess.CompletedProcess(
                list(args), 0, "active\n" if unit in active_units else "inactive\n", ""
            )
        return subprocess.CompletedProcess(list(args), 0, "", "")

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(fake_systemctl))
    root_calls: list[tuple[list[str], str]] = []

    def fake_run_as_root(cls, command: list[str], mode: str = "sudo") -> bool:
        root_calls.append((list(command), mode))
        monkeypatch.setattr(HostSafetySetup, "_sysstat_step", classmethod(lambda _c: None))
        return True

    monkeypatch.setattr(HostSafetySetup, "_run_as_root", classmethod(fake_run_as_root))
    setup_start = AdminRunner.run(
        {
            "op": "job.start",
            "node": node_id,
            "action": "host.setup",
            "inputs": {},
            "admin": admin,
            "requestKey": "f" * 64,
        },
        platform="linux",
        airgapped=False,
    )
    assert setup_start["ok"] is True
    setup_job = setup_start["job"]
    # `execute_job` reads the real platform; host setup is a Linux job, so macOS needs it pinned.
    monkeypatch.setattr("sys.platform", "linux")
    assert AdminRunner.execute_job(setup_job) == 0
    assert root_calls == [(["/usr/local/sbin/ragon-node-root", "sysstat"], "sudo -n")]
    setup_record = AdminJobs.read(setup_job)
    assert setup_record is not None and setup_record["state"] == "done"
    outcomes = {s["name"]: s["outcome"] for s in setup_record["result"]["fields"]["steps"]}
    assert outcomes["install sysstat"] == "done"
    assert outcomes["turn off Wi-Fi power saving"] == "manual"


@pytest.mark.skipif(
    sys.platform == "win32", reason="the job runs as a systemd unit, which Windows has not"
)
def test_the_log_of_a_host_setup_job_shows_what_was_done(monkeypatch):
    import subprocess

    from dreamference.admin.jobs import AdminJobs
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.vllm_server.host_safety_setup import HostSafetySetup

    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(HostSafetySetup, "steps", classmethod(lambda cls: []))

    def fix(cls):
        cls._run_as_root(["echo", "Setting up sysstat"], "root")
        return {"ok": True, "steps": [{"name": "install sysstat", "outcome": "done"}]}

    monkeypatch.setattr(HostSafetySetup, "setup_admin", classmethod(fix))
    monkeypatch.setattr(
        AdminJobs,
        "systemctl",
        classmethod(lambda cls, args: subprocess.CompletedProcess(list(args), 0, "active\n", "")),
    )
    started = AdminRunner.run(
        {
            "op": "job.start",
            "node": NodeIdentity.ensure(),
            "action": "host.setup",
            "inputs": {},
            "admin": {"id": "u-host", "username": "ana"},
            "requestKey": "e" * 64,
        },
        platform="linux",
        airgapped=False,
    )
    if not started["ok"]:
        pytest.fail(str(started))
    if AdminRunner.execute_job(started["job"]) != 0:
        pytest.fail(str(AdminJobs.read(started["job"])))
    assert "Setting up sysstat" in AdminJobs.read_log_tail(started["job"], 4096)


@pytest.mark.skipif(
    sys.platform == "win32", reason="the job runs as a systemd unit, which Windows has not"
)
@pytest.mark.parametrize("fails", [False, True])
def test_a_handler_that_prints_a_secret_leaves_nothing_in_the_jobs_log(monkeypatch, fails):
    import subprocess

    from dreamference.admin.jobs import AdminJobs
    from dreamference.admin.runner import KEPT_OUTPUT, SECRET_OUTPUT
    from dreamference.node.node_identity import NodeIdentity

    assert not KEPT_OUTPUT & SECRET_OUTPUT
    ran = []

    def prints(inputs):
        ran.append(inputs)
        print("sk-SYNTHETIC-1")
        subprocess.run(["sh", "-c", "echo sk-SYNTHETIC-2; echo sk-SYNTHETIC-3 >&2"], check=True)
        if fails:
            raise RuntimeError("sk-SYNTHETIC-4")
        return {"ok": True, "summary": "The forge is on."}

    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(AdminRunner, "forge_on", staticmethod(prints))
    monkeypatch.setattr(
        AdminJobs,
        "systemctl",
        classmethod(lambda cls, args: subprocess.CompletedProcess(list(args), 0, "active\n", "")),
    )
    started = AdminRunner.run(
        {
            "op": "job.start",
            "node": NodeIdentity.ensure(),
            "action": "forge.on",
            "inputs": {},
            "admin": {"id": "u-host", "username": "ana"},
            "requestKey": "d" * 64,
        },
        platform="linux",
        airgapped=False,
    )
    assert started["ok"], started
    assert AdminRunner.execute_job(started["job"]) == int(fails)
    assert ran == [{}]
    assert AdminJobs.read_log_tail(started["job"], 4096) == ""
    assert "SYNTHETIC" not in json.dumps(AdminJobs.read(started["job"]))


def test_t17_a1f3_airgap_switch_persists_and_blocks_every_net_action(tmp_path, monkeypatch):
    """T17 after the switch: `airgap.set` writes config, reads back fail-closed, and blocks Net."""
    from dreamference.config.config_path_resolver import ConfigPathResolver

    monkeypatch.chdir(tmp_path)
    monkeypatch.delenv("DREAMFERENCE_RAGON_AIRGAPPED", raising=False)
    monkeypatch.delenv("DREAMFERENCE_CONFIG_PATH", raising=False)

    called: list[str] = []
    monkeypatch.setattr(
        AdminRunner, "_call_command", classmethod(lambda cls, ns: called.append(str(ns.command)))
    )

    initial = AdminRunner.run({"action": "airgap.status", "inputs": {}}, platform="linux")
    assert initial["ok"] is True
    assert initial["fields"]["level"] == "off"
    assert initial["fields"]["configured"] == "off"
    assert initial["fields"]["configWritable"] is True
    assert initial["fields"]["lastAudit"] is None

    switched_on = AdminRunner.run(
        {"action": "airgap.set", "inputs": {"level": "on"}}, platform="linux"
    )
    assert switched_on["ok"] is True
    assert switched_on["fields"]["level"] == "on"
    assert switched_on["fields"]["configured"] == "on"
    assert AdminRunner.airgap_level() == "on"
    assert 'ragon_airgapped = "on"' in ConfigPathResolver.user_path().read_text(encoding="utf-8")

    actions = catalogue.load_catalogue()["actions"]
    net_actions = [
        name for name, entry in actions.items() if entry["network"] and "planned" not in entry
    ]
    assert len(net_actions) > 20
    for action in net_actions:
        req_inputs = {
            f: _sample(k) for f, k in actions[action]["inputs"].items() if not str(k).endswith("?")
        }
        out = AdminRunner.run({"action": action, "inputs": req_inputs}, platform="linux")
        if out.get("refused") == "inputs" or out.get("refused") == "no_source":
            continue
        assert out.get("refused") == "airgapped", f"{action}: {out}"
    assert called == []

    # `airgap.set` itself has `network: false`, so turning air-gap back off succeeds when no
    # stricter tier holds the node at `on`.
    switched_off = AdminRunner.run(
        {"action": "airgap.set", "inputs": {"level": "off"}}, platform="linux"
    )
    assert switched_off["ok"] is True
    assert switched_off["fields"]["level"] == "off"
    assert AdminRunner.airgap_level() == "off"

    google_start = AdminRunner.run({"action": "google.start", "inputs": {}}, platform="linux")
    assert google_start["ok"] is True
    assert called == ["google"]


def test_the_admin_air_gap_reads_a_link_to_nothing_as_on_and_no_file_as_off(tmp_path, monkeypatch):
    """A policy path that leads nowhere is not checked, so it is an air gap; no file is none."""
    from dreamference.config.config_path_resolver import ConfigPathResolver

    folder = tmp_path / "dreamference"
    user_path = folder / "config.toml"
    monkeypatch.setattr(ConfigPathResolver, "user_path", classmethod(lambda cls: user_path))
    assert AdminRunner._read_configured_airgap() == ("off", True)
    folder.mkdir()
    assert AdminRunner._read_configured_airgap() == ("off", True)
    user_path.write_text('ragon_airgapped = "off"\n', encoding="utf-8")
    assert AdminRunner._read_configured_airgap() == ("off", True)
    user_path.unlink()

    for target in (tmp_path / "gone.toml", user_path):
        user_path.symlink_to(target)
        assert AdminRunner._read_configured_airgap() == ("on", False), target
        user_path.unlink()

    folder.rmdir()
    folder.symlink_to(tmp_path / "gone")
    assert AdminRunner._read_configured_airgap() == ("on", False)
    folder.unlink()
    folder.write_text("not a folder", encoding="utf-8")
    assert AdminRunner._read_configured_airgap() == ("on", False)


def test_a1f3_airgap_stricter_tiers_and_unwritable_targets_refuse_and_rollback(
    tmp_path, monkeypatch
):
    """Stricter tiers (env, repo config, unavailable resolver) refuse lowering to `off` cleanly."""
    import os
    import stat

    from dreamference.config.airgapped_resolver import AirgappedResolver
    from dreamference.config.config_path_resolver import ConfigPathResolver

    work_repo = tmp_path / "repo"
    work_repo.mkdir()
    monkeypatch.chdir(work_repo)
    monkeypatch.delenv("DREAMFERENCE_RAGON_AIRGAPPED", raising=False)
    monkeypatch.delenv("DREAMFERENCE_CONFIG_PATH", raising=False)

    is_posix = os.name == "posix"
    user_path = ConfigPathResolver.user_path()
    user_path.parent.mkdir(parents=True, exist_ok=True)
    seed_bytes = (
        b'hf_token = "hf_test_token_12345"\nragon_airgapped = "on"\n\n[night]\nbest_of = 3\n'
    )
    user_path.write_bytes(seed_bytes)
    if is_posix:
        user_path.chmod(0o600)

    prior_umask = os.umask(0o022)
    try:
        # 1. Environment override prevents lowering to `off` and restores config bytes + 0600 mode.
        monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "on")
        env_refused = AdminRunner.run(
            {"action": "airgap.set", "inputs": {"level": "off"}}, platform="linux"
        )
        assert (env_refused["ok"], env_refused["refused"]) == (False, "stricter_tier")
        assert "DREAMFERENCE_RAGON_AIRGAPPED" in env_refused["summary"]
        assert (user_path.read_bytes(), AdminRunner.airgap_level()) == (seed_bytes, "on")
        assert not is_posix or stat.S_IMODE(user_path.stat().st_mode) == 0o600
        monkeypatch.delenv("DREAMFERENCE_RAGON_AIRGAPPED")

        # 2. Repository `dreamference.toml` stricter tier prevents lowering to `off` under umask 0002.
        os.umask(0o002)
        repo_cfg = work_repo / "dreamference.toml"
        repo_cfg.write_text('ragon_airgapped = "on"\n', encoding="utf-8")
        repo_refused = AdminRunner.run(
            {"action": "airgap.set", "inputs": {"level": "off"}}, platform="linux"
        )
        assert (repo_refused["ok"], repo_refused["refused"]) == (False, "stricter_tier")
        assert "stricter configuration file" in repo_refused["summary"]
        assert (user_path.read_bytes(), repo_cfg.read_text(encoding="utf-8")) == (
            seed_bytes,
            'ragon_airgapped = "on"\n',
        )
        assert not is_posix or stat.S_IMODE(user_path.stat().st_mode) == 0o600
        repo_cfg.unlink()

        # 3. Missing/broken canonical `ragon airgapped` binary fails closed (`resolver_unavailable`).
        monkeypatch.setattr(
            AirgappedResolver,
            "binary",
            classmethod(lambda cls: str(tmp_path / "missing-ragon-binary")),
        )
        missing_refused = AdminRunner.run(
            {"action": "airgap.set", "inputs": {"level": "off"}}, platform="linux"
        )
        assert (missing_refused["ok"], missing_refused["refused"], user_path.read_bytes()) == (
            False,
            "resolver_unavailable",
            seed_bytes,
        )
        assert not is_posix or stat.S_IMODE(user_path.stat().st_mode) == 0o600

        # 4. Malformed existing user `config.toml` refuses and preserves bytes + 0600 mode.
        bad_bytes = b"ragon_airgapped = [\n"
        user_path.write_bytes(bad_bytes)
        if is_posix:
            user_path.chmod(0o600)
        bad_refused = AdminRunner.run(
            {"action": "airgap.set", "inputs": {"level": "on"}}, platform="linux"
        )
        assert (bad_refused["ok"], bad_refused["refused"], user_path.read_bytes()) == (
            False,
            "config_unwritable",
            bad_bytes,
        )
        assert not is_posix or stat.S_IMODE(user_path.stat().st_mode) == 0o600
    finally:
        os.umask(prior_umask)

    # Show command renders canonical launcher CLI for `airgap.status` and `airgap.set`.
    assert (
        AdminRunner.show_command("airgap.status", {}),
        AdminRunner.show_command("airgap.set", {"level": "on"}),
    ) == ("ragon airgapped", "ragon airgapped default on")


def test_a51_sidecar_status_and_audit_projection(tmp_path, monkeypatch):
    """Sidecars status adapters project running, memory, settings, and latest egress audit."""
    from dreamference.chat import image_search_sidecar
    from dreamference.runner.codex_installer import CodexInstaller

    audit_dir = Path(CodexInstaller.home_dir()) / "audit"
    audit_dir.mkdir(parents=True, exist_ok=True)
    (audit_dir / "20261205-230000-exec.json").write_text(
        json.dumps(
            {
                "at": "2026-12-05T23:00:00Z",
                "session": "exec",
                "verdict": "fail",
                "problems": ["unexpected 198.51.100.7:443"],
            }
        ),
        encoding="utf-8",
    )
    (audit_dir / "20261206-081500-web.json").write_text(
        json.dumps(
            {"at": "2026-12-06T08:15:00Z", "session": "web", "verdict": "pass", "problems": []}
        ),
        encoding="utf-8",
    )

    img_store = tmp_path / "img-cfg" / "data" / "images"
    img_store.mkdir(parents=True, exist_ok=True)
    (img_store / "0123456789abcdef.jpg").write_bytes(b"\xff\xd8\xff")
    (img_store / "not-an-image.txt").write_text("ignored", encoding="utf-8")
    monkeypatch.setattr(image_search_sidecar, "IMAGE_STORE_DIR", str(img_store))

    containers = {
        "dreamference-searxng": ("running", 134_217_728),
        "dreamference-gmail": ("running", 67_108_864),
        "dreamference-image-search": ("running", 96_468_992),
        "dreamference-siglip": ("running", 268_435_456),
        "dreamference-stt": ("exited", None),
    }
    monkeypatch.setattr(
        AdminRunner,
        "_sidecar_container_info",
        classmethod(lambda cls, name: containers.get(name, ("", None))),
    )
    monkeypatch.setattr(
        AdminRunner,
        "_searxng_engine_counts",
        classmethod(
            lambda cls, running: {
                "healthyEngines": 4 if running else None,
                "suspendedEngines": 1 if running else None,
                "failingEngines": 0 if running else None,
            }
        ),
    )

    status = AdminRunner.run(
        {"action": "airgap.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert status["ok"] is True
    assert status["fields"]["lastAudit"] == {
        "at": "2026-12-06T08:15:00Z",
        "session": "web",
        "verdict": "pass",
        "problemCount": 0,
    }
    by_id = {item["id"]: item for item in status["fields"]["items"]}
    assert set(by_id) == {
        "searxng",
        "google",
        "images",
        "voice",
        "codex",
        "code",
        "docs",
        "desktop",
    }
    assert by_id["searxng"]["running"] is True
    assert by_id["searxng"]["memoryBytes"] == 134_217_728
    assert by_id["images"]["memoryBytes"] == 96_468_992 + 268_435_456
    assert by_id["images"]["settings"]["storedImages"] == 1
    assert by_id["voice"]["running"] is False and by_id["voice"]["enabled"] is True

    searx_out = AdminRunner.run(
        {"action": "searxng.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert searx_out["ok"] is True
    assert searx_out["fields"]["settings"]["healthyEngines"] == 4
    assert "198.51.100.7" not in json.dumps(status)


def test_a51_sidecar_secret_scrubbing_fail_closed(tmp_path, monkeypatch):
    """Planted SearXNG, Google OAuth/service, and Image Search secrets never leave the runner."""
    from dreamference.chat import gmail_credentials, image_search_sidecar
    from dreamference.chat.searxng_sidecar import SearxngSidecar

    searx_dir = Path(SearxngSidecar.config_dir())
    searx_dir.mkdir(parents=True, exist_ok=True)
    (searx_dir / "settings.yml").write_text(
        '# ragon-admin searxng settings v3\nserver:\n  secret_key: "SEARX-SECRET-9911"\n',
        encoding="utf-8",
    )
    gmail_dir = tmp_path / "gmail-cfg"
    gmail_dir.mkdir(parents=True, exist_ok=True)
    (gmail_dir / "service-secret").write_text("GMAIL-SVC-SECRET-8822\n", encoding="utf-8")
    creds_file = gmail_dir / "credentials.json"
    creds_file.write_text(
        json.dumps(
            {
                "accounts": [
                    {
                        "email": "private.person@example.org",
                        "access_token": "YA29-OAUTH-SECRET-7733",
                        "refresh_token": "1//REFRESH-SECRET-6644",
                    }
                ]
            }
        ),
        encoding="utf-8",
    )
    monkeypatch.setattr(gmail_credentials, "CREDENTIALS_DIR", str(gmail_dir))
    monkeypatch.setattr(gmail_credentials, "CREDENTIALS_FILE", str(creds_file))
    monkeypatch.setattr(
        gmail_credentials.GmailCredentials,
        "load",
        classmethod(
            lambda cls: [{"email": "private.person@example.org", "token": "YA29-OAUTH-SECRET-7733"}]
        ),
    )
    img_secret = tmp_path / "img-secret"
    img_secret.write_text("IMG-SHARED-SECRET-5511\n", encoding="utf-8")
    monkeypatch.setattr(image_search_sidecar, "IMAGE_SEARCH_SECRET_FILE", str(img_secret))

    google_status = AdminRunner.run(
        {"action": "google.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert google_status["ok"] is True
    assert google_status["fields"]["settings"]["connectedAccounts"] == 1

    def noisy_google(_ns):
        print(
            "connected private.person@example.org with YA29-OAUTH-SECRET-7733 "
            "and GMAIL-SVC-SECRET-8822 and SEARX-SECRET-9911 and IMG-SHARED-SECRET-5511"
        )

    monkeypatch.setattr(AdminRunner, "_call_command", noisy_google)
    started = AdminRunner.run(
        {"action": "google.start", "inputs": {}}, platform="linux", airgapped=False
    )
    assert started["ok"] is True
    combined = json.dumps({"google": google_status, "started": started})
    for planted in (
        "SEARX-SECRET-9911",
        "GMAIL-SVC-SECRET-8822",
        "YA29-OAUTH-SECRET-7733",
        "1//REFRESH-SECRET-6644",
        "IMG-SHARED-SECRET-5511",
        "private.person@example.org",
    ):
        assert planted not in combined, planted


def _setup_a53_node_fixture(tmp_path, monkeypatch):
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
    from dreamference.remote.remote_settings import RemoteSettings
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    if shutil.which("openssl") is None:
        pytest.skip("RemoteCertificateAuthority shells out to openssl, absent on this machine")
    node_uuid = "7bf13a7f-0d54-4e56-9c46-50be82abfb5b"
    box_host = "box.example.test"
    planted_secret = "SYNTHETIC-ISSUER-SSH-SECRET-9911"
    id_file = tmp_path / "node-id"
    id_file.write_text(node_uuid + "\n", encoding="utf-8")
    monkeypatch.setattr(NodeIdentity, "path", classmethod(lambda cls: id_file))
    monkeypatch.setattr(RemoteSettings, "folder", classmethod(lambda cls: tmp_path / "remote"))
    monkeypatch.setattr(ModelGateTls, "directory", classmethod(lambda cls: tmp_path / "tls"))
    monkeypatch.setattr(
        ModelGateTls, "names", classmethod(lambda cls: ["node.example.test", "localhost"])
    )
    tls_dir = ModelGateTls.ensure()
    RemoteSettings.write(
        {
            "dns_name": box_host,
            "overlay_name": RemoteSettings.overlay_name(node_uuid),
            "ssh": planted_secret,
        }
    )
    assert RemoteCertificateAuthority.ensure(box_host)
    control = RemoteCertificateAuthority.issue("control-plane", [box_host])
    relay = RemoteCertificateAuthority.issue("relay", [box_host])
    assert control is not None and relay is not None
    RemoteSettings.write_private("server/tls.crt", control[0].read_text(encoding="utf-8"))
    RemoteSettings.write_private("server/tls.key", planted_secret)
    return node_uuid, box_host, planted_secret, id_file, tls_dir


def test_a53_cert_list_binds_node_uuid_and_projects_all_user_keys(tmp_path, monkeypatch):
    """A53 `cert.list` binds node UUID and projects active/revoked regular keys without secrets."""
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes

    from dreamference.accounts.accounts_store import AccountsStore
    from dreamference.accounts.lifecycle import AccountLifecycle
    from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT

    node_uuid, box_host, planted_secret, _id_file, tls_dir = _setup_a53_node_fixture(
        tmp_path, monkeypatch
    )
    store_path = Path.home() / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
    store = AccountsStore(store_path, audit_sink=lambda _line: None)
    try:
        admin_user = store.create_user("root", "strong-admin-pass")
        store.create_user("ana", "member-pass")
        raw_live_key = store.mint_key("ana", "ci-runner")
        store.verify_key(raw_live_key)
        raw_revoked_key = store.mint_key("root", f"deploy-{raw_live_key}")
        root_entry = next(
            item for item in store.regular_key_inventory() if item["username"] == "root"
        )
        AccountLifecycle(store).stop_regular_key(
            root_entry["user_id"], root_entry["key_ref"], "root"
        )
    finally:
        store.db.close()

    actor = {"id": admin_user["user_id"], "username": "root"}
    out = AdminRunner.run(
        {"action": "cert.list", "inputs": {}, "admin": actor}, platform="linux", airgapped=False
    )
    assert out["ok"] is True
    fields = out["fields"]
    assert fields["nodeId"] == node_uuid and fields["certificatesUnavailable"] is False
    assert fields["regularKeysUnavailable"] is False
    by_service = {row["service"]: row for row in fields["certificates"]}
    gate_leaf = x509.load_pem_x509_certificate((tls_dir / SERVER_CERT).read_bytes())
    gate_ca = x509.load_pem_x509_certificate((tls_dir / CA_CERT).read_bytes())
    assert by_service["model_gate"] == {
        "nodeId": node_uuid,
        "service": "model_gate",
        "state": "available",
        "renewal": "unavailable",
        "revocation": "unavailable",
        "renewable": False,
        "revocable": False,
        "evidence": "configured_listener_file",
        "expiresAt": gate_leaf.not_valid_after_utc.isoformat(),
        "fingerprint": gate_leaf.fingerprint(hashes.SHA256()).hex(),
        "issuerFingerprint": gate_ca.fingerprint(hashes.SHA256()).hex(),
    }
    expected_key_count = 2
    assert len(fields["regularKeys"]) == expected_key_count
    active_key = next(item for item in fields["regularKeys"] if item["username"] == "ana")
    revoked_key = next(item for item in fields["regularKeys"] if item["username"] == "root")
    assert active_key["status"] == "active" and active_key["revocable"] is True
    assert revoked_key["status"] == "revoked" and revoked_key["name"] == "deploy-[redacted]"
    wire = json.dumps(out)
    for forbidden in (
        planted_secret,
        raw_live_key,
        raw_revoked_key,
        "-----BEGIN",
        str(tls_dir),
        box_host,
    ):
        assert forbidden not in wire, forbidden


def test_a53_cert_list_fail_closed_and_mutations_stay_parked(tmp_path, monkeypatch):
    """Missing node-id, secondary role, and `cert.renew`/`cert.revoke` fail closed safely."""
    from dreamference.remote.remote_public_certificate import RemotePublicCertificate
    from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY

    node_uuid, _box_host, _secret, id_file, tls_dir = _setup_a53_node_fixture(tmp_path, monkeypatch)
    other_uuid = "629ae2cd-4a80-4dcb-ae3f-a3c6b0cef09c"
    actor = {"id": "0" * 32, "username": "root"}

    id_file.write_bytes(b"\xff")
    missing_out = AdminRunner.run(
        {"action": "cert.list", "inputs": {}, "admin": actor}, platform="linux", airgapped=False
    )
    assert missing_out["fields"]["certificatesUnavailable"] is True
    assert missing_out["fields"]["certificatesReason"] == "node_identity_unavailable"
    assert missing_out["fields"]["certificates"] == [] and missing_out["fields"]["nodeId"] is None

    id_file.write_text(other_uuid + "\n", encoding="utf-8")
    sec_home = tmp_path / "secondary-home"
    (sec_home / ".config" / "dreamference").mkdir(parents=True)
    (sec_home / ".config" / "dreamference" / "node-advertise.json").write_text(
        json.dumps({"primary": node_uuid, "auth": "secondary"}), encoding="utf-8"
    )
    with monkeypatch.context() as sec_ctx:
        sec_ctx.setenv("HOME", str(sec_home))
        sec_ctx.setenv("USERPROFILE", str(sec_home))  # Windows resolves `~` from this
        sec_out = AdminRunner.run({"action": "cert.list", "inputs": {}}, platform="linux")
    assert sec_out["fields"]["nodeId"] == other_uuid
    assert (
        sec_out["fields"]["regularKeys"] is None
        and sec_out["fields"]["regularKeysUnavailable"] is True
    )
    assert not (sec_home / ".local" / "share" / "dreamference" / "accounts").exists()

    id_file.write_text(node_uuid + "\n", encoding="utf-8")
    for mut_action in ("cert.renew", "cert.revoke"):
        mut_out = AdminRunner.run(
            {"action": mut_action, "inputs": {"cert": "model_gate"}, "admin": actor},
            platform="linux",
            airgapped=False,
        )
        assert mut_out["ok"] is False and mut_out["greyed"] is True
        assert mut_out["refused"] == "cert_lifecycle_unavailable"

    job_revoke = AdminRunner.run(
        {
            "op": "job.start",
            "node": node_uuid,
            "action": "cert.revoke",
            "inputs": {"cert": "model_gate"},
            "admin": actor,
            "requestKey": "a" * 64,
        },
        platform="linux",
        airgapped=False,
    )
    assert job_revoke["ok"] is False and job_revoke["refused"] == "cert_lifecycle_unavailable"
    assert (tls_dir / SERVER_CERT).is_file() and (tls_dir / SERVER_KEY).is_file()
    assert (tls_dir / CA_CERT).is_file() and RemotePublicCertificate.served_files()[0].is_file()


def test_group_control_runs_the_audited_cli_only_on_the_primary(monkeypatch):
    import subprocess

    from dreamference.admin.accounts import AdminAccounts

    calls = []

    def record(args, **options):
        calls.append(args[1:])
        options["stdout"].write(b"Named.")
        return SimpleNamespace(returncode=0)

    monkeypatch.setattr(subprocess, "run", record)
    request = {
        "action": "chat.group.member-add",
        "inputs": {"messenger": "matrix", "group": "matrix:!room", "user": "member"},
    }
    assert not AdminRunner.run(request, platform="linux", airgapped=False)["ok"]
    request["admin"] = {"id": "owner", "username": "owner"}
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda self: False)
    assert not AdminRunner.run(request, platform="linux", airgapped=False)["ok"]
    assert calls == []
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda self: True)
    assert AdminRunner.run(request, platform="linux", airgapped=False)["ok"]
    assert calls == [["chat", "matrix", "group", "members", "add", "matrix:!room", "member"]]


def test_the_read_worker_answers_the_web_admins_pickers():
    """The web server asks the warm worker for every picker's values (`services.restart` and others)."""
    import io
    import json

    from dreamference.admin.update_power_actions import SERVICE_UNITS

    question = json.dumps({"op": "choices", "list": "node.services", "_rid": 7}) + "\n"
    stdout = io.StringIO()
    AdminRunner.main(io.StringIO(question), stdout, read_worker=True)
    answer = json.loads(stdout.getvalue().splitlines()[1])
    assert answer["ok"] is True and answer["_rid"] == 7
    assert [item["id"] for item in answer["fields"]["items"]] == list(SERVICE_UNITS)


def test_read_worker_serves_multiple_reads_and_refuses_changes_and_jobs():
    import io
    import json

    requests = (
        "\n".join(
            [
                json.dumps({"action": "labs.list", "inputs": {}, "_rid": 11}),
                json.dumps(
                    {
                        "action": "labs.set",
                        "inputs": {"switch": "sample", "on": True},
                        "admin": {"id": "a1", "username": "alice"},
                        "_rid": 12,
                    }
                ),
                json.dumps({"action": "diag.bundle", "inputs": {"node": "node-a"}}),
                json.dumps({"op": "job.start", "action": "backup.now", "inputs": {}}),
                json.dumps({"action": "host.root-helper.install", "inputs": {}, "_rid": 15}),
            ]
        )
        + "\n"
    )
    stdout = io.StringIO()
    code = AdminRunner.main(io.StringIO(requests), stdout, read_worker=True)
    assert code == 0
    lines = [json.loads(line) for line in stdout.getvalue().strip().splitlines()]
    assert lines[0] == {"ready": True, "mode": "read-only"}
    assert lines[1]["ok"] is True and lines[1]["_rid"] == 11
    assert "switches" in lines[1]["fields"]
    assert (
        lines[2]["ok"] is False
        and lines[2]["refused"] == "read_only_worker"
        and lines[2]["_rid"] == 12
    )
    assert lines[3]["ok"] is False and lines[3]["refused"] == "read_only_worker"
    assert lines[4]["ok"] is False and lines[4]["refused"] == "read_only_worker"
    assert lines[5]["_rid"] == 15
    if sys.platform == "linux":
        assert lines[5]["ok"] is True and "command" in lines[5]["fields"]
    else:  # the root helper is Linux only: the worker answers with the greyed reason
        assert lines[5]["ok"] is False and lines[5]["greyed"] is True
        assert lines[5].get("refused") != "read_only_worker"
    assert (
        AdminRunner.main(
            io.StringIO(""), io.StringIO(), job_id="0123456789abcdef", read_worker=True
        )
        == 1
    )


def test_a_retry_with_other_inputs_under_the_same_request_key_is_refused(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    node, _, calls = _fake_job_units(monkeypatch, Path.home())
    request = {
        "op": "job.start",
        "node": node,
        "requestKey": "c" * 64,
        "action": "server.stop",
        "inputs": {"port": 8000},
        "admin": {"id": "u1", "username": "admin"},
    }
    first = _exec_json(request)
    changed = _exec_json({**request, "inputs": {"port": 8001}})
    assert (changed["ok"], changed["refused"]) == (False, "intent_changed")
    assert _exec_json(request)["job"] == first["job"]
    assert sum(args[0] == "start" for args in calls) == 1
    with AdminJobs.request_receipts() as db:
        stored = db.execute("SELECT intent, expires FROM start_receipts").fetchone()
    # A digest, so no input stands in it; looking for "8000" itself is red by chance.
    assert re.fullmatch(r"[0-9a-f]{64}", stored[0])
    assert stored[1] - AdminJobs.now().timestamp() > 23 * 60 * 60


def test_a_receipt_store_from_before_the_intent_column_still_answers(monkeypatch):
    import sqlite3

    from dreamference.admin.jobs import AdminJobs

    _fake_job_units(monkeypatch, Path.home())
    path = AdminJobs.private_dir(AdminJobs.jobs_dir()) / ".requests.sqlite"
    with sqlite3.connect(path) as db:
        db.execute(
            "CREATE TABLE start_receipts "
            "(request TEXT PRIMARY KEY, node TEXT, job TEXT, action TEXT, expires INTEGER)"
        )
        db.execute(
            "INSERT INTO start_receipts VALUES ('k', 'n', 'j', 'server.stop', ?)",
            (int(AdminJobs.now().timestamp()) + 600,),
        )
    with AdminJobs.request_receipts() as db:
        assert AdminJobs.receipt(db, "k") == {"node": "n", "job": "j", "action": "server.stop"}
        assert AdminJobs.same_intent(db, "k", "anything")


@pytest.mark.parametrize("op", ["job.receipt", "job.reserve"])
def test_a_receipt_lookup_with_other_inputs_is_refused(monkeypatch, op):
    node, _, _ = _fake_job_units(monkeypatch, Path.home())
    request = {
        "op": "job.start",
        "node": node,
        "requestKey": "b" * 64,
        "action": "server.stop",
        "inputs": {"port": 8000},
        "admin": {"id": "u1", "username": "admin"},
    }
    job = _exec_json(request)["job"]
    lookup = {"op": op, "node": node, "action": "server.stop", "requestKey": "b" * 64}
    assert _exec_json({**lookup, "inputs": {"port": 8000}})["job"] == job
    changed = _exec_json({**lookup, "inputs": {"port": 8001}})
    assert (changed["ok"], changed["refused"]) == (False, "intent_changed")


def test_a_member_job_keeps_the_digest_of_its_reservation(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    _fake_job_units(monkeypatch, Path.home())
    member, key = "22222222-2222-4222-8222-222222222222", "a" * 64
    reserve = {
        "op": "job.reserve",
        "node": member,
        "action": "server.stop",
        "requestKey": key,
        "inputs": {"port": 8000},
    }
    assert _exec_json(reserve)["job"] is None
    assert _exec_json({**reserve, "inputs": {"port": 8001}})["refused"] == "intent_changed"
    with AdminJobs.request_receipts() as db:
        record = {"node": member, "id": "abcdef0123456789", "action": "server.stop"}
        AdminJobs.bind_receipt(db, key, record)
    changed = _exec_json({**reserve, "op": "job.receipt", "inputs": {"port": 8001}})
    assert changed["refused"] == "intent_changed"


def test_the_receipt_key_is_created_once_and_never_rewritten(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    _fake_job_units(monkeypatch, Path.home())
    first = AdminJobs.intent("server.stop", {})
    assert AdminJobs.intent("server.stop", {}) == first
    path = AdminJobs.jobs_dir() / ".intent.key"
    path.write_bytes(b"short")
    with pytest.raises(ValueError, match="receipt key"):
        AdminJobs.intent("server.stop", {})
    assert path.read_bytes() == b"short"
    assert sorted(p.name for p in path.parent.glob(".intent.key*")) == [".intent.key"]


def test_a_member_replays_only_the_same_request(monkeypatch):
    from dreamference.node.node_admin_hop import NodeAdminHop
    from dreamference.node.node_serve import NodeServe

    node, _, _ = _fake_job_units(monkeypatch, Path.home())
    started = []

    def start(envelope, before_unit=None):
        record = {"node": node, "id": "abcdef0123456789", "action": envelope["action"]}
        before_unit(record)
        started.append(record)
        return {"ok": True, "job": record["id"], "node": node, "action": record["action"]}

    monkeypatch.setattr(NodeServe, "admin_jobs_supported", classmethod(lambda cls: True))
    monkeypatch.setattr(NodeAdminHop, "hop_start_vet", classmethod(lambda cls, action: None))
    monkeypatch.setattr(NodeAdminHop, "hop_job_start", staticmethod(start))
    monkeypatch.setattr(NodeAdminHop, "hop_exclusive", staticmethod(lambda env, run: run(env)))
    envelope = {"requestKey": "9" * 64, "action": "server.stop", "inputs": {"port": 8000}}
    first = NodeAdminHop.hop_start_once(envelope)
    assert NodeAdminHop.hop_start_once(envelope)["job"] == first["job"]
    for changed in ({"inputs": {"port": 8001}}, {"action": "server.start"}):
        refused = NodeAdminHop.hop_start_once({**envelope, **changed})
        assert refused["ok"] is False and "intent_changed" in str(refused)
    assert len(started) == 1


@pytest.mark.parametrize("platform", ["win32", "darwin"])
def test_read_worker_and_oneshot_runner_support_windows_and_macos_contracts(
    monkeypatch, tmp_path, platform
):
    import io
    import json
    import os
    import sys

    home = tmp_path / f"home-{platform}"
    cfg = home / ".config" / "dreamference"
    cfg.mkdir(parents=True)
    node_id = "11111111-1111-4111-8111-111111111111"
    (cfg / "node-id").write_text(node_id, encoding="utf-8")
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setattr(AdminRunner, "platform_name", classmethod(lambda _cls: platform))
    if platform == "win32":
        for attr in ("O_DIRECTORY", "O_NOFOLLOW", "O_NONBLOCK", "getuid"):
            monkeypatch.delattr(os, attr, raising=False)

    # 1. Warm read-only worker answers reads + availability + job.receipt(inline=True) with BOM.
    worker_in = (
        "\ufeff"
        + "\n".join(
            [
                json.dumps({"action": "labs.list", "inputs": {}, "_rid": 1}),
                json.dumps({"action": "dashboard.summary", "inputs": {}, "_rid": 2}),
                json.dumps({"action": "backup.status", "inputs": {}, "_rid": 3}),
                json.dumps({"op": "availability", "_rid": 4}),
                json.dumps(
                    {
                        "op": "job.receipt",
                        "node": node_id,
                        "action": "labs.set",
                        "requestKey": "a" * 64,
                        "inline": True,
                        "_rid": 5,
                    }
                ),
                json.dumps(
                    {
                        "action": "labs.set",
                        "inputs": {"switch": "diffusion_sidecar", "on": True},
                        "_rid": 6,
                    }
                ),
            ]
        )
        + "\n"
    )
    worker_out = io.StringIO()
    assert AdminRunner.main(io.StringIO(worker_in), worker_out, read_worker=True) == 0
    replies = [json.loads(line) for line in worker_out.getvalue().strip().splitlines()]
    assert replies[0] == {"ready": True, "mode": "read-only"}
    assert replies[1]["ok"] is True and replies[1]["_rid"] == 1
    assert replies[2]["ok"] is True and replies[2]["_rid"] == 2
    assert replies[3]["ok"] is True and replies[3]["_rid"] == 3
    assert (
        replies[4]["ok"] is True
        and replies[4]["fields"]["platform"] == platform
        and replies[4]["_rid"] == 4
    )
    assert replies[5]["ok"] is True and replies[5]["job"] is None and replies[5]["_rid"] == 5
    assert replies[6]["ok"] is False and replies[6]["refused"] == "read_only_worker"

    # 2. Fresh one-shot process reconfigures non-UTF-8 Windows console streams and executes writes.
    reconfigured: list[str] = []

    class _AnsiPipe(io.TextIOWrapper):
        def reconfigure(self, **kwargs):
            reconfigured.append(str(kwargs.get("encoding")))
            return super().reconfigure(**kwargs)

    raw_in = io.BytesIO(
        (
            "\ufeff"
            + json.dumps(
                {
                    "action": "labs.set",
                    "inputs": {"switch": "diffusion_sidecar", "on": True},
                    "admin": {"id": "u1", "username": "Ragón"},
                }
            )
        ).encode("utf-8")
    )
    raw_out = io.BytesIO()
    ansi_stdin = _AnsiPipe(raw_in, encoding="cp1252")
    ansi_stdout = _AnsiPipe(raw_out, encoding="cp1252")
    monkeypatch.setattr(sys, "stdin", ansi_stdin)
    monkeypatch.setattr(sys, "stdout", ansi_stdout)
    assert AdminRunner.main() == 0
    assert reconfigured == ["utf-8", "utf-8"]
    one_shot = json.loads(raw_out.getvalue().decode("utf-8"))
    assert one_shot["ok"] is True

    # 3. Job list and inline receipt reads work cleanly on Windows and macOS too.
    jobs_reply = AdminRunner.run({"op": "job.list", "node": node_id}, platform=platform)
    assert jobs_reply["ok"] is True and jobs_reply["jobs"] == []


def test_a_job_request_id_reused_for_something_else_is_a_conflict(monkeypatch):
    node, _, calls = _fake_job_units(monkeypatch, Path.home())
    start = {
        "op": "job.start",
        "node": node,
        "requestKey": "e" * 64,
        "action": "server.stop",
        "inputs": {},
        "admin": {"id": "u1", "username": "admin"},
    }
    assert AdminRunner.run(start)["ok"] is True
    started = len(calls)
    other = {**start, "action": "storage.clean", "inputs": {"node": node, "kind": "caches"}}
    assert AdminRunner.run(other)["refused"] == "intent_changed"
    inline = {
        "op": "job.receipt",
        "node": node,
        "requestKey": "e" * 64,
        "action": "server.stop",
        "inline": True,
    }
    assert AdminRunner.run(inline)["refused"] == "intent_changed"
    direct = {"action": "server.start", "inputs": {"noGate": True}, "requestKey": "e" * 64}
    assert AdminRunner.run(direct, platform="linux", airgapped=False)["refused"] == "intent_changed"
    assert len(calls) == started


def test_an_omitted_boolean_and_false_are_one_intent():
    from dreamference.admin.jobs import AdminJobs

    assert AdminJobs.intent("server.start", {}) == AdminJobs.intent(
        "server.start", {"noGate": False}
    )
    assert AdminJobs.intent("server.start", {}) != AdminJobs.intent(
        "server.start", {"noGate": True}
    )


def _inline_change(key: str, **inputs: object) -> dict[str, Any]:
    return {"action": "server.start", "inputs": {"noGate": True, **inputs}, "requestKey": key}


def test_an_inline_change_runs_once_and_a_retry_gets_the_first_answer(monkeypatch):
    from dreamference.admin.jobs import AdminJobs

    ran = []

    def command(namespace):
        ran.append(namespace)
        print(f"token {namespace.hf_token} accepted")
        AdminRunner.emit_once("code", "ONCE-VALUE-88")

    monkeypatch.setattr(AdminRunner, "_call_command", command)
    options = {"platform": "linux", "airgapped": False}
    change = _inline_change("b" * 64, hfToken="hf_FIRST_1")
    first = AdminRunner.run(change, **options)
    retry = AdminRunner.run(change, **options)
    assert len(ran) == 1
    assert first["once"] and not retry["once"]
    assert (retry["ok"], retry["summary"]) == (first["ok"], first["summary"])
    other = AdminRunner.run(_inline_change("b" * 64, hfToken="hf_OTHER_1"), **options)
    assert other["refused"] == "intent_changed"
    assert len(ran) == 1
    with AdminJobs.request_receipts() as db:
        kept = db.execute("SELECT intent, answer FROM inline_receipts").fetchone()
    for value in ("ONCE-VALUE-88", "hf_FIRST_1", "hf_OTHER_1"):
        assert value not in "".join(kept)


def test_an_inline_change_without_an_answer_is_not_run_again(monkeypatch):
    class Died(BaseException):
        pass

    def command(namespace):
        raise Died

    monkeypatch.setattr(AdminRunner, "_call_command", command)
    options = {"platform": "linux", "airgapped": False}
    with pytest.raises(Died):
        AdminRunner.run(_inline_change("c" * 64), **options)
    monkeypatch.setattr(AdminRunner, "_call_command", lambda namespace: pytest.fail("ran again"))
    retry = AdminRunner.run(_inline_change("c" * 64), **options)
    assert (retry["ok"], retry["refused"]) == (False, "conflict")


def test_a_member_inline_claim_on_the_primary_holds_the_request_id(monkeypatch):
    _fake_job_units(monkeypatch, Path.home())
    member, key = "22222222-2222-4222-8222-222222222222", "9" * 64
    claim = {
        "op": "job.receipt",
        "node": member,
        "action": "labs.set",
        "inputs": {"switch": "diffusion_sidecar", "on": True},
        "requestKey": key,
        "inline": True,
        "claim": True,
    }
    assert not AdminRunner._is_read_worker_request(claim)
    assert _exec_json(claim) == {"ok": True, "node": member, "job": None}
    assert _exec_json(claim) == {"ok": True, "node": member, "job": None}
    assert _exec_json({"op": "job.claimed", "requestKey": key})["claimed"] is True
    other = {**claim, "inputs": {"switch": "diffusion_sidecar", "on": False}}
    assert _exec_json(other)["refused"] == "intent_changed"


def test_s06_swe_bench_status_succeeds_without_docker_binary_or_cli_probe(monkeypatch, tmp_path):
    """Row S06: picker reads skip the CLI report; action runs keep it and degrade without Docker."""
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
    from dreamference.swe_bench import swe_bench_docker, swe_bench_settings
    from dreamference.swe_bench.swe_bench_run_store import SweBenchRunStore

    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: True))
    results_dir = tmp_path / "swe-s06"
    monkeypatch.setattr(swe_bench_settings, "RESULTS_DIR", results_dir)
    (results_dir / "lists").mkdir(parents=True)
    (results_dir / "lists" / "phone-slice.txt").write_text(
        "astropy__astropy-12907\n", encoding="utf-8"
    )
    SweBenchRunStore("s06-run").write_manifest({"dataset": "verified"})

    cli_calls: list[object] = []

    def _report_cli(ns):
        cli_calls.append(ns)
        print("Images: 3 validated")
        print("Disk free: 120 GiB; gate ready")

    monkeypatch.setattr(AdminRunner, "_call_command", staticmethod(_report_cli))

    # 1. Picker read (`_picker: True`) skips the CLI report completely and returns local lists.
    pick_out = AdminRunner.run(
        {"action": "swe-bench.status", "inputs": {"_picker": True}},
        platform="linux",
        airgapped=False,
    )
    assert pick_out["ok"] is True
    assert cli_calls == []
    assert "s06-run" in pick_out["fields"]["runs"]
    assert "phone-slice.txt" in pick_out["fields"]["lists"]

    # 2. Direct action read preserves the full CLI report in `log` and `summary`.
    full_out = AdminRunner.run(
        {"action": "swe-bench.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert full_out["ok"] is True
    assert len(cli_calls) == 1
    assert full_out["log"] == ["Images: 3 validated", "Disk free: 120 GiB; gate ready"]
    assert full_out["summary"] == "Disk free: 120 GiB; gate ready"

    # 3. If the CLI report fails (e.g. Docker binary missing), the action still returns the lists cleanly.
    def _missing_docker(_ns):
        raise FileNotFoundError("docker not installed")

    monkeypatch.setattr(AdminRunner, "_call_command", staticmethod(_missing_docker))
    monkeypatch.setattr(swe_bench_docker.subprocess, "run", _missing_docker)
    degraded_out = AdminRunner.run(
        {"action": "swe-bench.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert degraded_out["ok"] is True
    assert "s06-run" in degraded_out["fields"]["runs"]
    assert "phone-slice.txt" in degraded_out["fields"]["lists"]


@pytest.mark.parametrize(
    ("action", "inputs"),
    [
        ("chat.pair-code", {"user": "contact", "ttl": "1h"}),
        ("signal.pair-code", {"user": "ana", "ttl": "1h"}),
        ("chat.telegram.pair", {}),
    ],
)
def test_the_messenger_pair_code_actions_are_greyed_on_a_real_node_not_run(action, inputs):
    """The node greys pair-code actions because their output contains a secret.

    The Rust Admin tests use a stand-in runner to exercise step-up and confirmation.
    """
    from dreamference.admin.runner import SECRET_OUTPUT, AdminRunner

    assert action in SECRET_OUTPUT
    out = AdminRunner.run({"action": action, "inputs": inputs}, platform="linux")
    assert out["ok"] is False
    assert out.get("greyed") is True
    assert "prints a secret" in out["reason"]
    assert out["once"] == {}


def test_rest_pair_code_actions_match_the_real_runner_refusal():
    """The Rust web test `x12-pair-code` runs a stand-in that answers 200 for these actions.

    The actions it loops over must be exactly those the real node runner greys, so a
    stand-in 200 can never cover an action the node actually runs (or the reverse).
    """
    import re
    from pathlib import Path

    from dreamference.admin.runner import AdminRunner

    src = (Path(__file__).resolve().parent.parent / "ragon-rs/web/tests/admin.rs").read_text(
        encoding="utf-8"
    )
    m = re.search(r'let env = env\("x12-pair-code".*?for action in \[([^\]]*)\]', src, re.S)
    assert m, "x12-pair-code loop not found in admin.rs"
    actions = re.findall(r'"([^"]+)"', m.group(1))
    assert set(actions) == {"signal.pair-code", "chat.pair-code"}
    for action in actions:
        out = AdminRunner.run(
            {"action": action, "inputs": {"user": "ana", "ttl": "1h"}}, platform="linux"
        )
        assert out["ok"] is False and out.get("greyed") is True, (action, out)


def test_forge_status_shows_only_a_working_pull_mirror_as_a_mirror(monkeypatch):
    """A copy whose first pull failed (#4604) is no mirror in the admin's listing."""
    from dreamference.forge.forge_repositories import ForgeRepositories

    pulled = {
        "full_name": "owner/app",
        "private": False,
        "mirror": True,
        "original_url": "http://forge-record:3200/owner/app.git",
        "empty": True,
        "size": 0,
        "mirror_interval": "10m0s",
        "mirror_updated": "2026-12-26T17:36:28Z",
    }
    half_made = {
        **pulled,
        "full_name": "owner/web",
        "original_url": "http://forge-record:3200/owner/web.git",
        "mirror_interval": "",
        "mirror_updated": "0001-01-01T00:00:00Z",
    }
    monkeypatch.setattr(ForgeRepositories, "all", classmethod(lambda cls: [half_made, pulled]))
    repositories, readable = AdminRunner._forge_repositories(True)
    assert readable is True
    assert [(repo["name"], repo["mirror"]) for repo in repositories] == [
        ("owner/app", True),
        ("owner/web", False),
    ]


def test_dashboard_uses_idle_activity_and_expires_live_metrics() -> None:
    db_path = AdminRunner._monitor_db_path()
    db_path.parent.mkdir(parents=True)
    now = int(time.time())
    with sqlite3.connect(db_path) as conn:
        conn.execute(
            "CREATE TABLE samples(ts INTEGER, item TEXT, state TEXT, detail TEXT, vals TEXT)"
        )
        conn.execute(
            "CREATE TABLE metrics(ts INTEGER PRIMARY KEY, sessions REAL, tokens_per_sec REAL, "
            "mem_used_bytes INTEGER, mem_total_bytes INTEGER, temp_c REAL, "
            "disk_used_bytes INTEGER, disk_total_bytes INTEGER, watts REAL)"
        )
        conn.execute(
            "INSERT INTO samples VALUES (?, 'engine_counters', 'ok', 'ready', ?)",
            (now, '{"sessions":8,"sessions_resident":0,"num_running_reqs":0}'),
        )
        conn.execute(
            "INSERT INTO metrics VALUES (?, 8, 0, NULL, NULL, NULL, NULL, NULL, 74)",
            (now,),
        )

    def card():
        return AdminRunner.run(
            {"action": "dashboard.summary", "inputs": {}}, platform="linux", airgapped=False
        )["fields"]

    idle = card()
    assert idle["sessions"] == 0
    assert idle["sessionCapacity"] == 8
    assert idle["gpu"]["inUse"] is False
    assert idle["watts"] == 74

    with sqlite3.connect(db_path) as conn:
        conn.execute("UPDATE metrics SET ts = ?", (now - 121,))
        conn.execute("UPDATE samples SET ts = ?", (now - 121,))
    stale = card()
    assert stale["sessions"] is None
    assert stale["sessionCapacity"] is None
    assert stale["gpu"]["inUse"] is None
    assert stale["watts"] is None
    assert any(point["watts"] == 74 for point in stale["history"])
