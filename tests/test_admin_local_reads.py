from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.groups import AccountsGroups
from dreamference.admin.availability import READY, AdminAvailability, NodeFacts
from dreamference.admin.result_adapters import AdaptContext, AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.audit.admin_audit import AdminAudit


def _seed_home(monkeypatch, tmp_path: Path) -> str:
    home = tmp_path / "home"
    cfg = home / ".config" / "dreamference"
    state = home / ".local" / "state" / "dreamference"
    codex = home / ".ragon"
    cfg.mkdir(parents=True)
    state.mkdir(parents=True)
    codex.mkdir(parents=True)
    node_id = "11111111-1111-4111-8111-111111111111"
    (cfg / "node-id").write_text(node_id, encoding="utf-8")
    (cfg / "node-advertise.json").write_text(
        json.dumps({"name": "Primary", "auth": "primary"}),
        encoding="utf-8",
    )
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setenv("CODEX_HOME", str(codex))
    return node_id


def test_newly_wired_reads_are_ready_in_availability_inventory() -> None:
    inv = AdminAvailability.inventory(NodeFacts(platform="linux", has_source=True, airgapped=False))
    for action in (
        "audit.search",
        "audit.export",
        "logs",
        "node.user.usage",
        "node.list",
        "model.list",
        "storage.usage",
        "storage.clean",
        "alerts.list",
        "placement.show",
    ):
        assert inv["actions"][action]["state"] == READY, action
        assert inv["actions"][action]["handler"] is True, action
    for wired_write in ("alerts.set", "placement.set"):
        assert inv["actions"][wired_write]["state"] == READY, wired_write
        assert inv["actions"][wired_write]["handler"] is True, wired_write


def test_audit_search_and_export_roundtrip(monkeypatch, tmp_path: Path) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    audit = AdminAudit()
    audit.record(
        AdminAudit.Event(
            user="alice",
            user_id="u-alice",
            client="web",
            origin="lan",
            via="page",
            node=node_id,
            action="status",
            inputs={},
            risk="read",
            step_up=False,
            result="ok",
        )
    )
    audit.record(
        AdminAudit.Event(
            user="alice",
            user_id="u-alice",
            client="api",
            origin="lan",
            via="apiKey",
            key="ci-key",
            node=node_id,
            action="backup.now",
            inputs={"nodes": [node_id]},
            risk="change",
            step_up=False,
            result="refused",
            reason="busy",
        )
    )

    today = "2020-01-01"
    far = "2099-12-31"
    found = AdminRunner.run(
        {
            "action": "audit.search",
            "inputs": {"from": today, "to": far, "result": "any"},
        }
    )
    assert found["ok"] is True
    adapted = AdminResultAdapters.adapt(
        "AuditEvents",
        found,
        AdaptContext(node_id=node_id),
    )
    assert len(adapted["items"]) == 2
    assert adapted["items"][0]["action"] == "status"
    assert adapted["items"][1]["result"] == "refused"
    assert adapted["items"][1]["via"] == "key"

    filtered = AdminRunner.run(
        {
            "action": "audit.search",
            "inputs": {
                "who": "ci-key",
                "node": node_id,
                "from": today,
                "to": far,
                "result": "refused",
            },
        }
    )
    assert filtered["ok"] is True
    assert len(filtered["fields"]["items"]) == 1

    exported = AdminRunner.run(
        {
            "action": "audit.export",
            "inputs": {"from": today, "to": far},
        }
    )
    assert exported["ok"] is True
    ndjson_lines = [json.loads(line) for line in exported["fields"]["ndjson"].strip().splitlines()]
    assert len(ndjson_lines) == 2
    assert ndjson_lines[0]["what"] == "status"


