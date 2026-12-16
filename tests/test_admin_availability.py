from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest

from dreamference.admin import catalogue
from dreamference.admin.availability import (
    AIRGAPPED,
    LIFECYCLE,
    MANUAL,
    NO_RUNNER,
    NO_SOURCE,
    NOT_WIRED,
    PAGE_ACTIONS,
    PLATFORM,
    READY,
    STATE_PLANNED,
    STATE_SECRET_OUTPUT,
    STATES,
    TICKET,
    AdminAvailability,
    NodeFacts,
)
from dreamference.admin.result_adapters import (
    AdaptContext,
    AdminAdapterError,
    AdminResultAdapters,
)
from dreamference.admin.runner import AdminRunner


def test_inventory_covers_every_catalogue_action_across_install_modes() -> None:
    actions = catalogue.load_catalogue()["actions"]
    assert set(actions) >= PAGE_ACTIONS

    source_inv = AdminAvailability.inventory(
        NodeFacts(platform="linux", has_source=True, airgapped=False)
    )
    release_inv = AdminAvailability.inventory(
        NodeFacts(platform="linux", has_source=False, airgapped=False)
    )
    airgap_inv = AdminAvailability.inventory(
        NodeFacts(platform="linux", has_source=True, airgapped=True)
    )
    darwin_inv = AdminAvailability.inventory(
        NodeFacts(platform="darwin", has_source=False, airgapped=False)
    )
    no_runner_inv = AdminAvailability.inventory(
        NodeFacts(platform="win32", has_source=False, airgapped=False, runner=False)
    )

    assert set(source_inv["actions"]) == set(actions)
    assert sum(source_inv["counts"].values()) == len(actions)
    assert set(source_inv["counts"]) <= set(STATES)

    assert source_inv["actions"]["node.provision"]["state"] == MANUAL
    assert source_inv["actions"]["node.balancer.status"]["state"] == STATE_PLANNED
    assert source_inv["actions"]["cert.renew"]["state"] == LIFECYCLE
    assert source_inv["actions"]["node.join-code"]["state"] == STATE_SECRET_OUTPUT
    assert source_inv["actions"]["server.start"]["state"] == TICKET
    assert source_inv["actions"]["status"]["state"] == READY

    assert source_inv["actions"]["swe-bench.status"]["state"] == READY
    assert release_inv["actions"]["swe-bench.status"]["state"] == NO_SOURCE
    assert release_inv["actions"]["desktop.build"]["state"] == NO_SOURCE

    assert airgap_inv["actions"]["model.download"]["state"] == AIRGAPPED
    assert airgap_inv["actions"]["model.download"]["nextAction"] == "airgap.set"

    assert darwin_inv["actions"]["server.stop"]["state"] == PLATFORM
    assert no_runner_inv["counts"] == {NO_RUNNER: len(actions)}


def test_cli_missing_inputs_and_warm_read_eligibility() -> None:
    facts = NodeFacts(platform="linux", has_source=True, airgapped=False)
    logs_row = AdminAvailability.row("logs", facts)
    assert logs_row["cli"] is True
    assert "lines" in logs_row["cliMissingInputs"] or logs_row["handler"] is True

    assert AdminAvailability.is_warm_read("status") is True
    assert AdminAvailability.is_warm_read("dashboard.summary") is True
    assert AdminAvailability.is_warm_read("host.root-helper.install") is True

    assert AdminAvailability.is_warm_read("diag.bundle") is False
    assert AdminAvailability.is_warm_read("audit.egress") is False
    assert AdminAvailability.is_warm_read("node.fetch") is False
    assert AdminAvailability.is_warm_read("fleet.run") is False
    assert AdminAvailability.is_warm_read("main-model.inspect") is False
    assert AdminAvailability.is_warm_read("airgap.set") is False
    assert AdminAvailability.is_warm_read("node.user.remove") is False


def test_runner_availability_op_and_capabilities_projection() -> None:
    answer = AdminRunner.run(
        {"op": "availability", "hasSource": False},
        platform="linux",
        airgapped=True,
    )
    assert answer["ok"] is True
    assert answer["fields"]["platform"] == "linux"
    assert answer["fields"]["hasSource"] is False
    assert answer["fields"]["airgapped"] is True

    caps = AdminResultAdapters.adapt(
        "Capabilities",
        answer,
        AdaptContext(page_size=20),
    )
    assert len(caps["items"]) == 20
    assert caps["nextPageToken"] == "offset:20"
    assert set(caps["limits"]) == {"sessions", "tokensPerDay"}
    first = caps["items"][0]
    assert set(first) >= {
        "id",
        "risk",
        "available",
        "reason",
        "reasonCode",
        "nextAction",
        "minScope",
    }

    bad = AdminRunner.run({"op": "availability", "hasSource": "nope"})
    assert bad["ok"] is False
    assert bad["refused"] == "request"


