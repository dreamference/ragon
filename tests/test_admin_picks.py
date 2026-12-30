"""Every picked value of an Admin action: the node checks it against the list it offers itself.

The web server sends an action and its inputs only, so each request here goes in the same way,
through `AdminRunner.main`. Only the last step, the call of the command, is replaced.
"""

import argparse
import hashlib
import io
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin import catalogue
from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.result_adapters import AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.cli.dreamference_cli_controller import main
from dreamference.cli.monitor_command import MonitorCommand
from dreamference.context_engine import ContextEngine
from dreamference.forge.forge_repositories import ForgeRepositories
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.hardware.adapter_catalog import AdapterCatalog
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.adapter_train_run import CONFIG_FILE, AdapterTrainRun
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.node.node_job_sender import NodeJobSender
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_power_settings import NodePowerSettings
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_settings import RemoteSettings

OWN = "11111111-1111-4111-8111-111111111111"
PEER = "22222222-2222-4222-8222-222222222222"
JOB = "20261224-0130-0ab"
ABSENT = "not-in-any-list"
PICK = "pick:"
NEEDED = {
    "node.power-config.node": {"name": PEER, "plug": "rack"},
    "node.sync-model": {"name": PEER, "model": "org/big"},
    "adapter.train": {"name": "tidy", "repo": "team/app"},
}


def _picks() -> list[tuple[str, str, str]]:
    """The table of all pickers, read from the catalogue: (action, field, list)."""
    return [
        (action, field, kind.split(PICK, 1)[1].rstrip("?"))
        for action, entry in catalogue.load_catalogue()["actions"].items()
        for field, kind in entry["inputs"].items()
        if isinstance(kind, str) and PICK in kind
    ]


PICKS = _picks()


@pytest.fixture
def reached(monkeypatch) -> list[argparse.Namespace]:
    """What the runner handed to the command line; nothing is started."""
    calls: list[argparse.Namespace] = []
    monkeypatch.setattr(AdminRunner, "_call_command", calls.append)
    return calls


