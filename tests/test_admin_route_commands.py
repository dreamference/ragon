"""Admin web routes whose test never reached the command: each one runs through the real runner.

Only the last step, the call of the command itself, is replaced. Every row names by hand the
route, the inputs a browser sends, the picker lists the page got them from, and the command line
an operator would type for the same thing. The runner has to hand over what that line parses to.
"""

import argparse
import hashlib
import io
import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

REST = Path(__file__).resolve().parents[1] / "ragon-rs/web/admin-rest.json"
NODES = {"node.list": ["node-b", "node-c"]}
JOBS = {"node.jobs": ["job-41", "job-42"]}
MODELS = {"model.list": ["model-a", "model-b"]}
BENCH = {
    "swe-bench.lists": ["slice-a", "slice-b"],
    "swe-bench.files": ["short.md"],
    "swe-bench.runs": ["run-a", "run-b"],
}

# (route below /nodes/{nodeId}/, action, inputs, picker lists, the same thing typed in a shell)
COMMANDS: list[tuple[str, str, dict[str, Any], dict[str, Any], list[str]]] = [
    # Sidecars
    ("sidecars/google:stop", "google.stop", {}, {}, ["google", "stop"]),
    ("sidecars/images:stop", "images.stop", {}, {}, ["images", "stop"]),
    ("sidecars/voice:start", "voice.start", {}, {}, ["voice", "start"]),
    ("sidecars/voice:stop", "voice.stop", {}, {}, ["voice", "stop"]),
    ("sidecars/codex:start", "codex.start", {}, {}, ["codex", "start"]),
    ("sidecars/codex:stop", "codex.stop", {}, {}, ["codex", "stop"]),
    ("sidecars/code:setup", "code.setup", {}, {}, ["code", "setup"]),
    ("sidecars/docs:setup", "docs.setup", {}, {}, ["docs", "setup"]),
    ("sidecars/desktop:install", "desktop.install", {}, {}, ["desktop", "install"]),
    # The Matrix server
    (
        "messengers/matrix:start",
        "matrix.start",
        {"network": "overlay"},
        {},
        ["matrix", "start", "--network", "overlay"],
    ),
    (
        "messengers/matrix:start",
        "matrix.start",
        {"network": "tailscale"},
        {},
        ["matrix", "start", "--network", "tailscale"],
    ),
    ("messengers/matrix:stop", "matrix.stop", {}, {}, ["matrix", "stop"]),
    ("messengers/matrix:push", "matrix.push", {"on": True}, {}, ["matrix", "push", "on"]),
    ("messengers/matrix:push", "matrix.push", {"on": False}, {}, ["matrix", "push", "off"]),
    # Nodes, their jobs, power and models
    (
        "membership:set",
        "node.set",
        {"name": "node-b", "model": "model-a"},
        NODES,
        ["node", "set", "node-b", "--model", "model-a"],
    ),
    (
        "membership:enable",
        "node.enable",
        {"noWeb": True, "noForge": False},
        {},
        ["node", "enable", "--no-web"],
    ),
    (
        "membership:enable",
        "node.enable",
        {"noWeb": False, "noForge": True},
        {},
        ["node", "enable", "--no-forge"],
    ),
    ("membership:start", "node.start", {"name": "node-b"}, NODES, ["node", "start", "node-b"]),
    ("membership:stop", "node.stop", {"name": "node-c"}, NODES, ["node", "stop", "node-c"]),
    ("membership:cancel", "node.cancel", {"job": "job-41"}, JOBS, ["node", "cancel", "job-41"]),
    ("membership:fetch", "node.fetch", {"job": "job-42"}, JOBS, ["node", "fetch", "job-42"]),
    (
        "models:sync",
        "node.sync-model",
        {"name": "node-b", "model": "model-b"},
        {**NODES, **MODELS},
        ["node", "sync-model", "node-b", "model-b"],
    ),
    (
        "power-config:plug",
        "node.power-config.plug",
        {"plug": "rack", "host": "plug-1.lan", "kind": "shelly", "channel": 1, "generation": 2},
        {"power.plugs": ["plug-1.lan"]},
        [
            "node",
            "power-config",
            "plug",
            "rack",
            "--host",
            "plug-1.lan",
            "--kind",
            "shelly",
            "--channel",
            "1",
            "--generation",
            "2",
        ],
    ),
    (
        "power-config:node",
        "node.power-config.node",
        {"name": "node-b", "plug": "rack", "via": "node-c"},
        {**NODES, "power.plugs": ["rack"]},
        ["node", "power-config", "node", "node-b", "--plug", "rack", "--via", "node-c"],
    ),
    # Night Shift
    (
        "night-shift:enable",
        "night.enable",
        {"window": "22:30-06:15"},
        {},
        ["night", "enable", "--window", "22:30-06:15"],
    ),
    ("night-shift:disable", "night.disable", {}, {}, ["night", "disable"]),
    (
        "night-shift:run",
        "night.run",
        {"until": "05:45", "idleMinutes": 7, "ignoreOpenSessions": True},
        {},
        ["night", "run", "--until", "05:45", "--idle-minutes", "7", "--ignore-open-sessions"],
    ),
    ("night-shift:run", "night.run", {"minutes": 90}, {}, ["night", "run", "--minutes", "90"]),
    (
        "night-shift/schedules:add",
        "night.every.add",
        {"daily": True, "task": "tidy the docs"},
        {},
        ["night", "every", "add", "--daily", "tidy the docs"],
    ),
    (
        "night-shift/schedules:add",
        "night.every.add",
        {"weekly": "tue", "task": "tidy the docs"},
        {},
        ["night", "every", "add", "--weekly", "tue", "tidy the docs"],
    ),
    (
        "night-shift/schedules:add",
        "night.every.add",
        {"days": ["mon", "thu"], "task": "tidy the docs"},
        {},
        ["night", "every", "add", "--days", "mon,thu", "tidy the docs"],
    ),
    (
        "night-shift/schedules:add",
        "night.every.add",
        {"every": 3, "task": "tidy the docs"},
        {},
        ["night", "every", "add", "--every", "3", "tidy the docs"],
    ),
    (
        "night-shift/schedules:add",
        "night.every.add",
        {"monthly": 28, "task": "tidy the docs"},
        {},
        ["night", "every", "add", "--monthly", "28", "tidy the docs"],
    ),
    (
        "night-shift/schedules:drop",
        "night.every.drop",
        {"id": "e7"},
        {"night.every.list": ["e7", "e8"]},
        ["night", "every", "drop", "e7"],
    ),
    (
        "night-shift:archive",
        "night.archive",
        {"weeks": 6},
        {},
        ["night", "archive", "--weeks", "6"],
    ),
    (
        "night-shift:autofill",
        "night.autofill",
        {"dryRun": True, "max": 4},
        {},
        ["night", "autofill", "--dry-run", "--max", "4"],
    ),
    ("night-shift:resume", "night.resume", {}, {}, ["night", "resume"]),
    # The main model, the caches and the first setup
    (
        "main-model:set",
        "main-model.set",
        {"modelName": "model-b"},
        MODELS,
        ["main-model", "set", "model-b"],
    ),
    (
        "main-model:inspect",
        "main-model.inspect",
        {"deep": True},
        {},
        ["main-model", "inspect", "--deep"],
    ),
    ("main-model:inspect", "main-model.inspect", {"deep": False}, {}, ["main-model", "inspect"]),
    ("caches:model-cache", "clear.model-cache", {}, {}, ["clear", "model-cache"]),
    ("index:build", "index", {"force": True}, {}, ["index", "--force"]),
    ("setup:initialize", "init", {}, {}, ["init"]),
    # Moving the forge
    (
        "forge:move",
        "forge.move",
        {"node": "node-b", "back": False},
        NODES,
        ["forge", "move", "node-b"],
    ),
    ("forge:move", "forge.move", {"back": True}, NODES, ["forge", "move", "--back"]),
    ("forge:promote", "forge.promote", {"node": "node-c"}, NODES, ["forge", "promote", "node-c"]),
    # Adapters
    (
        "adapters:verify",
        "adapter.verify",
        {"name": "tidy"},
        {"adapter.list": ["tidy"]},
        ["adapter", "verify", "tidy"],
    ),
    (
        "adapters:train",
        "adapter.train",
        {
            "name": "tidy",
            "repo": "app",
            "language": "rust",
            "trainer": "gpu-host",
            "budgetHours": 5,
            "rank": 16,
            "epochs": 2,
            "stage": "eval",
            "resume": True,
            "dryRun": True,
        },
        {"forge.local-repos": ["app"], "adapter.trainers": ["gpu-host"]},
        [
            "adapter",
            "train",
            "tidy",
            "--repo",
            "app",
            "--language",
            "rust",
            "--trainer",
            "gpu-host",
            "--budget-hours",
            "5",
            "--rank",
            "16",
            "--epochs",
            "2",
            "--stage",
            "eval",
            "--resume",
            "--dry-run",
        ],
    ),
    # SWE-bench
    (
        "developer/swe-bench:setup",
        "swe-bench.setup",
        {
            "dataset": "lite",
            "validate": True,
            "instances": ["django__django-11099"],
            "limit": 12,
            "force": True,
        },
        {},
        [
            "swe-bench",
            "setup",
            "--dataset",
            "lite",
            "--validate",
            "--instances",
            "django__django-11099",
            "--limit",
            "12",
            "--force",
        ],
    ),
    (
        "developer/swe-bench:build-images",
        "swe-bench.build-images",
        {
            "dataset": "multilingual",
            "subset": "slice-a",
            "languages": ["go", "rust"],
            "limit": 9,
            "force": True,
            "validate": True,
        },
        BENCH,
        [
            "swe-bench",
            "build-images",
            "--dataset",
            "multilingual",
            "--subset",
            "slice-a",
            "--languages",
            "go,rust",
            "--limit",
            "9",
            "--force",
            "--validate",
        ],
    ),
    (
        "developer/swe-bench:smoke",
        "swe-bench.smoke",
        {"idleMinutes": 4, "ignoreOpenSessions": True},
        {},
        ["swe-bench", "smoke", "--idle-minutes", "4", "--ignore-open-sessions"],
    ),
    (
        "developer/swe-bench:run",
        "swe-bench.run",
        {
            "dataset": "verified",
            "subset": "slice-b",
            "limit": 39,
            "name": "night-a",
            "eval": True,
            "codeIndex": "exact",
            "prompt": "short.md",
            "mask": "off",
            "stripNames": True,
            "refine": True,
            "refineVersion": "v2",
            "until": "06:30",
            "idleMinutes": 3,
            "label": "trial",
            "restartAfterCompactions": 2,
            "turnEndCompaction": "on",
            "applyPatch": "freeform",
            "execTool": "function",
            "loopGuard": True,
            "outputBudget": 4096,
            "sampling": "nonthinking",
            "strategyHint": 5,
            "removeImages": True,
            "imageChunk": 20,
            "shard": "2/4",
        },
        BENCH,
        [
            "swe-bench",
            "run",
            "--dataset",
            "verified",
            "--subset",
            "slice-b",
            "--limit",
            "39",
            "--name",
            "night-a",
            "--eval",
            "--code-index",
            "exact",
            "--prompt",
            "short.md",
            "--mask",
            "off",
            "--strip-names",
            "--refine",
            "--refine-version",
            "v2",
            "--until",
            "06:30",
            "--idle-minutes",
            "3",
            "--label",
            "trial",
            "--restart-after-compactions",
            "2",
            "--turn-end-compaction",
            "on",
            "--apply-patch",
            "freeform",
            "--exec-tool",
            "function",
            "--loop-guard",
            "--output-budget",
            "4096",
            "--sampling",
            "nonthinking",
            "--strategy-hint",
            "5",
            "--remove-images",
            "--image-chunk",
            "20",
            "--shard",
            "2/4",
        ],
    ),
    (
        "developer/swe-bench:run",
        "swe-bench.run",
        {
            "instances": ["django__django-11099"],
            "taskRules": "short.md",
            "hooks": "short.md",
            "ignoreOpenSessions": True,
            "dropOldOutputs": True,
            "digestInside": True,
            "hideOld": True,
            "testGuard": True,
            "finishCheck": True,
            "reviewTurn": True,
        },
        BENCH,
        [
            "swe-bench",
            "run",
            "--instances",
            "django__django-11099",
            "--task-rules",
            "short.md",
            "--hooks",
            "short.md",
            "--ignore-open-sessions",
            "--drop-old-outputs",
            "--digest-inside",
            "--hide-old",
            "--test-guard",
            "--finish-check",
            "--review-turn",
        ],
    ),
    (
        "developer/swe-bench:eval",
        "swe-bench.eval",
        {"run": "run-a", "dropTestHunks": True, "removeImages": True, "imageChunk": 25},
        BENCH,
        [
            "swe-bench",
            "eval",
            "run-a",
            "--drop-test-hunks",
            "--remove-images",
            "--image-chunk",
            "25",
        ],
    ),
    (
        "developer/swe-bench:shard",
        "swe-bench.shard",
        {"list": "slice-a", "shards": 3, "dataset": "lite", "balanceBy": ["slice-b"]},
        BENCH,
        [
            "swe-bench",
            "shard",
            "slice-a",
            "--shards",
            "3",
            "--dataset",
            "lite",
            "--balance-by",
            "slice-b",
        ],
    ),
    (
        "developer/swe-bench:merge",
        "swe-bench.merge",
        {"name": "both", "runs": ["run-a", "run-b"]},
        BENCH,
        ["swe-bench", "merge", "both", "run-a", "run-b"],
    ),
]