def test_result_adapters_cover_typed_resource_schemas() -> None:
    ctx = AdaptContext(action="status", node_id="node-a", node_name="Primary")

    outcome = AdminResultAdapters.adapt(
        "Outcome",
        {
            "ok": True,
            "summary": "Saved.",
            "fields": {"restartRequired": True},
            "once": {"token": "one-shot"},
        },
        ctx,
    )
    assert outcome == {
        "summary": "Saved.",
        "changed": True,
        "restartRequired": True,
        "once": {"token": "one-shot"},
    }

    report = AdminResultAdapters.adapt(
        "Report",
        {"ok": True, "summary": "2 lines", "fields": {}, "log": ["alpha", "beta"]},
        ctx,
    )
    assert report["summary"] == "2 lines"
    assert len(report["items"]) == 2
    assert report["nextPageToken"] is None

    server = AdminResultAdapters.adapt(
        "Server",
        {
            "ok": True,
            "fields": {
                "port": 8000,
                "sessions": 3,
                "tokens_per_sec": 42.5,
                "mem_available_bytes": 1024,
                "kv_pages_free": 10,
                "kv_pages_total": 20,
                "queue": 1,
                "health": "ok",
            },
        },
        ctx,
    )
    assert server["online"] is True
    assert server["port"] == 8000
    assert server["tokensPerSecond"] == 42.5
    assert server["freePages"] == 10

    accounts_env = {
        "ok": True,
        "fields": {
            "users": [
                {
                    "username": "alice",
                    "role": "admin",
                    "created": "2026-12-01T00:00:00Z",
                    "lastUse": None,
                    "group": "ops",
                    "limits": {"sessions": 4},
                    "effectiveLimits": {"sessions": 4, "tokensPerDay": 1000},
                    "sessions": [{"id": "s1", "device": "desk"}],
                    "devices": ["desk"],
                    "channels": [{"id": "c1", "channel": "signal"}],
                }
            ],
            "removed": [
                {
                    "name": "bob",
                    "removed": "2026-12-02T00:00:00Z",
                    "keptUntil": "2026-12-09T00:00:00Z",
                    "hasChat": True,
                }
            ],
            "regularKeys": [
                {
                    "keyRef": "k1",
                    "name": "cli",
                    "username": "alice",
                    "status": "active",
                }
            ],
            "fleetLimits": {"sessions": 16, "tokensPerDay": 50000},
        },
    }
    accounts = AdminResultAdapters.adapt("Accounts", accounts_env, ctx)
    assert accounts["items"][0]["username"] == "alice"
    assert accounts["items"][0]["groups"] == ["ops"]
    removed = AdminResultAdapters.adapt("RemovedAccounts", accounts_env, ctx)
    assert removed["items"][0]["name"] == "bob"
    keys = AdminResultAdapters.adapt("Keys", accounts_env, ctx)
    assert keys["items"][0]["id"] == "k1"
    assert keys["items"][0]["revocable"] is True
    limits = AdminResultAdapters.adapt("Limits", accounts_env, ctx)
    assert limits == {"sessions": 16, "tokensPerDay": 50000}

    bstatus_env = {
        "ok": True,
        "summary": "Last backup ok",
        "fields": {
            "destination": "/mnt/backups",
            "schedule": {"every": "daily", "at": "02:00"},
            "timezone": "UTC",
            "next": "2026-12-17T02:00:00Z",
            "fingerprint": "SHA256:abc",
            "last": {"file": "b1.tar.age", "createdAt": "2026-12-16T02:00:00Z", "ok": True},
            "backups": [{"file": "b1.tar.age", "createdAt": "2026-12-16T02:00:00Z"}],
        },
    }
    bstatus = AdminResultAdapters.adapt("BackupStatus", bstatus_env, ctx)
    assert bstatus["every"] == "daily"
    assert len(bstatus["archives"]) == 1
    backups = AdminResultAdapters.adapt("Backups", bstatus_env, ctx)
    assert backups["items"][0]["id"] == "b1.tar.age"

    card = AdminResultAdapters.adapt(
        "Card",
        {
            "ok": True,
            "fields": {
                "nodeId": "node-a",
                "up": True,
                "version": "0.9.11",
                "platform": "linux",
                "hasSource": True,
                "airgapped": False,
                "model": "qwen",
                "memory": {"usedGb": 12.0},
                "disk": {"freeGb": 100},
                "bridges": {"signal": True},
                "gpu": {"inUse": False},
                "tags": ["gpu"],
                "problems": [],
            },
        },
        ctx,
    )
    assert card["node"]["id"] == "node-a"
    assert card["health"] == "ok"

    schema_cases: list[tuple[str, dict[str, Any]]] = [
        ("Log", {"fields": {"events": ["started"]}}),
        ("Nodes", {"fields": {"nodes": [{"id": "n1", "name": "N1", "state": "online"}]}}),
        ("Invites", {"fields": {"invites": [{"id": "inv1", "role": "user", "expires": "1h"}]}}),
        ("Groups", {"fields": {"groups": [{"name": "eng", "members": ["alice"]}]}}),
        ("Certificates", {"fields": {"certificates": [{"service": "web", "state": "valid"}]}}),
        ("Choices", {"fields": {"items": ["a", {"id": "b", "label": "B"}]}}),
        ("HostCheck", {"fields": {"checks": [{"id": "c1", "state": "ok"}], "rootHelper": {}}}),
        ("RootHelper", {"fields": {"installed": True, "working": True, "verbs": ["v1"]}}),
        ("ManualStep", {"fields": {"command": "sudo ragon-admin", "reason": "root"}}),
        ("Forge", {"fields": {"role": "record", "enabled": True, "running": True}}),
        ("Storage", {"fields": {"usage": {"repos": 10}, "budgetGb": 5}}),
        ("AirGap", {"fields": {"level": "on", "configured": "on", "tier": "user", "items": []}}),
        ("Sidecar", {"fields": {"id": "voice", "state": "running", "enabled": True}}),
        ("Metrics", {"fields": {"series": {"cpu": [{"t": "2026-12-16T00:00:00Z", "v": 12}]}}}),
        ("Alerts", {"fields": {"items": [{"id": "a1", "kind": "disk-full", "message": "low"}]}}),
        ("AuditEvents", {"fields": {"events": [{"when": "t0", "who": "a", "action": "status"}]}}),
        ("Switches", {"fields": {"switches": [{"name": "s1", "on": False, "effect": "e"}]}}),
        ("Energy", {"fields": {"quiet_hours": {"from": "22:00", "to": "06:00"}}}),
    ]
    for schema, env in schema_cases:
        adapted = AdminResultAdapters.adapt(schema, env, ctx)
        assert isinstance(adapted, dict), schema
    assert NOT_WIRED in STATES


