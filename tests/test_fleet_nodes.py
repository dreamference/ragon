"""Admin's Nodes page on the primary: its rows, its drains and its caps (FRONTDOOR R42, R54, R55).

`contracts/admin-api/nodes-page.json` is what the page reads. The gate's side of a saved cap or
drain is in `test_front_door_gate.py`, with a real gate.
"""

from __future__ import annotations

import json
import sqlite3
import time
from pathlib import Path

import pytest

from dreamference import __version__
from dreamference.admin.fleet_nodes import NO_PRIMARY_ID, REASONS, TEXT
from dreamference.admin.fleet_nodes import OLD_WAY as OLD_WAY_STATE
from dreamference.admin.runner import AdminRunner
from dreamference.node import node_verdict
from dreamference.node.group_endpoint import (
    node_failed_error,
    node_report_error,
    node_state,
    node_states,
)
from dreamference.node.group_endpoint.door_nodes import NODES_FILE, SERVED_FILE
from dreamference.node.group_endpoint.pool_state import STATE_FILE
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_health_view import NodeHealthView
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_monitor_status import NodeMonitorStatus
from dreamference.node.node_pairing import NodePairing
from dreamference.node.old_way_nodes import OLD_WAY, OldWayNodes
from dreamference.node.removed_nodes import CANNOT, LIST, NODE, PIN, RemovedNodes
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL, GateSettings

ROOT = Path(__file__).resolve().parent.parent
CONTRACT = json.loads((ROOT / "contracts/admin-api/nodes-page.json").read_text(encoding="utf-8"))
OWN = "11111111-1111-4111-8111-111111111111"
BETA = "22222222-2222-4222-8222-222222222222"
GAMMA = "33333333-3333-4333-8333-333333333333"
STRANGER = "44444444-4444-4444-8444-444444444444"
SERVED = {"version": "0.9.12", "build": "b"}
PASSED = {"tested": True, **SERVED, "primary": "b", "tested_at": 1_766_480_000}


FIXTURES = Path(__file__).parents[1] / "ragon-rs/node-monitor/tests/fixtures"


class Primary:
    """A primary with two paired nodes: the files its gate and its self-tests write."""

    def __init__(self, home: Path) -> None:
        self.home = home
        self.gate = home / GATE_DIR_REL
        (self.gate / "runtime").mkdir(parents=True)
        (self.gate / SERVED_FILE).write_text(json.dumps(SERVED))
        self.list_nodes()

    def list_nodes(self, **changes: dict) -> None:
        """What the self-tests found; `changes` by the node's name."""
        ids = {"beta": BETA, "gamma": GAMMA}
        rows = {
            node: {"host": "127.0.0.1", "port": 1, **changes.get(name, PASSED)}
            for name, node in ids.items()
        }
        (self.gate / NODES_FILE).write_text(json.dumps({"version": 1, "nodes": rows}))

    def tell(self, age: float = 0, **changes: dict) -> None:
        """What the gate says of the nodes, `age` seconds ago."""
        fine = {"state": "ready", "reason": "", "version": "0.9.12"}
        fine |= {"sessions": 0, "seats": 12, "error": None}
        ids = {"own": OWN, "beta": BETA, "gamma": GAMMA}
        rows = {node: {**fine, **changes.get(name, {})} for name, node in ids.items()}
        found = {"version": 1, "time": time.time() - age, "primary": OWN, "nodes": rows}
        (self.gate / "runtime" / STATE_FILE).write_text(json.dumps(found))

    @staticmethod
    def run(action: str, **inputs: object) -> dict:
        return AdminRunner.run({"action": action, "inputs": inputs}, platform="linux")

    def show(self) -> dict[str, dict]:
        """The rows by name, the primary's as `own`."""
        done = self.run("fleet.nodes")
        assert done["ok"], done
        fields = done["fields"]
        assert set(fields) == set(CONTRACT["answer"])
        for row in fields["nodes"]:
            assert list(row) == list(CONTRACT["row"])
            assert row["state"] in CONTRACT["states"]
        own, *others = fields["nodes"]
        assert own["id"] == OWN and own["primary"]
        assert not any(row["primary"] for row in others)
        return {"own": own, **{row["name"]: row for row in others}}