# Routes that are listed and drawn grey: their work is not in this build, and the answer says whose.
PLANNED: list[tuple[str, str, str, dict[str, Any], str]] = [
    ("POST", "balancer:add", "node.balancer.add", {"name": "node-b"}, "SINGLE_ENDPOINT"),
    ("GET", "balancer/status", "node.balancer.status", {}, "SINGLE_ENDPOINT"),
    ("GET", "balancer/sessions", "node.balancer.sessions", {}, "SINGLE_ENDPOINT"),
    ("POST", "service-key:rotate", "node.service-key.rotate", {}, "AUTH"),
]


def _routes(action: str) -> list[tuple[str, str]]:
    rows = json.loads(REST.read_text(encoding="utf-8"))
    return [(row["method"], row["path"]) for row in rows if row["id"] == action]


@pytest.fixture
def reached(monkeypatch) -> list[argparse.Namespace]:
    """What the runner handed to the command line; nothing is started."""
    calls: list[argparse.Namespace] = []
    monkeypatch.setattr(AdminRunner, "_call_command", calls.append)
    return calls


def _ask(
    action: str, inputs: dict[str, Any], lists: dict[str, Any] | None = None
) -> dict[str, Any]:
    request = {"action": action, "inputs": inputs}
    return AdminRunner.run(request, platform="linux", airgapped=False, lists=lists)