def test_paginate_rejects_bad_cursor_and_bounds() -> None:
    items = [{"id": str(i)} for i in range(5)]
    p1 = AdminResultAdapters.paginate(items, page_size=2)
    assert len(p1["items"]) == 2
    assert p1["nextPageToken"] == "offset:2"
    p2 = AdminResultAdapters.paginate(items, page_size=2, page_token=p1["nextPageToken"])
    assert [x["id"] for x in p2["items"]] == ["2", "3"]

    with pytest.raises(ValueError):
        AdminResultAdapters.paginate(items, page_size=0)
    with pytest.raises(ValueError):
        AdminResultAdapters.paginate(items, page_size=201)
    with pytest.raises(ValueError):
        AdminResultAdapters.paginate(items, page_token="bad")
    with pytest.raises(ValueError):
        AdminResultAdapters.paginate(items, page_token="offset:99")


def test_adapters_reject_failed_refused_unwired_and_unavailable_envelopes() -> None:
    ctx = AdaptContext(node_id="node-a", node_name="Primary")

    # 1. Failed / refused / greyed envelopes raise AdminAdapterError instead of empty collections.
    for schema in ("Nodes", "Keys", "Accounts", "Alerts", "AuditEvents", "Outcome", "Report"):
        with pytest.raises(AdminAdapterError) as exc_info:
            AdminResultAdapters.adapt(
                schema,
                {"ok": False, "summary": "Refused by policy", "refused": "airgap", "fields": {}},
                ctx,
            )
        assert exc_info.value.code == "airgap"
        assert exc_info.value.status == 403

    with pytest.raises(AdminAdapterError) as grey_exc:
        AdminResultAdapters.adapt(
            "Outcome",
            {"ok": False, "greyed": True, "reason": "Platform unsupported", "fields": {}},
            ctx,
        )
    assert grey_exc.value.status == 503
    assert grey_exc.value.greyed is True

    # 2. Unwired reads returning ok=True with empty fields:{} fail closed (503 not_wired).
    for unwired_schema in ("Nodes", "Log", "Keys", "Alerts", "AuditEvents", "Storage"):
        with pytest.raises(AdminAdapterError) as unwired_exc:
            AdminResultAdapters.adapt(
                unwired_schema,
                {"ok": True, "summary": "Done.", "fields": {}, "log": ["printed text"]},
                ctx,
            )
        assert unwired_exc.value.code == "not_wired"
        assert unwired_exc.value.status == 503

    # Real AdminRunner unwired action on this base (node.list has no handler before local_reads).
    node_list_env = AdminRunner.run({"action": "node.list", "inputs": {}})
    if not node_list_env.get("fields"):
        with pytest.raises(AdminAdapterError) as nl_exc:
            AdminResultAdapters.adapt("Nodes", node_list_env, ctx)
        assert nl_exc.value.status in (400, 403, 503)

    # 5. Certificates with certificatesUnavailable=True fails closed with 503.
    with pytest.raises(AdminAdapterError) as cert_exc:
        AdminResultAdapters.adapt(
            "Certificates",
            {
                "ok": True,
                "summary": "Certificate inventory is unavailable for this node.",
                "fields": {
                    "certificatesUnavailable": True,
                    "certificatesReason": "not_configured",
                    "certificates": [],
                },
            },
            ctx,
        )
    assert cert_exc.value.code == "certificates_unavailable"
    assert cert_exc.value.status == 503

    with pytest.raises(AdminAdapterError) as keys_exc:
        AdminResultAdapters.adapt(
            "Keys",
            {
                "ok": True,
                "summary": "API key inventory is unavailable for this node.",
                "fields": {
                    "regularKeysUnavailable": True,
                    "regularKeys": [],
                    "certificates": [],
                },
            },
            ctx,
        )
    assert keys_exc.value.code == "keys_unavailable"
    assert keys_exc.value.status == 503