@pytest.fixture
def primary(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Primary:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: OWN))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / GATE_DIR_REL)
    paired = [{"node": BETA, "name": "beta"}, {"node": GAMMA, "name": "gamma"}]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda _cls: paired))
    return Primary(tmp_path)


def test_a_row_says_what_the_gate_and_the_settings_say(primary: Primary) -> None:
    failed = {"reason": "stalled", "time": 1_766_480_400.5}
    primary.tell(own={"sessions": 3}, beta={"sessions": 8, "error": failed})
    assert primary.run("fleet.cap.set", node=BETA, cap=8)["ok"]
    rows = primary.show()
    assert rows["own"]["version"] == __version__
    assert (rows["own"]["state"], rows["own"]["sessions"]) == ("ready", 3)
    assert rows["beta"] == {
        "id": BETA,
        "name": "beta",
        "primary": False,
        "state": "ready",
        "reason": "",
        "detail": "",
        "drained": False,
        "version": "0.9.12",
        "sessions": 8,
        "seats": 12,
        "cap": 8,
        "secretsLeft": False,
        "addCommand": None,
        "lastError": {"when": "2025-12-23T09:00:00Z", "text": REASONS["stalled"]},
        "health": NodeHealthView.unknown(),  # no monitor has judged it
    }
    assert rows["own"]["health"] is None
    assert rows["gamma"]["cap"] is None and rows["gamma"]["lastError"] is None


def _judged(home: Path, node: str, at: float, health: str = "degraded") -> None:
    """Store one `NodeState` as `health_state.rs` writes it."""
    database = NodeMonitorStatus.state_dir(home) / "monitor.sqlite"
    database.parent.mkdir(parents=True, exist_ok=True)
    # The very fields `health_state.rs` stores; its own test holds it to this file.
    state = {**json.loads((FIXTURES / "node-state-v1.json").read_text()), "health": health}
    connection = sqlite3.connect(database)
    connection.execute("PRAGMA journal_mode=WAL")
    connection.execute(
        "CREATE TABLE IF NOT EXISTS health_state(node TEXT PRIMARY KEY, at INTEGER, doc TEXT)"
    )
    connection.execute(
        "INSERT OR REPLACE INTO health_state VALUES (?1, ?2, ?3)",
        (node, int(at), json.dumps(state)),
    )
    connection.commit()
    connection.close()


@pytest.mark.parametrize(("age", "shown"), [(0, "degraded"), (600, "unknown")])
def test_a_row_shows_what_the_monitor_judged_and_never_an_old_state_as_current(
    primary: Primary, tmp_path: Path, age: int, shown: str
) -> None:
    primary.tell()
    _judged(tmp_path, BETA, time.time() - age)
    rows = primary.show()
    assert rows["beta"]["health"]["state"] == shown
    if shown == "degraded":
        assert rows["beta"]["health"]["reason"] == "The disk is 94 % full."
        assert rows["beta"]["health"]["next"] == "Free space or move models."
    assert rows["gamma"]["health"] == NodeHealthView.unknown()
    assert rows["own"]["health"] is None


def test_a_row_has_no_health_while_the_switch_is_off(primary: Primary, tmp_path: Path) -> None:
    primary.tell()
    _judged(tmp_path, BETA, time.time())
    config = tmp_path / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[features]\nnode_health = false\n", encoding="utf-8")
    assert primary.show()["beta"]["health"] is None