@pytest.fixture
def node(monkeypatch, tmp_path) -> Path:
    """A node with one value of its own for each list that the commands' own stores hold."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    monkeypatch.setattr("dreamference.node.node_identity.NodeIdentity.read", lambda: OWN)
    nodes = NodePairing.nodes_dir()
    nodes.mkdir(parents=True)
    peer = {"node": PEER, "name": "node-b", "address": "192.0.2.7", "old_way": False}
    (nodes / f"{PEER}.json").write_text(json.dumps(peer), encoding="utf-8")
    NodeJobSender._remember(JOB, peer, "/srv/app", "app")
    assert NodePowerSettings.set_plug("rack", "plug-1.lan") is None
    (tmp_path / ".cache/huggingface/hub/models--org--big").mkdir(parents=True)
    AdapterStore.put({"name": "tidy", "version": "1"})
    monkeypatch.setattr(AdapterCatalog, "entries", {"neat": [{"version": "1"}]})
    AdapterTrainRun("tidy").record_consent("gpu-host")
    monkeypatch.setattr(
        ForgeRepositories, "all", lambda: [{"full_name": "team/app", "private": True}]
    )
    monkeypatch.setattr(RemoteSettings, "read", lambda: {"dns_name": "vpn.example"})
    monkeypatch.setattr(RemoteSettings, "read_private", lambda _name: "admin")
    monkeypatch.setattr(
        RemoteControlPlane,
        "peers",
        lambda _dns, _token: [{"id": "p1", "name": "Tablet", "dns_label": "tablet.vpn.example"}],
    )
    monkeypatch.setattr(
        AdminRunner,
        "night_every_list_report",
        lambda _inputs: {"fields": {"items": [{"id": "nightly-1"}]}},
    )
    return tmp_path


def _on_platform(monkeypatch, platform: str) -> None:
    """The node answers as one of this platform; adapter training is offered on Linux alone."""
    monkeypatch.setattr(AdminRunner, "platform_name", lambda *_: platform)


@pytest.fixture
def linux_node(monkeypatch) -> None:
    _on_platform(monkeypatch, "linux")


def _send(action: str, inputs: dict[str, Any]) -> dict[str, Any]:
    """One request as the web server writes it, and the one line the node answers."""
    answer = io.StringIO()
    request = json.dumps({"action": action, "inputs": inputs})
    assert AdminRunner.main(io.StringIO(request), answer) == 0
    lines = answer.getvalue().splitlines()
    assert len(lines) == 1, lines
    return json.loads(lines[0])


def test_the_catalogue_has_pickers():
    assert len(PICKS) > 80
    assert ("node.start", "name", "node.list") in PICKS
    assert ("node.migrate", "secondary", "node.list") in PICKS


@pytest.mark.parametrize(("action", "field", "source"), PICKS)
def test_the_node_has_a_list_for_every_picker(monkeypatch, tmp_path, action, field, source):
    """An action whose list the node cannot name would refuse every value (#4098)."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(AdminAccounts, "lists", lambda _self: {})
    # Whether this machine has a monitor, and what it says of a home without one, is not asked here.
    monkeypatch.setattr(MonitorCommand, "executable", lambda: None)
    lists = AdminRunner._picker_lists(action, None, {field: ABSENT})
    assert source in lists, f"{action}: nothing on the node answers `{source}`"
    spec = catalogue.load_catalogue()["actions"][action]["inputs"]
    assert AdminRunner._unsafe_inputs(
        action, {field: "x"}, lists, {"actions": {action: {"inputs": spec}}}
    ) in (
        None,
        AdminRunner._refused(AdminRunner._text("argv_secret", field=field), refused="inputs"),
    )


@pytest.mark.parametrize(("action", "field", "source"), PICKS)
def test_a_value_outside_the_list_stays_refused(monkeypatch, tmp_path, action, field, source):
    monkeypatch.setenv("HOME", str(tmp_path))
    lists = AdminRunner._picker_lists(action, None, {field: ABSENT})
    context = (catalogue.load_catalogue(), lists)
    for value in (ABSENT, f"a/{ABSENT}", "..", "a\\b"):
        assert catalogue._pick_why(f"{PICK}{source}", value, context) is not None, value


# (action, the picked inputs, the attribute of the command, its value there)
REACH: list[tuple[str, dict[str, Any], str, Any]] = [
    ("node.set", {"name": PEER, "model": "model-a"}, "name", PEER),
    ("node.start", {"name": PEER}, "name", PEER),
    ("node.stop", {"name": PEER}, "name", PEER),
    ("node.remove", {"name": PEER}, "name", PEER),
    ("node.cancel", {"job": JOB}, "job", JOB),
    ("node.fetch", {"job": JOB}, "job", JOB),
    ("node.sync-model", {"name": PEER, "model": "org/big"}, "model", "org/big"),
    ("node.power-cycle", {"name": PEER, "offSeconds": 20, "waitMinutes": 10}, "name", PEER),
    ("node.power-config.node", {"name": PEER, "plug": "rack"}, "plug", "rack"),
    ("node.primary", {"primaryId": PEER}, "primary_id", PEER),
    ("node.migrate", {"secondary": [PEER]}, "secondaries", [PEER]),
    ("main-model.set", {"modelName": "org/big"}, "model_name", "org/big"),
    ("remote.revoke", {"peer": "tablet.vpn.example"}, "peer", "tablet.vpn.example"),
    ("night.every.drop", {"id": "nightly-1"}, "id", "nightly-1"),
    ("forge.move", {"node": PEER}, "node", PEER),
    ("forge.promote", {"node": PEER}, "node", PEER),
    ("adapter.install", {"name": "neat"}, "name", "neat"),
    ("adapter.remove", {"name": "tidy"}, "name", "tidy"),
    ("adapter.verify", {"name": "tidy"}, "name", "tidy"),
    (
        "adapter.train",
        {**NEEDED["adapter.train"], "trainer": "ssh://gpu-host"},
        "trainer",
        "ssh://gpu-host",
    ),
]


@pytest.mark.parametrize(
    ("action", "inputs", "attribute", "value"), REACH, ids=[row[0] for row in REACH]
)
@pytest.mark.usefixtures("linux_node")
def test_a_value_of_the_offered_list_reaches_its_command(
    node, reached, action, inputs, attribute, value
):
    """The value comes from the list the page is given, and a value beside it is refused."""
    spec = catalogue.load_catalogue()["actions"][action]["inputs"]
    picked = {
        name: spec[name].split(PICK, 1)[1].rstrip("?") for name in inputs if PICK in str(spec[name])
    }
    assert picked
    for name, source in picked.items():
        offered = AdminLocalReads.choices(source)
        given = inputs[name] if isinstance(inputs[name], list) else [inputs[name]]
        assert set(given) <= set(offered), (source, offered)
        other = [ABSENT] if isinstance(inputs[name], list) else ABSENT
        refused = _send(action, {**inputs, name: other})
        assert refused["ok"] is False and refused["refused"] == "inputs", refused
    assert reached == []
    answer = _send(action, inputs)
    assert answer["ok"] is True, answer
    assert [getattr(call, attribute) for call in reached] == [value]


def test_the_first_plug_is_added_by_its_typed_host(monkeypatch, tmp_path):
    """There was no saved plug to pick a host from, so none could ever be added (#4272)."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    plug = {"plug": "rack", "kind": "shelly", "channel": 1, "generation": 2}
    assert NodePowerSettings.load()["plugs"] == {}
    for host in ("http://plug-1.lan", "plug-1.lan/relay", "plug 1", "-plug", "", "../plug"):
        refused = _send("node.power-config.plug", {**plug, "host": host})
        assert refused["ok"] is False and refused["refused"] == "inputs", (host, refused)
    assert NodePowerSettings.load()["plugs"] == {}
    answer = _send("node.power-config.plug", {**plug, "host": "plug-1.lan"})
    assert answer["ok"] is True, answer
    assert NodePowerSettings.load()["plugs"]["rack"]["host"] == "plug-1.lan"
    # A host that has the name of a saved plug is still that host.
    assert _send("node.power-config.plug", {**plug, "plug": "shelf", "host": "rack"})["ok"] is True
    assert NodePowerSettings.load()["plugs"]["shelf"]["host"] == "rack"


def test_a_plug_that_another_node_reaches_is_named(node):
    """Only the node in `via` has that plug saved; a plug of this node must still exist (#4272)."""
    other = "33333333-3333-4333-8333-333333333333"
    record = {"node": other, "name": "node-c", "address": "192.0.2.8", "old_way": False}
    (NodePairing.nodes_dir() / f"{other}.json").write_text(json.dumps(record), encoding="utf-8")
    given = {"name": PEER, "plug": "cellar"}
    assert _send("node.power-config.node", given)["ok"] is False
    assert NodePowerSettings.load()["nodes"] == {}
    answer = _send("node.power-config.node", {**given, "via": other})
    assert answer["ok"] is True, answer
    assert NodePowerSettings.load()["nodes"] == {PEER: {"plug": "cellar", "via": other}}


def _git(folder: Path, *arguments: str) -> str:
    who = {
        f"GIT_{role}_{part}": "dev@example.org"
        for role in ("AUTHOR", "COMMITTER")
        for part in ("NAME", "EMAIL")
    }
    done = subprocess.run(
        ["git", "-C", str(folder), *arguments],
        check=True, capture_output=True, text=True, env={**os.environ, **who},
    )  # fmt: skip
    return done.stdout.strip()


@pytest.fixture
def forge_repository(node, monkeypatch) -> Path:
    """The picked repository as this node's Forge serves it; only its address is replaced."""
    _on_platform(monkeypatch, "linux")
    source = node / "source"
    source.mkdir()
    _git(source, "init", "-q", "-b", "main")
    for number in range(60):  # training refuses a history of fewer than 50 usable commits
        (source / f"mod{number}.py").write_text(
            f"def f():\n    return {number}\n", encoding="utf-8"
        )
        (source / f"test_mod{number}.py").write_text("def test():\n    pass\n", encoding="utf-8")
        _git(source, "add", "-A")
        _git(source, "commit", "-q", "-m", f"Add function number {number} with its test")
    monkeypatch.setattr(
        ForgeRepositories, "forge_url", lambda name: str(source) if name == "team/app" else "/gone"
    )
    ForgeSettings.write_secret("admin-token", "t" * 40)
    monkeypatch.setattr(AdapterVerifier, "served_id", lambda _host: None)  # no model server runs
    return source


@pytest.mark.parametrize(("platform", "name"), [("win32", "Windows"), ("darwin", "macOS")])
def test_a_node_that_cannot_train_says_so_for_a_listed_repository(
    node, reached, monkeypatch, platform, name
):
    """It said the repository "is not a value a list returns", though the list offers it (#4271)."""
    _on_platform(monkeypatch, platform)
    assert "team/app" in AdminLocalReads.choices("forge.local-repos")
    answer = _send("adapter.train", NEEDED["adapter.train"])
    assert answer["ok"] is False and answer["greyed"] is True, answer
    assert answer["reason"] == f"This node runs {name}; this action needs Linux for now."
    assert reached == []


def test_the_picked_forge_repository_is_trained_on(forge_repository, node):
    """The list holds `owner/name`; the command said it "is not a git repository" (#4271)."""
    inputs = {**NEEDED["adapter.train"], "name": "fresh", "stage": "data", "resume": False}
    assert set(AdminLocalReads.choices("forge.local-repos")) == {"team/app"}
    answer = _send("adapter.train", inputs)
    assert answer["ok"] is True, answer
    trained = Path(
        json.loads((AdapterTrainRun("fresh").directory / CONFIG_FILE).read_text())["repo"]
    )
    assert trained != forge_repository
    assert _git(trained, "rev-parse", "HEAD") == _git(forge_repository, "rev-parse", "HEAD")
    assert "t" * 40 not in (trained / ".git/config").read_text(encoding="utf-8")

    # What was pushed since is in the next run, and the repository itself is never written.
    (forge_repository / "late.py").write_text("x = 1\n", encoding="utf-8")
    _git(forge_repository, "add", "-A")
    _git(forge_repository, "commit", "-q", "-m", "Add a late module to the application")
    assert _send("adapter.train", {**inputs, "name": "later"})["ok"] is True
    assert _git(trained, "rev-parse", "HEAD") == _git(forge_repository, "rev-parse", "HEAD")
    assert (trained / "late.py").is_file()
    assert _git(forge_repository, "status", "--porcelain") == ""


def test_a_picked_repository_that_cannot_be_copied_starts_no_run(forge_repository, monkeypatch):
    monkeypatch.setattr(ForgeRepositories, "forge_url", lambda _name: "/gone")
    answer = _send("adapter.train", {**NEEDED["adapter.train"], "name": "fresh", "stage": "data"})
    assert answer["ok"] is False
    assert "team/app" in json.dumps(answer), answer
    assert not AdapterTrainRun("fresh").directory.exists()


def _kept(home: Path) -> dict[str, bytes | None]:
    """Everything on the node but the Forge's own data and the lock that every action takes."""
    lock = home / ".local/state/dreamference/admin-jobs"
    apart = {home / "source", lock, *lock.parents}
    return {
        str(path): path.read_bytes() if path.is_file() else None
        for path in home.rglob("*")
        if path not in apart and home / "source" not in path.parents and lock not in path.parents
    }


def test_a_dry_run_on_a_forge_repository_leaves_its_checkout_alone(
    forge_repository, node, monkeypatch
):
    """The plan says that nothing is written, so the kept checkout is not made or moved (#4271)."""
    scratch = node / "scratch"
    scratch.mkdir()
    monkeypatch.setattr("tempfile.tempdir", str(scratch))
    kept = ForgeSettings.share_dir() / "checkouts"
    plan = {**NEEDED["adapter.train"], "name": "fresh", "dryRun": True}

    before = _kept(node)
    answer = _send("adapter.train", plan)
    assert answer["ok"] is True, answer
    assert "nothing is written" in json.dumps(answer), answer
    assert not kept.exists()
    assert not AdapterTrainRun("fresh").directory.exists()
    assert _kept(node) == before

    assert _send("adapter.train", {**plan, "dryRun": False, "stage": "data"})["ok"] is True
    checkout = kept / "team/app"
    old = _git(checkout, "rev-parse", "HEAD")
    for number in range(20):  # the plan counts what is on the Forge now, not what is kept
        (forge_repository / f"late{number}.py").write_text(
            f"def f():\n    return {number}\n", encoding="utf-8"
        )
        (forge_repository / f"test_late{number}.py").write_text(
            "def test():\n    pass\n", encoding="utf-8"
        )
        _git(forge_repository, "add", "-A")
        _git(forge_repository, "commit", "-q", "-m", f"Add late function number {number} and test")
    before = _kept(node)
    later = _send("adapter.train", {**plan, "name": "later"})
    assert later["ok"] is True, later
    assert _kept(node) == before
    assert _git(checkout, "rev-parse", "HEAD") == old

    def planned(shown: dict[str, Any]) -> str:
        return next(line for line in shown["log"] if "candidate tasks" in line)

    assert planned(later) != planned(answer)

    monkeypatch.setattr(ForgeRepositories, "forge_url", lambda _name: "/gone")
    before = _kept(node)
    refused = _send("adapter.train", {**plan, "name": "gone"})
    assert refused["ok"] is False and "team/app" in json.dumps(refused), refused
    assert _kept(node) == before


def test_the_shown_training_command_names_the_forge(monkeypatch):
    shown = AdminRunner.show_command("adapter.train", {"name": "tidy", "repo": "team/app"})
    assert shown == "ragon-admin adapter train --repo forge:team/app tidy"


def test_a_list_that_cannot_be_read_refuses_the_pick(node, reached, monkeypatch):
    _on_platform(monkeypatch, "linux")

    def broken() -> dict[str, Any]:
        print("noise on the answer channel")
        raise RuntimeError("unreadable")

    monkeypatch.setattr(AdapterStore, "entries", broken)
    answer = _send("adapter.remove", {"name": "tidy"})
    assert answer["ok"] is False and answer["refused"] == "inputs"
    assert "no list" in answer["summary"]
    assert reached == []
    shown = io.StringIO()
    AdminRunner.main(io.StringIO(json.dumps({"op": "choices", "list": "adapter.list"})), shown)
    assert len(shown.getvalue().splitlines()) == 1
    assert json.loads(shown.getvalue())["ok"] is False


def _choices(name: str) -> dict[str, Any]:
    shown = io.StringIO()
    AdminRunner.main(io.StringIO(json.dumps({"op": "choices", "list": name})), shown)
    return json.loads(shown.getvalue())


@pytest.mark.parametrize(
    ("name", "read", "reason"),
    [
        ("remote.peers", "remote_peers_report", "The control plane did not answer."),
        ("monitor.items", "monitor_status_report", "ragon-node-monitor status failed."),
    ],
)
def test_a_read_that_failed_is_no_empty_list(node, monkeypatch, name, read, reason):
    """The read says itself that it failed; the list said nothing of it (#4273)."""
    monkeypatch.setattr(MonitorCommand, "executable", lambda: "monitor")
    monkeypatch.setattr(AdminRunner, read, lambda _inputs: {"fields": {"items": []}})
    assert _choices(name)["fields"]["items"] == []
    monkeypatch.setattr(
        AdminRunner, read, lambda _inputs: {"ok": False, "summary": reason, "fields": {}}
    )
    answer = _choices(name)
    assert (answer["ok"], answer["summary"]) == (False, reason), answer


def test_certificates_that_cannot_be_read_are_no_empty_list(node, monkeypatch):
    rows = [{"service": name} for name in ("web", "forge", "accounts")]
    monkeypatch.setattr(
        AdminRunner, "_read_projected_certificates", lambda: (OWN, False, None, rows)
    )
    assert [item["id"] for item in _choices("cert.list")["fields"]["items"]] == [
        "web", "forge", "accounts",
    ]  # fmt: skip
    monkeypatch.setattr(
        AdminRunner,
        "_read_projected_certificates",
        lambda: (None, True, "node_identity_unavailable", []),
    )
    answer = _choices("cert.list")
    assert answer["ok"] is False and "ertificate" in answer["summary"], answer


def test_a_forge_that_answers_without_repositories_is_an_empty_list(node, monkeypatch):
    monkeypatch.setattr(ForgeRepositories, "all", list)
    ForgeSettings.update_state(role="record")
    answer = _choices("forge.repos")
    assert (answer["ok"], answer["fields"]["items"]) == (True, []), answer

    def silent() -> list[dict[str, Any]]:
        raise RuntimeError("the forge did not list its repositories (HTTP 0)")

    monkeypatch.setattr(ForgeRepositories, "all", silent)
    answer = _choices("forge.repos")
    assert answer["ok"] is False and "Forge" in answer["summary"], answer


@pytest.mark.skipif(sys.platform == "win32", reason="a symlink needs a privilege on Windows")
def test_a_diffusion_model_is_still_picked_when_a_model_folder_is_unread(node):
    """The registry offers it, whatever the folders hold."""
    from dreamference.admin.signal_server_actions import AdminSignalServerActions

    offered = AdminSignalServerActions.offered_models()
    hub = node / ".cache/huggingface/hub"
    (hub / "models--org--big").rmdir()
    hub.rmdir()
    hub.symlink_to(hub)  # a loop: listing it fails for every user
    assert _choices("model.list")["ok"] is False
    assert set(offered) - {"org/big"} <= set(AdminSignalServerActions.offered_models())


def test_without_the_accounts_store_the_refusal_names_the_store(monkeypatch, reached):
    """The pick has no list then, and that is not the reason an administrator needs."""
    monkeypatch.setattr(AdminAccounts, "_verified_actor", lambda _self: None)
    answer = _send("node.user.remove", {"name": "ada"})
    assert answer["ok"] is False and answer["refused"] == "ownership", answer
    assert reached == []


@pytest.mark.parametrize(
    "value", ["../up", "org/../up", "org\\big", "org/./big", "org/bad\x07name"]
)
def test_a_listed_value_that_leaves_its_folder_is_refused(value):
    """A slash is allowed for an exact match only; dots, backslashes and control characters never."""
    context = (catalogue.load_catalogue(), {"model.list": [value, "org/big"]})
    assert catalogue._pick_why("pick:model.list", value, context) is not None
    assert catalogue._pick_why("pick:model.list", "org/big", context) is None
    assert catalogue._pick_why("pick:model.list", "org/bi", context) is not None
    assert catalogue._pick_why("pick:model.list", "org/big", (context[0], {})) is not None


def test_remove_matrix_answers_the_question_the_page_already_asked(reached):
    """The command deletes nothing without its yes switch (#4092)."""
    answer = _send("matrix.remove", {})
    assert answer["ok"] is True, answer
    assert [(call.matrix_command, call.yes) for call in reached] == [("remove", True)]
    assert AdminRunner.show_command("matrix.remove", {}) == "ragon-admin matrix remove --yes"


def _registered(home: Path, monkeypatch) -> tuple[Path, str]:
    from dreamference.admin.cluster_index_actions import (
        CONTEXT_REGISTRY_DIR,
        AdminClusterIndexActions,
    )

    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.GLOBAL_DREAMFERENCE_CONFIG_PATH",
        home / ".config" / "dreamference" / "config.toml",
    )
    folder = home / "project"
    folder.mkdir()
    registry = AdminClusterIndexActions._config_dir() / CONTEXT_REGISTRY_DIR
    registry.mkdir(parents=True)
    (registry / "one").write_text(str(folder), encoding="utf-8")
    return folder, hashlib.sha256(str(folder).encode()).hexdigest()


def test_the_index_is_built_in_the_picked_folder(monkeypatch, tmp_path, reached):
    """The list offers ids, so that no path leaves the node; the command gets the folder (#4095)."""
    monkeypatch.setenv("HOME", str(tmp_path))
    folder, picked = _registered(tmp_path, monkeypatch)
    assert AdminLocalReads.choices("index.dirs") == [picked]
    answer = _send("index", {"dir": picked})
    assert answer["ok"] is True, answer
    assert [call.dir for call in reached] == [str(folder)]
    assert str(folder) not in json.dumps(answer)
    assert str(folder) not in AdminRunner.show_command("index", {"dir": picked})


def test_a_picked_folder_that_is_gone_is_an_error(monkeypatch, tmp_path, reached):
    monkeypatch.setenv("HOME", str(tmp_path))
    shared = tmp_path / "shared-config"
    (shared / "context-workspaces").mkdir(parents=True)
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.GLOBAL_DREAMFERENCE_CONFIG_PATH",
        shared / "config.toml",
    )
    folder, picked = _registered(tmp_path, monkeypatch)
    folder.rmdir()
    answer = _send("index", {"dir": picked})
    assert answer["ok"] is False and answer["refused"] == "inputs"
    refused = AdminRunner.run(
        {"action": "index", "inputs": {"dir": picked}}, lists={"index.dirs": [picked]}
    )
    assert refused["ok"] is False and "folder" in refused["summary"]
    assert reached == []


