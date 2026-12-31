"""Every node-to-node operation has a row in contracts/admin-api/remote-map.json.

A new `serve-job` verb, pairing call or remote-capable command fails here until it is mapped to
the official Admin API (docs/dev/admin-api-remote.md).
"""

import argparse
import ast
import inspect
import json
import re
from collections import Counter
from pathlib import Path
from types import ModuleType

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.forge import forge_serve
from dreamference.night_shift import night_shift_remote
from dreamference.node import node_admin_hop, node_serve

ROOT = Path(__file__).resolve().parents[1]
MAP = json.loads((ROOT / "contracts/admin-api/remote-map.json").read_text(encoding="utf-8"))
ROWS = {row["verb"]: row for row in MAP["operations"]}
SERVE_MODULES = (node_serve, forge_serve, night_shift_remote, node_admin_hop)
# Verbs dispatched by prefix to a module whose own dispatch compares no `operation` name.
PREFIX_ONLY = {"power-plug", "monitor-status"}
SENDS = {"NodePairing.run", "NodePairing.ssh_command", "cls.ssh_command", "NodeRemote.request"}
# Helpers that send what their caller names.
HELPERS = {
    "dreamference/node/node_remote.py": "cls.request",
    "dreamference/node/node_job_sender.py": "cls._ask",
}
COMMAND_TREES = ("node", "forge", "night", "swe-bench")
ACTION_TREES = (*COMMAND_TREES, "backup", "monitor", "update", "fleet")


def _served(implementation: str) -> set[str]:
    return {verb for verb, row in ROWS.items() if implementation in row["served_by"]}


def _values(node: ast.expr, module: ModuleType) -> set[str]:
    """The verbs a dispatch arm compares `operation` with."""
    if isinstance(node, ast.Constant):
        return {node.value} if isinstance(node.value, str) else set()
    if isinstance(node, ast.Name):
        value = getattr(module, node.id)
        return {value} if isinstance(value, str) else set(value)
    if isinstance(node, (ast.Tuple, ast.List, ast.Set)):
        return set().union(*(_values(item, module) for item in node.elts))
    return set()


def _dispatched(source: str, module: ModuleType) -> set[str]:
    verbs: set[str] = set()
    for node in ast.walk(ast.parse(source)):
        if not (isinstance(node, ast.Compare) and isinstance(node.left, ast.Name)):
            continue
        if node.left.id == "operation":
            for comparator in node.comparators:
                verbs |= _values(comparator, module)
    return verbs


def _call_sites(source: str, path: str) -> dict[str, int]:
    """Counts, per function of a file, the calls that send a pairing request."""
    found: Counter[str] = Counter()
    wanted = SENDS | ({HELPERS[path]} if path in HELPERS else set())

    def walk(node: ast.AST, scope: list[str]) -> None:
        for child in ast.iter_child_nodes(node):
            named = isinstance(child, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef))
            if isinstance(child, ast.Call) and ast.unparse(child.func) in wanted:
                found[f"{path}::{'.'.join(scope)}"] += 1
            walk(child, [*scope, child.name] if named else scope)

    walk(ast.parse(source), [])
    return dict(found)


def _leaves(parser: argparse.ArgumentParser, path: tuple[str, ...] = ()) -> set[str]:
    subs = [a for a in parser._actions if isinstance(a, argparse._SubParsersAction)]
    if not subs:
        return {".".join(path)}
    return set().union(
        *(_leaves(child, (*path, name)) for a in subs for name, child in a.choices.items())
    )


def test_every_python_verb_has_a_row():
    verbs = set(PREFIX_ONLY)
    for module in SERVE_MODULES:
        verbs |= _dispatched(inspect.getsource(module), module)

    assert _served("python") == verbs


def test_a_new_dispatch_arm_is_seen_whatever_its_name():
    source = 'def serve(operation):\n    if operation == "reboot" or operation in ("a-b",):\n        pass\n'

    assert _dispatched(source, node_serve) == {"reboot", "a-b"}


def test_every_native_verb_has_a_row():
    source = (ROOT / "ragon-rs/src/node_pairing.rs").read_text(encoding="utf-8")
    table = source[source.index("pub fn route(") : source.index("/// The job operations")]
    jobs = source[source.index("pub const JOB_OPERATIONS") :].split("];", 1)[0]
    arms = "\n".join(
        line for line in table.splitlines() if "=>" in line or line.strip().startswith("(")
    )
    verbs = set(re.findall(r'"([a-z0-9-]+)"', arms)) | set(re.findall(r'"([a-z0-9-]+)"', jobs))
    verbs |= {"git-upload-pack", "git-receive-pack"}

    assert _served("native") == verbs