@pytest.mark.parametrize(
    ("route", "action", "inputs", "lists", "typed"),
    COMMANDS,
    ids=[f"{row[1]}-{number}" for number, row in enumerate(COMMANDS)],
)
def test_the_route_reaches_its_command_with_the_inputs_sent(
    reached, route, action, inputs, lists, typed
):
    """Not greyed, not refused, and the command gets each input the browser sent."""
    assert _routes(action) == [("POST", f"/nodes/{{nodeId}}/{route}")]
    out = _ask(action, inputs, lists)
    assert out["ok"] is True and not out.get("greyed") and not out.get("refused"), out
    expected = DreamferenceCLIController.build_parser().parse_args(typed)
    assert [vars(call) for call in reached] == [vars(expected)]


@pytest.mark.parametrize(("method", "route", "action", "inputs", "spec"), PLANNED)
def test_a_planned_route_is_greyed_and_starts_nothing(reached, method, route, action, inputs, spec):
    """The four routes of work not built yet answer grey, with the name of that work."""
    assert _routes(action) == [(method, f"/nodes/{{nodeId}}/{route}")]
    out = _ask(action, inputs, NODES)
    assert out["ok"] is False and out["greyed"] is True
    assert out["reason"] == f"Comes with the {spec} work; not in this build yet."
    assert reached == []


