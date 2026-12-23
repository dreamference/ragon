"""Structured Report result functions for SWE-bench, adapter, Gmail and chat group reads (X15-3)."""

from __future__ import annotations

import subprocess
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.result_adapters import AdminResultAdapters
from dreamference.admin.runner import AdminRunner
from dreamference.chat.gmail_client import GmailClient
from dreamference.cli.adapter_command import AdapterCommand
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config import DreamferenceConfig
from dreamference.hardware.adapter_catalog import AdapterCatalog
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.adapter_verifier import AdapterVerifier
from dreamference.swe_bench.swe_bench_report import SweBenchReport


def _seed_home(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Path:
    home = tmp_path / "home"
    cfg = home / ".config" / "dreamference"
    cfg.mkdir(parents=True)
    (cfg / "node-id").write_text("11111111-1111-4111-8111-111111111111\n", encoding="utf-8")
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    return home


def test_swe_bench_report_returns_structured_counts_comparison_and_items(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    """1/7 `swe-bench.report`: structured run totals, comparison totals, and per-instance items."""
    _seed_home(monkeypatch, tmp_path)
    monkeypatch.setattr(AdminRunner, "source_answer", classmethod(lambda _cls, _act: None))

    def fake_summary(
        _cls: Any, store: Any, variant: str | None = None, details: bool = True
    ) -> dict[str, Any] | None:
        del details
        if store.name == "run-a":
            return {
                "manifest": {"instances": ["repo__pkg-1", "repo__pkg-2"]},
                "states": {"repo__pkg-1": {"status": "done"}, "repo__pkg-2": {"status": "done"}},
                "results": {"repo__pkg-1": {"resolved": True}, "repo__pkg-2": {"resolved": False}},
                "variant": variant,
                "validated": 2,
                "finished": 2,
                "graded": 2,
                "ungraded": 0,
                "resolved": 1,
            }
        if store.name == "run-base":
            return {
                "manifest": {"instances": ["repo__pkg-1", "repo__pkg-2"]},
                "states": {},
                "results": {"repo__pkg-1": {"resolved": False}, "repo__pkg-2": {"resolved": False}},
                "variant": variant,
                "validated": 2,
                "finished": 2,
                "graded": 2,
                "ungraded": 0,
                "resolved": 0,
            }
        return None

    monkeypatch.setattr(SweBenchReport, "summary", classmethod(fake_summary))

    out = AdminRunner.run(
        {
            "action": "swe-bench.report",
            "inputs": {"run": "run-a", "against": "run-base", "dropTestHunks": True},
        },
        platform="linux",
        airgapped=False,
        lists={"swe-bench.runs": ["run-a", "run-base"]},
    )
    assert out["ok"] is True
    assert out["log"] == []
    assert out["fields"]["resolved"] == 1
    assert out["fields"]["against"]["resolved"] == 0
    adapted = AdminResultAdapters.adapt(
        "Report", out, AdminResultAdapters.Context(action="swe-bench.report")
    )
    assert [row["id"] for row in adapted["items"]] == ["repo__pkg-1", "repo__pkg-2"]


def test_adapter_list_returns_installed_and_available_items(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """2/7 `adapter.list`: structured installed/available LoRA rows while CLI text stays intact."""
    _seed_home(monkeypatch, tmp_path)
    monkeypatch.setattr(
        AdapterVerifier,
        "served_base",
        classmethod(
            lambda _cls, *_a: {
                "key": "qwen3-8b",
                "source": "configured",
                "repo": "Qwen/Qwen3-8B",
                "revision": "rev1",
            }
        ),
    )
    monkeypatch.setattr(
        AdapterStore,
        "entries",
        classmethod(
            lambda _cls: {
                "rust-pro": {
                    "name": "rust-pro",
                    "version": "1.0.0",
                    "display_name": "Rust Pro",
                    "repo": "dreamference/rust-pro",
                    "commit": "abcdef123456",
                    "rank": 16,
                    "trust": "dreamference",
                    "base_repo": "Qwen/Qwen3-8B",
                    "base_revision": "rev1",
                }
            }
        ),
    )
    monkeypatch.setattr(
        AdapterCatalog,
        "available",
        classmethod(
            lambda _cls: [
                {
                    "name": "rust-pro",
                    "version": "1.0.0",
                    "display_name": "Rust Pro",
                    "base_alias": "qwen3-8b",
                }
            ]
        ),
    )

    out = AdminRunner.run(
        {"action": "adapter.list", "inputs": {"available": True}},
        platform="linux",
        airgapped=False,
    )
    assert out["ok"] is True
    assert out["log"] == []
    assert out["fields"]["installed"][0]["base_matches"] is True
    adapted = AdminResultAdapters.adapt(
        "Report", out, AdminResultAdapters.Context(action="adapter.list")
    )
    assert [item["id"] for item in adapted["items"]] == ["rust-pro", "available:rust-pro"]

    parser = DreamferenceCLIController.build_parser()
    assert AdapterCommand.run(parser.parse_args(["adapter", "list"]), DreamferenceConfig()) == 0
    assert "Served base:" in capsys.readouterr().out


def test_gmail_status_returns_structured_account_items(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """3/7 `gmail.status`: structured connected Gmail mailbox accounts; CLI text unchanged."""
    monkeypatch.setattr(
        GmailClient,
        "status",
        classmethod(lambda _cls: {"connected": True, "email": "ops@example.invalid"}),
    )
    st = AdminRunner.run(
        {"action": "gmail.status", "inputs": {}}, platform="linux", airgapped=False
    )
    assert st["ok"] is True
    assert st["log"] == []
    assert st["fields"]["connected"] is True
    adapted = AdminResultAdapters.adapt(
        "Report", st, AdminResultAdapters.Context(action="gmail.status")
    )
    assert adapted["items"][0]["id"] == "ops@example.invalid"

    parser = DreamferenceCLIController.build_parser()
    assert DreamferenceCLIController.handle_gmail(parser.parse_args(["gmail", "status"])) == 0
    assert "connected: ops@example.invalid" in capsys.readouterr().out


def test_gmail_search_returns_structured_message_items(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """4/7 `gmail.search`: structured matching messages; CLI `gmail search` text unchanged."""
    monkeypatch.setattr(
        GmailClient,
        "search",
        classmethod(
            lambda _cls, query, limit=10: {
                "messages": [
                    {
                        "id": "msg-101",
                        "subject": f"Match for {query}",
                        "from": "sender@example.invalid",
                        "date": "2026-12-17",
                        "snippet": f"top {limit}",
                        "account": "ops@example.invalid",
                    }
                ]
            }
        ),
    )
    srch = AdminRunner.run(
        {"action": "gmail.search", "inputs": {"query": "invoice", "n": 5}},
        platform="linux",
        airgapped=False,
    )
    assert srch["ok"] is True
    assert srch["log"] == []
    assert srch["fields"]["items"][0]["subject"] == "Match for invoice"
    adapted = AdminResultAdapters.adapt(
        "Report", srch, AdminResultAdapters.Context(action="gmail.search")
    )
    assert adapted["items"][0]["id"] == "msg-101"

    parser = DreamferenceCLIController.build_parser()
    assert (
        DreamferenceCLIController.handle_gmail(parser.parse_args(["gmail", "search", "invoice"]))
        == 0
    )
    assert "Match for invoice" in capsys.readouterr().out


def test_gmail_read_returns_structured_headers_and_bounded_body(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """5/7 `gmail.read`: structured headers and bounded untrusted body; CLI framing unchanged."""
    monkeypatch.setattr(
        GmailClient,
        "read",
        classmethod(
            lambda _cls, mid: {
                "id": mid,
                "from": "sender@example.invalid",
                "to": "ops@example.invalid",
                "date": "2026-12-17",
                "subject": "Quarterly invoice",
                "body": "x" * 250,
            }
        ),
    )
    rd = AdminRunner.run(
        {"action": "gmail.read", "inputs": {"id": "msg-101", "maxChars": 120}},
        platform="linux",
        airgapped=False,
    )
    assert rd["ok"] is True
    assert rd["log"] == []
    assert rd["fields"]["truncated"] is True
    assert len(rd["fields"]["body"]) == 120
    adapted = AdminResultAdapters.adapt(
        "Report", rd, AdminResultAdapters.Context(action="gmail.read")
    )
    assert adapted["items"][0]["id"] == "msg-101"

    parser = DreamferenceCLIController.build_parser()
    assert (
        DreamferenceCLIController.handle_gmail(parser.parse_args(["gmail", "read", "msg-101"])) == 0
    )
    assert "BEGIN EMAIL (untrusted)" in capsys.readouterr().out


def test_chat_group_list_populates_structured_group_items(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """6/7 `chat.group.list`: parses chat CLI group lines into `fields.items`."""
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda _self: True)

    def fake_run(_argv: list[str], **options: Any) -> SimpleNamespace:
        options["stdout"].write(b"telegram:-100 Engineering Room\ntelegram:-200 Ops\n")
        return SimpleNamespace(returncode=0)

    monkeypatch.setattr(subprocess, "run", fake_run)
    groups_out = AdminRunner.run(
        {
            "action": "chat.group.list",
            "inputs": {"messenger": "telegram"},
            "admin": {"id": "owner", "username": "owner"},
        },
        platform="linux",
        airgapped=False,
    )
    assert groups_out["ok"] is True
    assert groups_out["fields"]["items"] == [
        {
            "id": "telegram:-100",
            "group": "telegram:-100",
            "messenger": "telegram",
            "name": "Engineering Room",
        },
        {
            "id": "telegram:-200",
            "group": "telegram:-200",
            "messenger": "telegram",
            "name": "Ops",
        },
    ]
    adapted = AdminResultAdapters.adapt(
        "Report", groups_out, AdminResultAdapters.Context(action="chat.group.list")
    )
    assert [row["id"] for row in adapted["items"]] == ["telegram:-100", "telegram:-200"]


def test_chat_group_member_list_populates_structured_member_items(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """7/7 `chat.group.member-list`: parses chat CLI member lines into `fields.items`."""
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda _self: True)

    def fake_run(_argv: list[str], **options: Any) -> SimpleNamespace:
        options["stdout"].write(b"user-42\nuser-99\n")
        return SimpleNamespace(returncode=0)

    monkeypatch.setattr(subprocess, "run", fake_run)
    members_out = AdminRunner.run(
        {
            "action": "chat.group.member-list",
            "inputs": {"messenger": "telegram", "group": "telegram:-100"},
            "admin": {"id": "owner", "username": "owner"},
        },
        platform="linux",
        airgapped=False,
    )
    assert members_out["ok"] is True
    assert members_out["fields"]["items"] == [
        {
            "id": "user-42",
            "user": "user-42",
            "group": "telegram:-100",
            "messenger": "telegram",
        },
        {
            "id": "user-99",
            "user": "user-99",
            "group": "telegram:-100",
            "messenger": "telegram",
        },
    ]
    adapted = AdminResultAdapters.adapt(
        "Report", members_out, AdminResultAdapters.Context(action="chat.group.member-list")
    )
    assert [row["id"] for row in adapted["items"]] == ["user-42", "user-99"]