def test_the_audit_search_lists_a_repair_the_monitor_wrote(
    primary: Primary, tmp_path: Path
) -> None:
    line = (FIXTURES / "repair-audit-v1.json").read_text(encoding="utf-8")
    log = tmp_path / ".local" / "state" / "dreamference" / "admin-audit.jsonl"
    log.parent.mkdir(parents=True, exist_ok=True)
    log.write_text(line, encoding="utf-8")
    done = primary.run("audit.search", result="any", **{"from": "2025-12-23", "to": "2025-12-23"})
    assert done["ok"], done
    (row,) = done["fields"]["rows"]
    assert (row["who"], row["what"], row["node"]) == ("node monitor", "service.restart", "node-a")
    assert (row["result"], row["via"]) == ("failed", "page")


def test_a_node_of_another_version_is_held_out_and_the_row_says_so(primary: Primary) -> None:
    sentence = "The node runs 0.9.11, the primary runs 0.9.12."
    held = {**PASSED, "tested": False, "version": "0.9.11", "problem": "version"}
    primary.list_nodes(gamma={**held, "detail": sentence})
    for told in (True, False):  # with the running gate, and from the list alone
        if told:
            primary.tell(gamma={"state": "held-out", "reason": "version", "version": None})
        else:
            primary.tell(age=60)
        row = primary.show()["gamma"]
        assert (row["state"], row["reason"], row["detail"]) == ("held-out", "version", sentence)
        assert row["version"] == "0.9.11"
        assert row["lastError"] == {"when": "2025-12-23T08:53:20Z", "text": sentence}


@pytest.mark.parametrize(("stalled", "newest"), [(-60, "version"), (60, "stalled")])
def test_the_last_error_is_the_newest_one(primary: Primary, stalled: int, newest: str) -> None:
    """A request can fail before or after the self-test finds a problem."""
    sentence = "The node runs 0.9.11, the primary runs 0.9.12."
    row = {**PASSED, "tested": False, "version": "0.9.11", "problem": "version"}
    primary.list_nodes(gamma={**row, "detail": sentence})
    tested_at = 1_766_480_000
    failed = {"reason": "stalled", "time": tested_at + stalled}
    primary.tell(gamma={"state": "held-out", "reason": "version", "error": failed})
    shown = primary.show()["gamma"]["lastError"]["text"]
    assert shown == {"version": sentence, "stalled": REASONS["stalled"]}[newest]


def test_the_last_errors_stay_when_the_gate_stops(primary: Primary) -> None:
    failed = {"error": {"reason": "stalled", "time": 1_766_480_400.5}}
    for age in (0, 60):
        primary.tell(age=age, own=failed, beta=failed)
        rows = primary.show()
        for name in ("own", "beta"):
            assert rows[name]["state"] == ("unknown" if age else "ready")
            assert rows[name]["lastError"] == {
                "when": "2025-12-23T09:00:00Z",
                "text": REASONS["stalled"],
            }


def test_a_gate_that_says_nothing_leaves_the_state_unknown(primary: Primary) -> None:
    waits = {"tested": False, "waiting": "busy", "detail": "The node is busy."}
    primary.list_nodes(gamma=waits)
    for age in (None, 60):
        if age is not None:
            primary.tell(age=age)
        rows = primary.show()
        for name in ("own", "beta"):
            assert (rows[name]["state"], rows[name]["detail"]) == ("unknown", TEXT["no_state"])
            assert rows[name]["sessions"] is None and rows[name]["seats"] is None
        assert (rows["gamma"]["state"], rows["gamma"]["detail"]) == ("testing", waits["detail"])


@pytest.mark.parametrize(
    ("node", "entry", "detail"),
    [
        (STRANGER, {"open": [LIST, NODE], "why": "it did not answer"}, ""),
        (STRANGER, {"open": [PIN], "why": CANNOT}, CANNOT.replace("its", "Its", 1)),
        (STRANGER, {"open": [PIN], "why": CANNOT, "read": True}, None),
        (STRANGER, {"open": [PIN], "why": ""}, None),
        (BETA, {"open": [NODE], "why": ""}, None),  # cut off: the node is still paired
    ],
)
def test_a_removed_node_is_shown_while_the_secrets_are_on_it(
    primary: Primary, node: str, entry: dict, detail: str | None
) -> None:
    path = RemovedNodes.path(node)
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps({"node": node, "name": "theta", **entry}))
    primary.tell()
    rows = primary.show()
    assert not rows["beta"]["secretsLeft"]
    if detail is None:
        assert set(rows) == {"own", "beta", "gamma"}
        return
    example = next(row for row in CONTRACT["answer"]["nodes"] if row["state"] == "unpaired")
    assert rows["theta"] == {**example, "id": node, "detail": detail}