def test_adding_a_matrix_user_is_greyed_because_it_prints_a_password(reached):
    """The command shows the new password once; the page has no place for it yet."""
    assert _routes("matrix.add-user") == [("POST", "/nodes/{nodeId}/messengers/matrix:add-user")]
    out = _ask("matrix.add-user", {"user": "ada"}, {"node.user.list": ["ada", "bo"]})
    assert out["ok"] is False and out["greyed"] is True
    assert out["reason"] == "This action prints a secret; it comes with the one-time result work."
    assert reached == []


def _reaches(reached, action, inputs, typed):
    """Enabled, and the command line it stands for is started once, with the request's arguments."""
    out = _ask(action, inputs, NODES)
    assert out["ok"] is True and not out.get("greyed") and not out.get("refused"), out
    expected = DreamferenceCLIController.build_parser().parse_args(typed)
    assert [vars(call) for call in reached] == [vars(expected)]


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #4245: the balancer routes are planned, not built",
)
@pytest.mark.parametrize(
    ("action", "inputs", "typed"),
    [
        ("node.balancer.add", {"name": "node-b"}, ["node", "balancer", "add", "node-b"]),
        ("node.balancer.status", {}, ["node", "balancer", "status"]),
        ("node.balancer.sessions", {}, ["node", "balancer", "sessions"]),
    ],
)
def test_a_balancer_route_reaches_its_command(reached, action, inputs, typed):
    """The refusal test above goes when the route is built; this one then has to pass."""
    _reaches(reached, action, inputs, typed)


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #4250: the service-key rotate route is planned, not built",
)
def test_the_service_key_rotate_route_reaches_its_command(reached):
    """One rotation per request; a second would revoke the key the first has just made."""
    _reaches(reached, "node.service-key.rotate", {}, ["node", "service-key", "rotate"])


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #4248: the Matrix add-user route has no one-time result, so it is refused",
)
def test_adding_a_matrix_user_creates_the_account_and_hands_the_password_over_once(monkeypatch):
    """The real command runs; only the homeserver's answer and the new password are fixed."""
    from dreamference.chat.matrix_homeserver import MatrixHomeserver

    home = Path.home()  # the test's own (conftest), on every system
    password = "Zq7vT-m2Lx9-Rk4Hd-p8WcN"
    registered: list[tuple[str, str, str]] = []

    def register(_cls, localpart, secret, token):
        registered.append((localpart, secret, token))
        return {"user_id": f"@{localpart}:node.example"}

    monkeypatch.setattr(MatrixHomeserver, "register", classmethod(register))
    monkeypatch.setattr(MatrixHomeserver, "password", classmethod(lambda _cls: password))
    monkeypatch.setattr(MatrixHomeserver, "overlay_name", classmethod(lambda _cls: None))
    MatrixHomeserver._save(
        "matrix-admin.json", {"server_name": "node.example", "registration_token": "invite"}
    )
    out = _ask("matrix.add-user", {"user": "ada"}, {"node.user.list": ["ada", "bo"]})
    assert out["ok"] is True and not out.get("greyed") and not out.get("refused"), out["summary"]
    assert registered == [("ada", password, "invite")]
    assert MatrixHomeserver._load("matrix.json")["allowed"] == ["@ada:node.example"]
    assert password in out["once"].values()
    assert password not in json.dumps({key: value for key, value in out.items() if key != "once"})
    kept = [path for path in home.rglob("*") if path.is_file()]
    assert MatrixHomeserver._path("matrix.json") in {str(path) for path in kept}
    assert [path for path in kept if password.encode() in path.read_bytes()] == []


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #4098: the node is given no list to check a pick against",
)
def test_a_pick_sent_the_way_the_web_server_sends_it_reaches_its_command(reached, monkeypatch):
    """The web server sends the action and its inputs only; the node knows its own models."""
    home = Path.home()  # the test's own (conftest), on every system
    (home / ".cache/huggingface/hub/models--small").mkdir(parents=True)
    request = {"action": "main-model.set", "inputs": {"modelName": "small"}}
    answer = io.StringIO()
    AdminRunner.main(io.StringIO(json.dumps(request)), answer)
    assert json.loads(answer.getvalue())["ok"] is True, answer.getvalue()
    assert [call.model_name for call in reached] == ["small"]


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #4089: a model name with a slash is refused as a pick",
)
@pytest.mark.parametrize(
    ("action", "field"), [("main-model.set", "modelName"), ("node.sync-model", "model")]
)
def test_a_model_the_list_offers_can_be_picked(reached, action, field):
    """Models from the download cache are named owner/model, and the list offers them so."""
    home = Path.home()  # the test's own (conftest), on every system
    (home / ".cache/huggingface/hub/models--org--big").mkdir(parents=True)
    offered = _ask("model.list", {})["fields"]["models"]
    if "org/big" not in offered:
        pytest.fail(f"the list offers {offered}", pytrace=False)
    inputs = {field: "org/big"} | ({"name": "node-b"} if action == "node.sync-model" else {})
    out = _ask(action, inputs, {**NODES, "model.list": offered})
    assert out["ok"] is True, out["summary"]
    assert len(reached) == 1 and "org/big" in vars(reached[0]).values()