def test_logs_storage_alerts_placement_nodes_and_choices(monkeypatch, tmp_path: Path) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    home = Path(tmp_path / "home")
    state = home / ".local" / "state" / "dreamference"
    (state / "vllm-8000.log").write_text(
        "boot line 1\nheader Authorization: Bearer sk-ragon-DUMMYTOKEN1234\n",
        encoding="utf-8",
    )

    codex_db = home / ".ragon" / "logs_2.sqlite"
    with sqlite3.connect(codex_db) as conn:
        conn.execute("CREATE TABLE logs (ts TEXT, msg TEXT)")
        conn.execute(
            "INSERT INTO logs VALUES ('t0', 'Authorization: Bearer sk-ragon-DUMMY9999"
            " prompt=private question')"
        )
        conn.execute(
            "INSERT INTO logs VALUES ('t1', 'span{server_name=docs_mcp}"
            " Authorization: Bearer sk-ragon-DUMMY1111 prompt=private question"
            " Service initialized as client')"
        )

    srv_logs = AdminRunner.run(
        {"action": "logs", "inputs": {"which": "server", "port": 8000, "lines": 10}}
    )
    assert srv_logs["ok"] is True
    log_schema = AdminResultAdapters.adapt("Log", srv_logs)
    srv_texts = [item["text"] for item in log_schema["items"]]
    assert srv_texts[0] == "boot line 1"
    assert "sk-ragon-DUMMYTOKEN1234" not in srv_texts[1]
    assert "Bearer" not in srv_texts[1]

    mcp_logs = AdminRunner.run({"action": "logs", "inputs": {"which": "mcp", "lines": 10}})
    assert mcp_logs["ok"] is True
    mcp_texts = [item["text"] for item in mcp_logs["fields"]["items"]]
    assert mcp_texts == ["docs_mcp: Service initialized as client"]
    joined_mcp = " ".join(mcp_texts)
    assert "sk-ragon-" not in joined_mcp
    assert "Bearer" not in joined_mcp
    assert "private question" not in joined_mcp

    usage = AdminRunner.run({"action": "storage.usage", "inputs": {"node": node_id}})
    assert usage["ok"] is True
    assert set(usage["fields"]["kinds"]) == {"models", "caches", "logs", "indexes", "sessions"}
    assert usage["fields"]["freeBytes"] <= usage["fields"]["totalBytes"]
    wrong = AdminRunner.run(
        {"action": "storage.usage", "inputs": {"node": "wrong"}},
        lists={"node.list": [node_id, "wrong"]},
    )
    assert wrong["ok"] is False and wrong["refused"] == "wrong_node"

    log_dir = state / "logs"
    log_dir.mkdir(parents=True)
    rotated = log_dir / "server.log.1"
    active = log_dir / "server.log"
    rotated.write_text("old", encoding="utf-8")
    active.write_text("live", encoding="utf-8")
    cleaned = AdminRunner.run(
        {"action": "storage.clean", "inputs": {"node": node_id, "kind": "rotatedLogs"}},
        platform="linux",
    )
    assert cleaned["ok"] is True
    assert not rotated.exists()
    assert active.exists()


def test_storage_clean_unused_images_checks_docker_exit_status(monkeypatch, tmp_path: Path) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)

    def _docker_fail(*_args, **_kwargs):
        return subprocess.CompletedProcess(["docker"], returncode=1, stdout="", stderr="denied")

    monkeypatch.setattr("dreamference.admin.local_reads.subprocess.run", _docker_fail)
    prune_failed = AdminRunner.run(
        {"action": "storage.clean", "inputs": {"node": node_id, "kind": "unusedImages"}},
        platform="linux",
    )
    assert prune_failed["ok"] is False
    assert prune_failed["refused"] == "command_failed"

    def _docker_missing(*_args, **_kwargs):
        raise FileNotFoundError("docker")

    monkeypatch.setattr("dreamference.admin.local_reads.subprocess.run", _docker_missing)
    prune_missing = AdminRunner.run(
        {"action": "storage.clean", "inputs": {"node": node_id, "kind": "unusedImages"}},
        platform="linux",
    )
    assert prune_missing["ok"] is False
    assert prune_missing["refused"] == "unavailable"

    def _docker_ok(*_args, **_kwargs):
        return subprocess.CompletedProcess(
            ["docker"], returncode=0, stdout="Total: 0B\n", stderr=""
        )

    monkeypatch.setattr("dreamference.admin.local_reads.subprocess.run", _docker_ok)
    prune_ok = AdminRunner.run(
        {"action": "storage.clean", "inputs": {"node": node_id, "kind": "unusedImages"}},
        platform="linux",
    )
    assert prune_ok["ok"] is True
    assert prune_ok["fields"]["changed"] is True