def test_a_node_of_an_older_release_is_not_paired_yet_and_one_action_pairs_it(
    primary: Primary, monkeypatch: pytest.MonkeyPatch
) -> None:
    old = {"node": STRANGER, "name": "kappa", OLD_WAY: True}
    known = [*NodePairing.paired(), old]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda _cls: known))
    primary.tell()
    example = next(row for row in CONTRACT["answer"]["nodes"] if row["state"] == "old-way")
    rows = primary.show()
    assert rows["kappa"] == {**example, "id": STRANGER}
    assert {row["state"] for name, row in rows.items() if name != "kappa"} == {"ready"}

    monkeypatch.setattr(NodePairing, "find", classmethod(lambda _cls, name: {STRANGER: old}[name]))
    asked, reason = [], "it runs an older Ragon; update it first"
    monkeypatch.setattr(NodeCertificate, "is_primary", staticmethod(lambda: True))
    monkeypatch.setattr(OldWayNodes, "_not_ready", lambda record: asked.append(record) or reason)
    done = primary.run("node.upgrade", name=STRANGER)
    assert asked == [old], done
    assert not done["ok"]
    assert done["log"] == [f"❌ kappa works as before: {reason}"]


def test_the_caps_and_the_drains_are_saved_where_the_gate_reads_them(primary: Primary) -> None:
    for action, node in (("node.drain", BETA), ("node.undrain", GAMMA)):
        assert primary.run(action, name=node)["ok"]
    assert primary.run("fleet.cap.set", node=OWN, cap=2)["ok"]
    assert primary.run("fleet.user-cap.set", cap=7)["fields"]["userCap"] == 7
    saved = GateSettings(primary.gate).read()
    assert saved["user_cap"] == 7 and saved["nodes"][OWN]["cap"] == 2
    assert saved["nodes"][BETA]["drain"] and not saved["nodes"][GAMMA]["drain"]
    shown = primary.run("fleet.nodes")["fields"]
    assert (shown["userCap"], shown["userCapDefault"]) == (7, 4)
    assert [row["drained"] for row in shown["nodes"]] == [False, True, False]
    assert primary.run("fleet.cap.set", node=OWN)["ok"] and primary.run("fleet.user-cap.set")["ok"]
    assert primary.show()["own"]["cap"] is None
    assert primary.run("fleet.nodes")["fields"]["userCap"] == 4