def test_the_matrix_remove_route_reaches_its_command(reached):
    """Not greyed, not refused, and it is the removal that is started; its yes is checked below."""
    assert _routes("matrix.remove") == [("POST", "/nodes/{nodeId}/messengers/matrix:remove")]
    out = _ask("matrix.remove", {})
    assert out["ok"] is True and not out.get("greyed") and not out.get("refused"), out
    expected = DreamferenceCLIController.build_parser().parse_args(["matrix", "remove"])
    assert [vars(call) | {"yes": None} for call in reached] == [vars(expected) | {"yes": None}]


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #4092: Remove Matrix leaves out the yes it needs",
)
def test_remove_matrix_is_already_confirmed_when_it_reaches_the_command(reached):
    """The page asked; the command refuses to delete anything without its yes switch."""
    _ask("matrix.remove", {})
    if len(reached) != 1:  # not the known bug: the test above says what is wrong
        pytest.fail(f"{len(reached)} commands were started", pytrace=False)
    assert reached[0].yes is True


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #4095: the id of a picked folder is taken for its path",
)
def test_the_index_of_a_picked_folder_is_built_in_that_folder(reached, monkeypatch, tmp_path):
    """The list offers folders as ids, so that no path leaves the node; the command needs the path."""
    from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

    folder = tmp_path / "project"
    folder.mkdir()
    monkeypatch.setattr(AdminClusterIndexActions, "_registered_context_roots", lambda: [folder])
    picked = hashlib.sha256(str(folder).encode()).hexdigest()
    out = _ask("index", {"dir": picked}, {"index.dirs": [picked]})
    assert out["ok"] is True, out["summary"]
    assert [call.dir for call in reached] == [str(folder)]