def test_alert_channels_keep_legacy_delivery_on_read_and_save(monkeypatch, tmp_path: Path) -> None:
    _seed_home(monkeypatch, tmp_path)
    path = tmp_path / "home/.local/state/dreamference/admin-alerts.json"
    path.write_text(
        json.dumps({"channels": {"disk-full": "dashboard"}, "disk-full": "dashboardAndPhone"}),
        encoding="utf-8",
    )
    request = {"action": "alerts.list", "inputs": {}}
    listed = AdminRunner.run(request, platform="linux")
    assert listed["fields"]["channels"]["disk-full"] == "dashboardAndPhone"

    saved = AdminRunner.run(
        {"action": "alerts.set", "inputs": {"nodeDown": "dashboardAndPhone"}}, platform="linux"
    )
    assert saved["ok"] is True
    assert "disk-full" not in json.loads(path.read_text(encoding="utf-8"))
    listed = AdminRunner.run(request, platform="linux")
    assert listed["fields"]["channels"]["disk-full"] == "dashboardAndPhone"
    assert listed["fields"]["channels"]["node-down"] == "dashboardAndPhone"


def test_alerts_placement_nodes_and_choices(monkeypatch, tmp_path: Path) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    state = Path(tmp_path / "home/.local/state/dreamference")
    set_alerts = AdminRunner.run(
        {
            "action": "alerts.set",
            "inputs": {
                "diskFull": "dashboardAndPhone",
                "quietFrom": "22:00",
                "quietTo": "07:00",
            },
        },
        platform="linux",
    )
    assert set_alerts["ok"] is True
    assert (state / "admin-alerts.json").is_file()

    listed_alerts = AdminRunner.run({"action": "alerts.list", "inputs": {}})
    assert listed_alerts["ok"] is True
    assert listed_alerts["fields"]["channels"]["disk-full"] == "dashboardAndPhone"
    assert listed_alerts["fields"]["quietFrom"] == "22:00"
    assert listed_alerts["fields"]["quietTo"] == "07:00"

    set_place = AdminRunner.run(
        {
            "action": "placement.set",
            "inputs": {"node": node_id, "accepts": False, "reservedUser": "alice"},
        },
        platform="linux",
    )
    assert set_place["ok"] is True
    gate = state / "model-gate"
    assert (gate / "node-settings.json").is_file()

    peer_id = "22222222-2222-4222-8222-222222222222"
    stored_place = {"node_id": node_id, "role": "primary", "capacity": 12}
    stored_place["peers"] = [{"node_id": peer_id, "capacity": 8}]
    (gate / "placement.json").write_text(json.dumps(stored_place), encoding="utf-8")
    shown_place = AdminRunner.run({"action": "placement.show", "inputs": {}})
    assert shown_place["ok"] is True
    by_id = {row["id"]: row for row in shown_place["fields"]["nodes"]}
    assert by_id[node_id]["accepts"] is False
    assert by_id[node_id]["reservedUser"] == "alice"
    assert by_id[node_id]["reservedGroup"] is None
    assert by_id[node_id]["reservedFor"] == {"kind": "user", "name": "alice"}
    assert by_id[peer_id]["accepts"] is True

    adv_path = Path(tmp_path / "home/.config/dreamference/node-advertise.json")
    adv_path.write_text(
        json.dumps(
            {"name": "Member", "auth": "member", "primary": "99999999-9999-4999-8999-999999999999"}
        ),
        encoding="utf-8",
    )
    member_place = AdminRunner.run({"action": "placement.show", "inputs": {}})
    assert member_place["ok"] is False and member_place["refused"] == "ownership"
    adv_path.write_text(json.dumps({"name": "Primary", "auth": "primary"}), encoding="utf-8")

    nodes = AdminRunner.run({"action": "node.list", "inputs": {}})
    assert nodes["ok"] is True
    adapted_nodes = AdminResultAdapters.adapt("Nodes", nodes)
    assert adapted_nodes["items"][0]["id"] == node_id
    assert adapted_nodes["items"][0]["role"] == "primary"

    choices = AdminRunner.run({"op": "choices", "list": "node.list"})
    assert choices["ok"] is True
    assert choices["fields"]["items"] == [{"id": node_id, "label": node_id}]


