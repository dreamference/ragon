"""Every node-to-node operation has a row in contracts/admin-api/remote-map.json.

A new `serve-job` verb or a new caller of the pairing fails here until it is mapped to the
official Admin API (docs/dev/admin-api-remote.md).
"""

import argparse
import json
import re
from pathlib import Path

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.forge import forge_serve
from dreamference.night_shift import night_shift_remote
from dreamference.node import node_admin_hop, node_pairing, node_serve

ROOT = Path(__file__).resolve().parents[1]
MAP = json.loads((ROOT / "contracts/admin-api/remote-map.json").read_text())
ROWS = {row["verb"]: row for row in MAP["operations"]}
CALL = re.compile(r"NodePairing\.(?:run|ssh_command)\(|\bcls\.ssh_command\(")
VERB = re.compile(r"(?:forge|job|night|admin|model|git)-[a-z0-9-]+")


def _constants(module) -> set[str]:
    return {
        value
        for name, value in vars(module).items()
        if name.isupper() and isinstance(value, str) and VERB.fullmatch(value)
    }


def _served(implementation: str) -> set[str]:
    return {verb for verb, row in ROWS.items() if implementation in row["served_by"]}


def test_every_python_verb_has_a_row():
    verbs = set(node_serve.ADMIN_COMMANDS) | set(node_serve.GIT_SERVICES)
    for module in (node_serve, forge_serve, night_shift_remote, node_admin_hop):
        verbs |= _constants(module)
    verbs |= {
        node_pairing.INFO_OPERATION,
        node_serve.SET_MODEL_OPERATION,
        node_serve.UNPAIR_OPERATION,
        node_serve.WIPE_OPERATION,
        node_serve.RECEIVE_OPERATION,
        node_serve.POWER_OPERATION,
        node_serve.MONITOR_STATUS_OPERATION,
        "night-fetched",
    }

    verbs.discard(node_admin_hop.NONCE_FILE)

    assert _served("python") == verbs


def test_every_native_verb_has_a_row():
    source = (ROOT / "ragon-rs/src/node_pairing.rs").read_text()
    table = source[source.index("pub fn route(") : source.index("/// The job operations")]
    jobs = source[source.index("pub const JOB_OPERATIONS") :].split("];", 1)[0]
    arms = "\n".join(line for line in table.splitlines() if "=>" in line or line.strip().startswith("("))
    verbs = set(re.findall(r'"([a-z0-9-]+)"', arms)) | set(re.findall(r'"([a-z0-9-]+)"', jobs))
    verbs |= {"git-upload-pack", "git-receive-pack"}

    assert _served("native") == verbs


def test_every_sender_is_listed():
    found = {
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "dreamference").rglob("*.py")
        if CALL.search(path.read_text(encoding="utf-8"))
    }
    found |= {
        path.relative_to(ROOT).as_posix()
        for folder in ("ragon-rs/src", "ragon-rs/web/src")
        for path in (ROOT / folder).rglob("*.rs")
        if 'Command::new("ssh")' in path.read_text(encoding="utf-8")
    }

    assert found - set(MAP["senders"]) == set()
    assert all((ROOT / sender).is_file() for sender in MAP["senders"])


def test_rows_name_real_catalogue_actions():
    catalogue = json.loads((ROOT / "dreamference/admin/admin_actions.json").read_text())["actions"]
    known = set(catalogue) if isinstance(catalogue, dict) else {entry["id"] for entry in catalogue}

    assert len(ROWS) == len(MAP["operations"])
    for row in ROWS.values():
        assert row["class"] in {"hop", "action", "peer", "stream"}
        assert row["scope"] in {"read", "operate", "admin", "per-action"}
        assert set(row["actions"]) <= known
        assert bool(row["actions"]) == (row["class"] == "action")


def _commands(parser: argparse.ArgumentParser, path: tuple[str, ...] = ()) -> set[str]:
    found = {".".join(path)} if path else set()
    for action in parser._actions:
        if isinstance(action, argparse._SubParsersAction):
            for name, child in action.choices.items():
                found |= _commands(child, (*path, name))
    return found


def test_every_action_naming_a_node_says_how_it_gets_there():
    catalogue = json.loads((ROOT / "dreamference/admin/admin_actions.json").read_text())["actions"]
    named = {name for name, spec in catalogue.items() if "node.list" in json.dumps(spec["inputs"])}
    mapped = MAP["commands"]["actions"]
    commands = _commands(DreamferenceCLIController.build_parser())

    assert set(mapped) == named
    for name, how in mapped.items():
        if how == "no-cli":
            assert name not in commands, f"{name} has a command now: map its operations"
        elif how != "local":
            assert set(how) <= set(ROWS), name


def test_every_ssh_user_is_a_sender_or_out_of_scope():
    users = {
        path.relative_to(ROOT).as_posix()
        for path in (ROOT / "dreamference").rglob("*.py")
        if re.search(r'"\.?ssh"', path.read_text(encoding="utf-8"))
    }

    assert users - set(MAP["senders"]) - set(MAP["other_ssh"]["files"]) == set()