@pytest.mark.parametrize(
    ("states", "running", "state", "siglip", "memory"),
    [
        (
            {"dreamference-image-search": ("running", 300), "dreamference-siglip": ("running", 50)},
            True,
            "running",
            True,
            350,
        ),
        ({"dreamference-image-search": ("running", 300)}, True, "running", False, 300),
        ({"dreamference-image-search": ("exited", None)}, False, "stopped", False, None),
        ({}, False, "absent", False, None),
    ],
)
def test_the_images_route_tells_the_state_of_both_containers(
    monkeypatch, states, running, state, siglip, memory
):
    """GET sidecars/images reads the search container and the one that computes the vectors."""
    assert _routes("images.status") == [("GET", "/nodes/{nodeId}/sidecars/images")]
    monkeypatch.setattr(
        AdminRunner, "_sidecar_container_info", lambda name: states.get(name, ("", None))
    )
    out = _ask("images.status", {})
    card = out["fields"]
    assert out["ok"] is True and out["summary"].endswith(
        "is running." if running else "not running."
    )
    assert (card["id"], card["running"], card["state"]) == ("images", running, state)
    assert (card["memoryBytes"], card["settings"]["siglipRunning"]) == (memory, siglip)
    assert (card["settings"]["port"], card["settings"]["bind"]) == (8768, "loopback")


@pytest.mark.parametrize(
    ("states", "running", "state", "memory"),
    [
        ({"dreamference-stt": ("running", 700)}, True, "running", 700),
        ({"dreamference-stt": ("exited", None)}, False, "stopped", None),
        ({}, False, "absent", None),
    ],
)
def test_the_voice_route_tells_the_state_of_the_speech_container(
    monkeypatch, states, running, state, memory
):
    """GET sidecars/voice reads the speech container and nothing else."""
    assert _routes("voice.status") == [("GET", "/nodes/{nodeId}/sidecars/voice")]
    monkeypatch.setattr(
        AdminRunner, "_sidecar_container_info", lambda name: states.get(name, ("", None))
    )
    out = _ask("voice.status", {})
    card = out["fields"]
    assert out["ok"] is True and out["summary"].endswith(
        "is running." if running else "not running."
    )
    assert (card["id"], card["running"], card["state"]) == ("voice", running, state)
    assert (card["memoryBytes"], card["settings"]["port"]) == (memory, 8100)