def test_a_primary_without_nodes_shows_no_default_cap_on_a_users_sessions(
    primary: Primary, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The gate counts sessions there only once Admin saved a cap (test_front_door_gate)."""

    def cap() -> int | None:
        return primary.run("fleet.nodes")["fields"]["userCap"]

    def cleared_cap() -> int | None:
        return primary.run("fleet.nodes")["fields"]["userCapDefault"]

    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda _cls: []))
    (primary.gate / NODES_FILE).unlink()
    assert cap() is cleared_cap() is None
    GateSettings(primary.gate).set_node_cap(BETA, 2)
    assert cap() is cleared_cap() is None, "the cap of a node that was removed counts no more"
    assert primary.run("fleet.user-cap.set", cap=2)["fields"]["userCap"] == cap() == 2
    assert cleared_cap() is None, "an empty field would end the cap, not set the default one"
    cleared = primary.run("fleet.user-cap.set")
    assert cleared["fields"]["userCap"] is cap() is None and "no cap" in cleared["summary"]
    assert primary.run("fleet.cap.set", node=OWN, cap=3)["ok"]
    assert cap() == cleared_cap() == 4, (
        "with a cap of its own model the primary schedules, and so it counts"
    )


@pytest.mark.parametrize(
    ("action", "inputs"),
    [
        ("node.drain", {"name": OWN}),
        ("node.drain", {"name": STRANGER}),
        ("node.undrain", {"name": STRANGER}),
        ("fleet.cap.set", {"node": STRANGER, "cap": 2}),
        ("fleet.cap.set", {"node": BETA, "cap": 0}),
        ("fleet.cap.set", {"node": BETA, "cap": 1025}),
        ("fleet.cap.set", {"node": BETA, "cap": "2"}),
        ("fleet.cap.set", {"cap": 2}),
        ("fleet.user-cap.set", {"cap": 0}),
        ("fleet.user-cap.set", {"cap": True}),
    ],
)
def test_a_wrong_input_is_refused_and_saves_nothing(
    primary: Primary, action: str, inputs: dict
) -> None:
    done = primary.run(action, **inputs)
    assert done["ok"] is False and done["refused"] == "inputs", done
    assert GateSettings(primary.gate).read()["nodes"] == {}


@pytest.mark.parametrize(
    ("action", "inputs"),
    [
        ("fleet.nodes", {}),
        ("fleet.cap.set", {"node": BETA, "cap": 2}),
        ("fleet.user-cap.set", {"cap": 2}),
        ("node.drain", {"name": BETA}),
    ],
)
def test_a_node_that_is_not_the_primary_refuses(
    primary: Primary, action: str, inputs: dict
) -> None:
    folder = primary.home / ".config/dreamference"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "node-advertise.json").write_text(json.dumps({"auth": "member", "primary": BETA}))
    done = primary.run(action, **inputs)
    assert done["ok"] is False and done["refused"] == "ownership", done


def test_settings_that_cannot_be_read_are_said_and_kept(primary: Primary) -> None:
    file = primary.gate / "node-settings.json"
    file.write_text("{")
    for action, inputs in (("fleet.nodes", {}), ("fleet.cap.set", {"node": BETA, "cap": 2})):
        done = primary.run(action, **inputs)
        assert done["ok"] is False and file.name in json.dumps(done), done
    assert file.read_text() == "{"


def test_the_contract_shows_the_gates_states_and_only_known_keys() -> None:
    rows = CONTRACT["answer"]["nodes"]
    assert {row["state"] for row in rows} >= set(CONTRACT["states"]) - {"unknown"}
    assert all(list(row) == list(CONTRACT["row"]) for row in rows)
    words = {value for name, value in vars(node_state).items() if name.isupper()}
    assert set(CONTRACT["states"]) - {"unknown", OLD_WAY_STATE} <= words
    actions = json.loads((ROOT / "ragon-rs/web/policy.json").read_text())["adminActions"]["actions"]
    for name, said in CONTRACT["actions"].items():
        assert actions[name]["risk"] == said["risk"]
        assert set(actions[name].get("inputs", {})) == set(said["inputs"])


def test_each_reason_a_state_can_have_has_a_sentence() -> None:
    words = {node_state.UNCHECKED, "loading", "unhealthy", "operator", "bench", "night", "gpu-lock"}
    words |= {node_verdict.VERSION, node_verdict.BUILD, node_verdict.MODEL}
    words |= {node_verdict.GENERATION, node_verdict.SPEED}
    words |= {node_states.CERTIFICATE_REFUSED, *node_states.VERIFY_REASONS.values()}
    words |= {node_states.OWN + state for state in (node_states.EXPIRED, node_states.MISSING)}
    words |= {node_report_error.UNREACHABLE, node_report_error.NOT_A_REPORT}
    words |= {
        NO_PRIMARY_ID,
        *node_states.GONE,
        node_failed_error.REFUSED,
        node_failed_error.NODE_ERROR,
    }
    assert words == set(REASONS), "Admin's own drain has its own mark on the page"