def test_node_user_usage_groups_by_user_group_and_day(monkeypatch, tmp_path: Path) -> None:
    _seed_home(monkeypatch, tmp_path)
    home = Path(tmp_path / "home")
    accounts_dir = home / ".local" / "share" / "dreamference" / "accounts"
    accounts_dir.mkdir(parents=True)
    store = AccountsStore(accounts_dir / "accounts.db")
    try:
        user = store.create_user("alice", "correct-horse-battery-staple")
        uid = user["user_id"]
        store.db.execute(
            "INSERT INTO usage (day, user_id, client_kind, requests, input_tokens, output_tokens)"
            " VALUES (?, ?, ?, 2, 100, 50), (?, ?, ?, 1, 200, 100)",
            ("2026-12-15", uid, "cli", "2026-12-16", uid, "web"),
        )
        store.db.commit()
    finally:
        store.db.close()
    groups = AccountsGroups(accounts_dir / "groups.json")
    groups.set_group("research", ["alice"], sessions=4, tokens_per_day=10000)
    actor = {"id": uid, "username": "alice"}

    unverified = AdminRunner.run(
        {
            "action": "node.user.usage",
            "inputs": {"from": "2026-12-01", "to": "2026-12-31", "by": "user"},
            "admin": {"id": "wrong", "username": "alice"},
        }
    )
    assert unverified["ok"] is False and unverified["refused"] == "ownership"

    by_user = AdminRunner.run(
        {
            "action": "node.user.usage",
            "inputs": {"from": "2026-12-01", "to": "2026-12-31", "by": "user"},
            "admin": actor,
        }
    )
    assert by_user["ok"] is True
    parsed = json.loads(by_user["summary"])
    assert parsed["rows"] == [
        {"key": "alice", "devices": 0, "sessions": 0, "tokens": 450, "keys": 0}
    ]

    by_group = AdminRunner.run(
        {
            "action": "node.user.usage",
            "inputs": {"from": "2026-12-01", "to": "2026-12-31", "by": "group"},
            "admin": actor,
        }
    )
    assert by_group["ok"] is True
    assert by_group["fields"]["rows"][0]["key"] == "research"
    assert by_group["fields"]["rows"][0]["tokens"] == 450

    by_day = AdminRunner.run(
        {
            "action": "node.user.usage",
            "inputs": {"from": "2026-12-01", "to": "2026-12-31", "by": "day"},
            "admin": actor,
        }
    )
    assert by_day["ok"] is True
    assert len(by_day["fields"]["rows"]) == 2


def test_mcp_log_is_read_from_a_codex_home_whose_path_holds_uri_characters(
    monkeypatch, tmp_path: Path
) -> None:
    _seed_home(monkeypatch, tmp_path)
    codex = tmp_path / "home" / "work #1 100%"
    codex.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex))
    with sqlite3.connect(codex / "logs_2.sqlite") as conn:
        conn.execute("CREATE TABLE logs (ts TEXT, msg TEXT)")
        conn.execute(
            "INSERT INTO logs VALUES ('t1', 'span{server_name=docs_mcp} Service initialized as client')"
        )
    answer = AdminRunner.run({"action": "logs", "inputs": {"which": "mcp", "lines": 10}})
    assert [item["text"] for item in answer["fields"]["items"]] == [
        "docs_mcp: Service initialized as client"
    ]