@pytest.mark.parametrize("kind", ["missing", "file"])
def test_the_shell_refuses_to_index_what_is_no_folder(monkeypatch, tmp_path, capsys, kind):
    """`ragon-admin index --dir` said "Workspace Indexed!" with 0 files."""
    target = tmp_path / "target"
    if kind == "file":
        target.write_text("x", encoding="utf-8")
    monkeypatch.setattr(ContextEngine, "index_workspace", lambda *_a, **_k: pytest.fail("indexed"))
    with pytest.raises(SystemExit) as stop:
        main(["index", "--dir", str(target)])
    assert stop.value.code == 1
    assert "Workspace Indexed" not in capsys.readouterr().out


@pytest.mark.parametrize(
    ("told", "expected"),
    [
        ({"configWritable": True}, True),
        ({"configWritable": False}, False),
        ({"writable": True}, True),
        ({"writable": False}, False),
        ({"configWritable": False, "writable": True}, False),
        ({}, False),
    ],
)
def test_the_air_gap_answer_reads_whether_its_file_can_be_written(told, expected):
    """The node says `configWritable`; one of an older release said `writable` (#4112)."""
    fields = {"level": "off", "configured": "off", **told}
    envelope = {"ok": True, "summary": "Air-gap is off.", "fields": fields}
    context = AdminResultAdapters.Context(action="airgap.status")
    assert AdminResultAdapters.adapt("AirGap", envelope, context)["writable"] is expected