def test_adapters_project_real_root_helper_and_backup_results(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    from datetime import UTC, datetime

    from dreamference.admin.backups import AdminBackups
    from dreamference.vllm_server.host_safety_setup import HostSafetySetup

    ctx = AdaptContext(node_id="node-a", node_name="Primary")

    # 3. Root helper reads `works` from HostSafetySetup.root_helper_summary() via AdminRunner.
    monkeypatch.setattr(
        HostSafetySetup,
        "root_helper_summary",
        classmethod(
            lambda _cls: {
                "installed": True,
                "works": True,
                "verbs": ["firewall", "service"],
            }
        ),
    )
    helper_env = AdminRunner.host_root_helper_status({})
    helper_adapted = AdminResultAdapters.adapt("RootHelper", helper_env, ctx)
    assert helper_adapted["installed"] is True
    assert helper_adapted["working"] is True
    assert helper_adapted["verbs"] == ["firewall", "service"]

    # 4. Real AdminBackups failed `last` record projects state="failed", verified=False.
    backups = AdminBackups(home=tmp_path, clock=lambda: datetime(2026, 12, 16, 11, 0, tzinfo=UTC))
    backups._record(False, "Destination disk full")
    failed_status_env = {"ok": True, **backups.status()}
    projected_failed = AdminResultAdapters.adapt("BackupStatus", failed_status_env, ctx)
    assert projected_failed["last"] is not None
    assert projected_failed["last"]["state"] == "failed"
    assert projected_failed["last"]["verified"] is False
    assert projected_failed["lastOutcome"] == {
        "summary": "Destination disk full",
        "changed": False,
    }

    verified_archive = AdminResultAdapters.adapt(
        "Backups",
        {
            "ok": True,
            "fields": {
                "backups": [
                    {
                        "file": "ragon-backup-20261216T020000Z.age",
                        "createdAt": "2026-12-16T02:00:00Z",
                        "verified": True,
                    }
                ]
            },
        },
        ctx,
    )
    assert verified_archive["items"][0] == {
        "id": "ragon-backup-20261216T020000Z.age",
        "createdAt": "2026-12-16T02:00:00Z",
        "state": "ok",
        "verified": True,
        "needsPassphrase": False,
    }


def test_min_scope_rules_and_python_runner_platforms() -> None:
    # 6. Conditional danger rules keep base min_scope="operate" matching admin-rest.json.
    cat_actions = catalogue.load_catalogue()["actions"]
    for act in ("node.power-cycle", "swe-bench.clean", "fleet.export"):
        assert AdminAvailability.min_scope(cat_actions[act]) == "operate"

    # 7. Installed ragon-admin runner covers Linux, macOS, and Windows; long jobs report PLATFORM on non-Linux.
    for plat in ("linux", "darwin", "win32"):
        assert AdminAvailability.has_python_runner(plat) is True
    for non_linux in ("darwin", "win32"):
        nl_inv = AdminAvailability.inventory(
            NodeFacts(platform=non_linux, has_source=False, airgapped=False)
        )
        assert nl_inv["actions"]["labs.list"]["state"] == READY
        assert nl_inv["actions"]["backup.status"]["state"] == READY
        assert nl_inv["actions"]["model.download"]["state"] == PLATFORM
        assert "jobs" in nl_inv["actions"]["model.download"]["reason"]