def test_one_rotated_log_that_cannot_be_removed_does_not_keep_the_others(
    monkeypatch, tmp_path: Path
) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    logs = tmp_path / "home" / ".local" / "state" / "dreamference" / "logs"
    logs.mkdir()
    names = [f"server.{n}.log.gz" for n in range(1, 6)]
    for name in names:
        (logs / name).write_bytes(b"x" * 10)
    real_unlink = Path.unlink
    stuck_name: list[str] = []

    def stuck(self: Path, *args, **kwargs):
        # The first file the clean-up reaches is the one that is in use, whatever the listing order.
        if not stuck_name:
            stuck_name.append(self.name)
        if self.name == stuck_name[0]:
            raise PermissionError("in use")
        return real_unlink(self, *args, **kwargs)

    monkeypatch.setattr(Path, "unlink", stuck)
    answer = AdminRunner.run(
        {"action": "storage.clean", "inputs": {"node": node_id, "kind": "rotatedLogs"}}
    )
    assert [p.name for p in logs.iterdir()] == stuck_name
    assert answer["fields"]["freedBytes"] == 40


def test_storage_clean_caches_does_not_claim_bytes_it_could_not_remove(
    monkeypatch, tmp_path: Path
) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    cache_tmp = Path.home() / ".cache" / "dreamference" / "tmp"
    cache_tmp.mkdir(parents=True)
    (cache_tmp / "kept.bin").write_bytes(b"x" * 1000)
    monkeypatch.setattr(
        "dreamference.admin.local_reads.shutil.rmtree", lambda *_a, **_k: None
    )  # the removal failed (the call ignores its errors)
    cleaned = AdminRunner.run(
        {"action": "storage.clean", "inputs": {"node": node_id, "kind": "caches"}},
        platform="linux",
    )
    assert (cache_tmp / "kept.bin").exists()
    assert cleaned["fields"]["freedBytes"] == 0


def test_disk_alert_keeps_detail_and_cleanup_on_threshold_crossing(monkeypatch, tmp_path: Path):
    node_id = _seed_home(monkeypatch, tmp_path)
    monkeypatch.setattr(
        "dreamference.admin.runner.shutil.disk_usage",
        lambda _: SimpleNamespace(total=100 * 10**9, free=4 * 10**9),
    )
    db = AdminRunner._monitor_db_path()
    db.parent.mkdir(parents=True)
    with sqlite3.connect(db) as conn:
        conn.execute(
            "CREATE TABLE samples(ts INTEGER, item TEXT, state TEXT, detail TEXT, vals TEXT)"
        )
        conn.execute(
            "INSERT INTO samples VALUES (?, ?, ?, ?, ?)",
            (
                int(time.time()),
                "disk:/fixture",
                "degraded",
                "4 GB free on the monitored volume",
                "{}",
            ),
        )

    result = AdminRunner.run({"action": "alerts.list", "inputs": {}}, platform="linux")
    assert result["ok"] is True
    alerts = result["fields"]["alerts"]
    disk = [alert for alert in alerts if alert["kind"] in {"low-disk", "disk-full"}]
    assert len(disk) == 1
    assert (disk[0]["kind"], disk[0]["node"], disk[0]["detail"], disk[0]["fixAction"]) == (
        "disk-full",
        node_id,
        "4 GB free on the monitored volume",
        "storage.clean",
    )


def _volumes(monkeypatch, readings: dict[str, object], apart: dict[str, object]) -> None:
    """Give named mount points their own capacity and device; every other path is on device 1."""
    real = os.stat
    home = str(Path.home())

    def stat(path, *args, **kwargs):
        named = str(path)
        if named != home and named not in ("/", "/System/Volumes/Data"):
            return real(path, *args, **kwargs)
        if named == "/System/Volumes/Data" and named not in apart:
            raise FileNotFoundError(named)
        device = apart.get(named, 1)
        if isinstance(device, OSError):
            raise device
        found = list(real(home if named != home else path, *args, **kwargs))
        found[2] = device
        return os.stat_result(found)

    def disk_usage(path):
        reading = readings.get(str(path), readings["home"])
        if isinstance(reading, OSError):
            raise reading
        return reading

    monkeypatch.setattr(os, "stat", stat)
    monkeypatch.setattr("dreamference.admin.runner.shutil.disk_usage", disk_usage)


def _volume(total_gb: float, free_gb: float) -> SimpleNamespace:
    return SimpleNamespace(total=int(total_gb * 10**9), free=int(free_gb * 10**9))