def test_the_desktop_route_tells_whether_the_app_is_installed(monkeypatch):
    """GET sidecars/desktop: missing on an empty node, installed once its launcher is there."""
    assert _routes("desktop.status") == [("GET", "/nodes/{nodeId}/sidecars/desktop")]
    real = Path.is_file
    whole_machine = Path("/usr/bin/ragon-app")
    monkeypatch.setattr(Path, "is_file", lambda self: self != whole_machine and real(self))
    home = Path.home()  # the test's own (conftest), on every system
    monkeypatch.setenv("RAGON_INSTALL_DIR", str(home / "ragon"))
    before = _ask("desktop.status", {})
    assert (
        before["ok"] is True and before["summary"] == "Desktop app is not installed on this node."
    )
    assert (before["fields"]["enabled"], before["fields"]["state"]) == (False, "missing")
    launcher = home / ".local" / "bin" / "ragon-app"
    launcher.parent.mkdir(parents=True)
    launcher.write_text("#!/bin/sh\n", encoding="utf-8")
    after = _ask("desktop.status", {})
    assert after["summary"] == "Desktop app is installed."
    assert after["fields"]["enabled"] is True and after["fields"]["settings"]["installed"] is True


def test_the_models_route_lists_what_is_on_the_disk_and_in_the_settings(monkeypatch):
    """GET models: Ragon's own folder, the download cache, and the model the settings name."""
    assert _routes("model.list") == [("GET", "/nodes/{nodeId}/models")]
    home = Path.home()  # the test's own (conftest), on every system
    settings = home / "config.json"
    settings.write_text(json.dumps({"model": "org/from-settings"}), encoding="utf-8")
    monkeypatch.setattr(
        "dreamference.admin.local_reads.ConfigPathResolver.user_path", lambda: settings
    )
    (home / ".local/share/dreamference/models/own-model").mkdir(parents=True)
    hub = home / ".cache/huggingface/hub"
    (hub / "models--org--downloaded").mkdir(parents=True)
    (hub / ".locks").mkdir()
    out = _ask("model.list", {})
    assert out["ok"] is True and out["summary"] == "3 model(s)"
    assert out["fields"]["models"] == ["own-model", "org/downloaded", "org/from-settings"]
    assert [item["id"] for item in out["fields"]["items"]] == out["fields"]["models"]


def test_the_telemetry_export_route_says_that_nothing_is_sent():
    """GET telemetry-export: off, no collector, and the reason in words."""
    assert _routes("telemetry.export.status") == [("GET", "/nodes/{nodeId}/telemetry-export")]
    out = _ask("telemetry.export.status", {})
    reason = "A Linux node does not send telemetry yet, so it has no collector."
    assert out["ok"] is True and out["summary"] == reason
    assert out["fields"] == {"allowed": False, "why_not": reason, "collector": None, "last": None}


@pytest.mark.parametrize("messenger", ["telegram", "discord", "matrix", "signal"])
def test_the_group_disallow_route_runs_the_chat_command_for_the_primary_owner(
    monkeypatch, messenger
):
    """POST messenger-groups:disallow names the messenger and the group, and only for the owner."""
    from dreamference.admin.accounts import AdminAccounts

    assert _routes("chat.group.disallow") == [("POST", "/nodes/{nodeId}/messenger-groups:disallow")]
    ran: list[list[str]] = []

    def fake_run(args, **kwargs):
        ran.append([str(arg) for arg in args])
        kwargs["stdout"].write(b"Group removed.")
        return SimpleNamespace(returncode=0)

    monkeypatch.setattr("subprocess.run", fake_run)
    request = {
        "action": "chat.group.disallow",
        "inputs": {"messenger": messenger, "group": "room-7"},
        "admin": {"id": "admin-1", "username": "owner"},
    }
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda _self: False)
    refused = AdminRunner.run(request, platform="linux", airgapped=False)
    assert refused["ok"] is False and refused["refused"] == "ownership" and ran == []
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda _self: True)
    out = AdminRunner.run(request, platform="linux", airgapped=False)
    assert out["ok"] is True and out["summary"] == "Group removed."
    assert [args[1:] for args in ran] == [["chat", messenger, "group", "disallow", "room-7"]]