def test_every_native_node_word_is_mapped():
    node = (ROOT / "ragon-rs/src/node.rs").read_text(encoding="utf-8")
    pairing = node[node.index("pub fn is_pairing_words") :].split("\n}", 1)[0]
    transfer = (ROOT / "ragon-rs/src/node_model_transfer.rs").read_text(encoding="utf-8")
    command = transfer[transfer.index("fn command(") :].split("\nfn ", 1)[0]
    words = set(re.findall(r'\["([a-z0-9-]+)"', pairing))
    words |= set(re.findall(r'cmd == "([a-z0-9-]+)"', command))

    assert set(MAP["native_commands"]["words"]) == words


def test_every_sender_is_listed():
    found = {
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "dreamference").rglob("*.py")
        if _call_sites(path.read_text(encoding="utf-8"), path.relative_to(ROOT).as_posix())
    }
    found |= {
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "ragon-rs").rglob("*.rs")
        if "target" not in path.parts
        and path.is_file()
        and re.search(r'Command::new\("(ssh|rsync)"\)', path.read_text(encoding="utf-8"))
    }

    assert found - set(MAP["senders"]) == set()
    assert all((ROOT / sender).is_file() for sender in MAP["senders"])


def test_every_pairing_call_is_recorded():
    found: dict[str, int] = {}
    for path in (ROOT / "dreamference").rglob("*.py"):
        found |= _call_sites(path.read_text(encoding="utf-8"), path.relative_to(ROOT).as_posix())

    assert found == MAP["call_sites"]["functions"]


def test_a_new_pairing_call_is_seen():
    source = "class NodeRemote:\n    def reboot(cls):\n        return cls.request('n', 'reboot')\n"

    assert _call_sites(source, "dreamference/node/node_remote.py") == {
        "dreamference/node/node_remote.py::NodeRemote.reboot": 1
    }


def test_every_ssh_user_is_a_sender_or_out_of_scope():
    ssh = re.compile(r"""["']\.?ssh["']|["']rsync["']|\bFleetSession\b|GIT_SSH""")
    users = {
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "dreamference").rglob("*.py")
        if ssh.search(path.read_text(encoding="utf-8"))
    }

    assert users - set(MAP["senders"]) - set(MAP["other_ssh"]["files"]) == set()


def test_every_remote_capable_command_says_how_it_gets_there():
    catalogue = json.loads(
        (ROOT / "dreamference/admin/admin_actions.json").read_text(encoding="utf-8")
    )["actions"]
    leaves = _leaves(DreamferenceCLIController.build_parser())
    wanted = {name for name in leaves if name.split(".")[0] in COMMAND_TREES}
    wanted |= {
        name
        for name, spec in catalogue.items()
        if name.split(".")[0] in ACTION_TREES or "node.list" in json.dumps(spec["inputs"])
    }
    mapped = MAP["commands"]["actions"]

    assert wanted - set(mapped) == set()
    assert set(mapped) - wanted - leaves - set(catalogue) == set()
    for name, how in mapped.items():
        if how == "no-cli":
            assert name not in leaves, f"{name} has a command now: map its operations"
        elif how not in ("local", "bootstrap"):
            assert how and set(how) <= set(ROWS), name


def test_member_jobs_and_provisioning_are_mapped_as_they_run():
    commands = MAP["commands"]["actions"]

    assert commands["backup.now"] == ["admin-job"]
    assert commands["backup.destinations"] == ["admin-action"]
    assert set(ROWS["admin-job"]["routes"]) == {"start", "status", "log", "cancel"}
    assert not any(verb.startswith("model-") for verb in commands["node.provision"])
    for name in ("node.list", "node.logs", "node.cancel", "node.fetch", "forge.backup"):
        assert isinstance(commands[name], list), name


def test_rows_name_real_catalogue_actions():
    catalogue = json.loads(
        (ROOT / "dreamference/admin/admin_actions.json").read_text(encoding="utf-8")
    )["actions"]

    assert len(ROWS) == len(MAP["operations"])
    for row in ROWS.values():
        assert row["class"] in {"hop", "action", "peer", "stream"}
        assert row["scope"] in {"read", "operate", "admin", "per-action"}
        assert set(row["actions"]) <= set(catalogue)
        assert bool(row["actions"]) == (row["class"] == "action")


@pytest.mark.xfail(strict=True, reason="bug #5220: the job-list row names only node jobs")
def test_the_job_list_row_names_every_command_that_sends_it():
    assert set(ROWS["job-list"]["cli"]) == {"node jobs", "node run", "node fetch"}