def test_storage_usage_reports_the_system_volume_the_overview_warns_about(
    monkeypatch, tmp_path: Path
) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    full, roomy = _volume(100, 4), _volume(2000, 900)
    readings = {"/": full, "home": roomy}
    apart = {"/": 2}
    _volumes(monkeypatch, readings, apart)
    request = {"action": "storage.usage", "inputs": {"node": node_id}}

    card = AdminRunner.run({"action": "dashboard.summary", "inputs": {}}, platform="linux")
    usage = AdminRunner.run(request, platform="linux")["fields"]

    disk = [one for one in card["fields"]["problems"] if one["kind"] == "disk-full"]
    assert [one.get("volume") for one in disk] == ["/"]
    assert usage["freeBytes"] == roomy.free
    assert (usage.get("systemFreeBytes"), usage.get("systemTotalBytes")) == (full.free, full.total)

    apart.clear()  # home is on the system volume: there is nothing more to show
    readings["home"] = full
    assert "systemFreeBytes" not in AdminRunner.run(request, platform="linux")["fields"]


def test_two_volumes_of_one_size_are_still_two_volumes(monkeypatch, tmp_path: Path) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    _volumes(monkeypatch, {"/": _volume(100, 9.99), "home": _volume(100, 10.01)}, {"/": 2})

    usage = AdminRunner.run(
        {"action": "storage.usage", "inputs": {"node": node_id}}, platform="linux"
    )["fields"]

    assert usage.get("systemFreeBytes") == 9_990_000_000


def test_a_system_volume_that_cannot_be_read_leaves_the_home_answer(
    monkeypatch, tmp_path: Path
) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    roomy = _volume(2000, 900)
    _volumes(monkeypatch, {"/": OSError("unreadable"), "home": roomy}, {"/": 2})

    answer = AdminRunner.run(
        {"action": "storage.usage", "inputs": {"node": node_id}}, platform="linux"
    )

    assert answer["fields"]["freeBytes"] == roomy.free
    assert "systemFreeBytes" not in answer["fields"]


def test_the_two_volumes_of_a_mac_disk_are_shown_once(monkeypatch, tmp_path: Path) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    shared = _volume(1000, 4)
    _volumes(monkeypatch, {"/": shared, "home": shared}, {"/": 2, "/System/Volumes/Data": 1})

    usage = AdminRunner.run(
        {"action": "storage.usage", "inputs": {"node": node_id}}, platform="darwin"
    )["fields"]

    assert "systemFreeBytes" not in usage


@pytest.mark.parametrize("system", ["linux", "darwin"])
def test_a_failed_probe_of_the_mac_data_volume_keeps_the_system_volume(
    monkeypatch, tmp_path: Path, system: str
) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    readings = {"/": _volume(100, 4), "home": _volume(2000, 900)}
    _volumes(monkeypatch, readings, {"/": 2, "/System/Volumes/Data": PermissionError("no access")})

    usage = AdminRunner.run(
        {"action": "storage.usage", "inputs": {"node": node_id}}, platform=system
    )["fields"]

    assert usage.get("systemFreeBytes") == 4 * 10**9


@pytest.mark.parametrize(
    ("system", "home_free", "shown"),
    [
        ("darwin", 40, True),  # the two volumes report different free space
        ("darwin", 4.01, False),  # less than the page's 0.1 GB apart: a write between two reads
        ("linux", 4, True),  # a folder of that name is no volume of a split system disk
    ],
)
def test_only_a_mac_volume_with_the_same_reading_hides_the_system_volume(
    monkeypatch, tmp_path: Path, system: str, home_free: float, shown: bool
) -> None:
    node_id = _seed_home(monkeypatch, tmp_path)
    readings = {"/": _volume(1000, 4), "home": _volume(1000, home_free)}
    _volumes(monkeypatch, readings, {"/": 2, "/System/Volumes/Data": 1})

    usage = AdminRunner.run(
        {"action": "storage.usage", "inputs": {"node": node_id}}, platform=system
    )["fields"]

    assert ("systemFreeBytes" in usage) is shown
