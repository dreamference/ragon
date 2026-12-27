"""Unit tests for X14 batch 2 Admin handlers (`chat.*` and `chat.repos.full-access`)."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import types
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.availability import READY, AdminAvailability
from dreamference.admin.chat_actions import AdminChatActions, DiscordPayload
from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.config import file_lock
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager

BATCH2_ACTIONS = (
    "chat.status",
    "chat.start",
    "chat.stop",
    "chat.telegram.setup",
    "chat.telegram.off",
    "chat.telegram.users",
    "chat.telegram.remove",
    "chat.discord.setup",
    "chat.discord.off",
    "chat.repos.full-access",
)


def _run(action: str, inputs: dict[str, Any]) -> dict[str, Any]:
    return AdminRunner.run({"action": action, "inputs": inputs}, platform="linux", airgapped=False)


@pytest.fixture
def chat_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Isolated HOME and CODEX_HOME for hermetic chat bridge tests."""
    home = tmp_path / "home"
    codex = home / ".ragon"
    codex.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setenv("CODEX_HOME", str(codex))
    if not hasattr(os, "fchmod"):
        monkeypatch.setattr(os, "fchmod", lambda _fd, _mode: None, raising=False)
    monkeypatch.delenv("RAGON_NODE_DIR", raising=False)
    monkeypatch.setattr(AdminChatActions, "TELEGRAM_GET_ME", None)
    monkeypatch.setattr(AdminChatActions, "DISCORD_REQUEST", None)
    monkeypatch.setattr(AdminChatActions, "UNIT_ACTIVE", lambda: False)
    return home


def test_batch2_actions_are_wired_in_availability(chat_home: Path) -> None:
    del chat_home
    inv = AdminAvailability.inventory(
        AdminAvailability.NodeFacts(platform="linux", has_source=True, airgapped=False)
    )["actions"]
    for action_id in BATCH2_ACTIONS:
        assert inv[action_id]["state"] == READY, action_id
        assert inv[action_id]["handler"] is True


def test_chat_telegram_setup_users_remove_and_off(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "telegram.json").write_text(json.dumps({"consented": 1, "users": [101, 202]}))
    (cdir / "pairing").mkdir()
    (cdir / "pairing" / "code1").write_text("pending")

    secret_token = "123456:ABCDEF-test-token"
    monkeypatch.setattr(
        AdminChatActions,
        "TELEGRAM_GET_ME",
        lambda root, tok: {
            "id": 99,
            "username": "ragon_test_bot",
            "root": root,
            "ok_tok": tok == secret_token,
        },
    )

    bad = _run("chat.telegram.setup", {"botToken": "not-a-token"})
    assert bad["ok"] is False

    setup_res = _run("chat.telegram.setup", {"botToken": secret_token})
    assert setup_res["ok"] is True
    assert setup_res["fields"]["username"] == "ragon_test_bot"
    assert secret_token not in json.dumps(setup_res)
    assert (cdir / "secrets" / "telegram-bot-token").read_text().strip() == secret_token
    saved_meta = json.loads((cdir / "telegram.json").read_text())
    assert "token" not in saved_meta
    assert saved_meta["users"] == [101, 202]

    # The readers outside the sidecar find the token where setup put it (audit row 25).
    from dreamference.audit.egress_audit import EgressAudit

    assert EgressAudit.telegram_configured() is True
    # What the dashboard's bridge lights and the egress audit's declared exceptions say once the
    # unit runs: Telegram is on, though telegram.json holds no token.
    import shutil

    from dreamference.audit.egress_audit import CHAT_UNIT

    # This is the systemd branch of the readers: pin it whatever platform the suite runs on.
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(shutil, "which", lambda name, *a, **k: "/usr/bin/" + name)
    monkeypatch.setattr(EgressAudit, "_unit_enabled", lambda unit, user=False: unit == CHAT_UNIT)
    monkeypatch.setattr(EgressAudit, "_signal_instances", list)
    with monkeypatch.context() as linux:
        linux.setattr(sys, "platform", "linux")
        assert AdminRunner._read_bridges()["telegram"] is True
        summary = _run("dashboard.summary", {})
        assert summary["fields"]["bridges"]["telegram"] is True and secret_token not in json.dumps(
            summary
        )
    declared = EgressAudit.declared_exceptions()
    assert any("Telegram bridge enabled" in line for line in declared) and all(
        secret_token not in line for line in declared
    )
    assert AdminLocalReads.choices("chat.telegram.users") == ["101", "202"]
    users_res = _run("chat.telegram.users", {})
    assert users_res["ok"] is True
    assert [row["id"] for row in users_res["fields"]["items"]] == ["101", "202"]

    rm_res = _run("chat.telegram.remove", {"id": "101"})
    assert rm_res["ok"] is True
    assert AdminLocalReads.choices("chat.telegram.users") == ["202"]

    off_res = _run("chat.telegram.off", {})
    assert off_res["ok"] is True
    assert not (cdir / "secrets" / "telegram-bot-token").exists()
    assert not (cdir / "telegram.json").exists()
    assert not (cdir / "pairing").exists()
    assert EgressAudit.telegram_configured() is False
    assert AdminRunner._read_bridges()["telegram"] is False
    assert _run("dashboard.summary", {})["fields"]["bridges"]["telegram"] is False
    assert not any("Telegram bridge enabled" in line for line in EgressAudit.declared_exceptions())


def test_chat_discord_setup_refuses_bad_portal_settings_and_turns_off(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cdir = chat_home / ".ragon" / "chat"
    calls: list[str] = []
    discord_tok = "MTIzNDU2Nzg5MDEyMzQ1Njc4.GhIjKl.MnOpQrStUvWxYz123456"

    def fake_discord(
        _root: str, _tok: str, endpoint: str, _body: DiscordPayload | None
    ) -> DiscordPayload:
        calls.append(endpoint)
        if endpoint == "GET /users/@me":
            return {"username": "ragon_dc"}
        if endpoint == "GET /applications/@me":
            return {"id": "987654321098765432", "bot_public": True}
        return []

    monkeypatch.setattr(AdminChatActions, "DISCORD_REQUEST", fake_discord)
    ok_res = _run("chat.discord.setup", {"botToken": discord_tok})
    assert ok_res["ok"] is True
    assert ok_res["fields"]["applicationId"] == "987654321098765432"
    assert len(ok_res["fields"]["warnings"]) == 1
    assert discord_tok not in json.dumps(ok_res)
    assert (cdir / "discord.json").is_file()

    def bad_discord(
        _root: str, _tok: str, endpoint: str, _body: DiscordPayload | None
    ) -> DiscordPayload:
        if endpoint == "GET /users/@me":
            return {"username": "x"}
        return {
            "id": "987654321098765432",
            "interactions_endpoint_url": "https://example.invalid/hook",
        }

    monkeypatch.setattr(AdminChatActions, "DISCORD_REQUEST", bad_discord)
    refused = _run("chat.discord.setup", {"botToken": discord_tok})
    assert refused["ok"] is False

    monkeypatch.setattr(AdminChatActions, "DISCORD_REQUEST", fake_discord)
    off_res = _run("chat.discord.off", {})
    assert off_res["ok"] is True
    assert not (cdir / "discord.json").exists()
    assert "PUT /applications/987654321098765432/commands" in calls


def test_chat_status_start_stop_and_secondary_refusal(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen: list[list[str]] = []

    def fake_run(cmd: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        if len(cmd) >= 2 and cmd[1] == "chat":
            seen.append(list(cmd))
        return subprocess.CompletedProcess(cmd, 0, stdout="Bridge updated.\n", stderr="")

    monkeypatch.setattr(
        AdminChatActions, "_ragon_executable", staticmethod(lambda: "/usr/bin/ragon")
    )
    monkeypatch.setattr("dreamference.admin.chat_actions.subprocess.run", fake_run)
    monkeypatch.setattr(AdminChatActions, "UNIT_ACTIVE", lambda: True)

    st = _run("chat.status", {})
    assert st["ok"] is True
    assert st["fields"]["unitActive"] is True
    assert len(st["fields"]["items"]) == len(("telegram", "matrix", "discord"))

    assert _run("chat.start", {})["ok"] is True
    assert _run("chat.stop", {})["ok"] is True
    assert seen == [["/usr/bin/ragon", "chat", "start"], ["/usr/bin/ragon", "chat", "stop"]]

    adv = chat_home / ".config" / "dreamference" / "node-advertise.json"
    adv.parent.mkdir(parents=True, exist_ok=True)
    adv.write_text(json.dumps({"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}))
    sec_start = _run("chat.start", {})
    assert sec_start["ok"] is False
    assert sec_start["refused"] == "unavailable"


def test_chat_repos_full_access_preserves_other_settings(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cfg = chat_home / ".config" / "dreamference" / "config.toml"
    cfg.parent.mkdir(parents=True, exist_ok=True)
    cfg.write_text('ragon_airgapped = "on"\n\n[chat_repos]\nmax_checkouts = 12\n')
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.ConfigPathResolver.user_path",
        classmethod(lambda _cls: cfg),
    )

    on_res = _run("chat.repos.full-access", {"on": True})
    assert on_res["ok"] is True
    assert on_res["fields"] == {"previous": False, "on": True, "changed": True}
    loaded = ConfigFileStorageManager.load_config_dict(cfg)
    assert loaded["ragon_airgapped"] == "on"
    assert loaded["chat_repos"]["max_checkouts"] == 12
    assert loaded["chat_repos"]["full_access"] is True

    off_res = _run("chat.repos.full-access", {"on": False})
    assert off_res["ok"] is True
    assert off_res["fields"] == {"previous": True, "on": False, "changed": True}


@pytest.mark.parametrize("windows", [True, False])
def test_supervised_telegram_bridge_is_seen_without_systemd(
    chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, windows: bool
) -> None:
    """Audit row 25: with no systemd, a configured, running supervised bridge still shows."""
    import shutil

    from dreamference.audit.egress_audit import EgressAudit

    node = tmp_path / "Ragon"
    (node / "bridge-telegram").mkdir(parents=True)
    (node / "node").mkdir()
    monkeypatch.setenv("RAGON_NODE_DIR", str(node))
    monkeypatch.setattr(
        AdminChatActions, "TELEGRAM_GET_ME", lambda root, tok: {"id": 9, "username": "bot"}
    )
    monkeypatch.setattr(shutil, "which", lambda *a, **k: None)
    if windows:
        monkeypatch.setattr(sys, "platform", "win32")
    assert AdminRunner._read_bridges()["telegram"] is False
    assert EgressAudit.declared_exceptions() == []

    assert _run("chat.telegram.setup", {"botToken": "123456:ABCDEF-test-token"})["ok"] is True
    assert (node / "secrets" / "telegram-bot-token").is_file()
    # Configured but the supervisor does not run it: still off.
    assert AdminRunner._read_bridges()["telegram"] is False
    (node / "node" / "sidecars-state.json").write_text(
        json.dumps([{"id": "bridge-telegram", "running": True, "state": "running"}])
    )
    assert AdminRunner._read_bridges()["telegram"] is True
    lines = EgressAudit.declared_exceptions()
    assert any("Telegram bridge enabled" in line for line in lines)
    # The traffic is the supervisor's sidecar, not the systemd chat unit.
    assert all("bridge-telegram" in line for line in lines)
    assert not any("ragon-chat.service" in line or "ragon chat serve" in line for line in lines)


def test_shared_chat_unit_does_not_take_the_supervised_telegram_line(
    chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Audit row 25: Telegram set up only in the supervised node is the sidecar's egress.

    This holds even with the chat unit enabled: the audit does not name `ragon-chat.service`.
    """
    import shutil

    from dreamference.audit.egress_audit import CHAT_UNIT, EgressAudit

    node = tmp_path / "Ragon"
    (node / "bridge-telegram").mkdir(parents=True)
    (node / "node").mkdir()
    monkeypatch.setenv("RAGON_NODE_DIR", str(node))
    monkeypatch.setattr(
        AdminChatActions, "TELEGRAM_GET_ME", lambda root, tok: {"id": 9, "username": "bot"}
    )
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(shutil, "which", lambda name, *a, **k: "/usr/bin/" + name)
    monkeypatch.setattr(EgressAudit, "_unit_enabled", lambda unit, user=False: unit == CHAT_UNIT)
    monkeypatch.setattr(EgressAudit, "_signal_instances", list)
    assert _run("chat.telegram.setup", {"botToken": "123456:ABCDEF-test-token"})["ok"] is True
    (node / "node" / "sidecars-state.json").write_text(
        json.dumps([{"id": "bridge-telegram", "running": True, "state": "running"}])
    )
    lines = [line for line in EgressAudit.declared_exceptions() if "Telegram bridge" in line]
    assert len(lines) == 1
    assert "bridge-telegram" in lines[0]
    assert CHAT_UNIT not in lines[0]


def test_accounts_node_pairings_are_read_and_removed_from_bindings_json(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """With accounts the pairings are bindings; telegram.json/discord.json `users` are emptied (row 26)."""
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "bindings.v2").write_text("accounts\n")
    (cdir / "telegram.json").write_text(json.dumps({"token": "1:tok", "consented": 1, "users": []}))
    (cdir / "discord.json").write_text(json.dumps({"token": "d" * 30, "consented": 1, "users": {}}))
    binding = {"username": "ada", "key": "k", "chat": "x"}
    (cdir / "bindings.json").write_text(
        json.dumps(
            {
                "bindings": {
                    "telegram:42": binding,
                    "telegram:43": binding,
                    "discord:77": binding,
                    "matrix:@a:b": binding,
                }
            }
        )
    )
    assert AdminLocalReads.choices("chat.telegram.users") == ["42", "43"]
    status = {row["id"]: row for row in _run("chat.status", {})["fields"]["items"]}
    assert status["telegram"]["pairedUsers"] == 2 and status["discord"]["pairedUsers"] == 1
    assert _run("chat.telegram.remove", {"id": "99"})["ok"] is False
    assert _run("chat.telegram.remove", {"id": "42"})["ok"] is True
    assert AdminLocalReads.choices("chat.telegram.users") == ["43"]
    assert _run("chat.telegram.off", {})["ok"] is True
    kept = json.loads((cdir / "bindings.json").read_text())["bindings"]
    assert sorted(kept) == ["discord:77", "matrix:@a:b"]
    assert _run("chat.discord.off", {})["ok"] is True
    kept = json.loads((cdir / "bindings.json").read_text())["bindings"]
    assert sorted(kept) == ["matrix:@a:b"]


def test_discord_setup_again_in_accounts_mode_keeps_legacy_users_clean(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "bindings.v2").write_text("accounts\n")
    app = "987654321098765432"
    (cdir / "discord.json").write_text(
        json.dumps({"token": "d" * 30, "application_id": app, "consented": 1, "users": {}})
    )
    (cdir / "bindings.json").write_text(
        json.dumps({"bindings": {"discord:77": {"username": "ada", "key": "k", "chat": "x"}}})
    )

    def fake_discord(
        _root: str, _tok: str, endpoint: str, _body: DiscordPayload | None
    ) -> DiscordPayload:
        if endpoint == "GET /users/@me":
            return {"username": "ragon_dc"}
        return {"id": app, "bot_public": True}

    monkeypatch.setattr(AdminChatActions, "DISCORD_REQUEST", fake_discord)
    token = "MTIzNDU2Nzg5MDEyMzQ1Njc4.GhIjKl.MnOpQrStUvWxYz123456"
    assert _run("chat.discord.setup", {"botToken": token})["ok"] is True
    assert json.loads((cdir / "discord.json").read_text())["users"] == {}


@pytest.mark.parametrize("content", ["{not json", "[]"])
def test_off_and_remove_fail_retryably_when_the_bindings_store_is_unreadable(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch, content: str
) -> None:
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "bindings.v2").write_text("accounts\n")
    (cdir / "telegram.json").write_text(json.dumps({"token": "1:tok", "consented": 1, "users": []}))
    (cdir / "discord.json").write_text(json.dumps({"token": "d" * 30, "consented": 1}))
    (cdir / "bindings.json").write_text(content)
    monkeypatch.setattr(AdminChatActions, "DISCORD_REQUEST", lambda *_a: [])
    for action, inputs in (
        ("chat.telegram.off", {}),
        ("chat.discord.off", {}),
    ):
        res = _run(action, inputs)
        assert res["ok"] is False and res.get("refused") == "busy", res
    assert (cdir / "telegram.json").is_file() and (cdir / "discord.json").is_file()
    assert (cdir / "bindings.json").read_text() == content


def test_off_with_no_bindings_file_still_succeeds(chat_home: Path) -> None:
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "telegram.json").write_text(json.dumps({"token": "1:tok", "consented": 1, "users": []}))
    assert _run("chat.telegram.off", {})["ok"] is True


@pytest.mark.parametrize("store", [{}, {"bindings": []}, {"bindings": "x"}])
def test_off_fails_retryably_when_the_bindings_member_is_missing_or_mistyped(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch, store: dict[str, object]
) -> None:
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "bindings.v2").write_text("accounts\n")
    (cdir / "telegram.json").write_text(json.dumps({"token": "1:tok", "consented": 1, "users": []}))
    (cdir / "discord.json").write_text(json.dumps({"token": "d" * 30, "consented": 1}))
    (cdir / "bindings.json").write_text(json.dumps(store))
    monkeypatch.setattr(AdminChatActions, "DISCORD_REQUEST", lambda *_a: [])
    for action in ("chat.telegram.off", "chat.discord.off"):
        res = _run(action, {})
        assert res["ok"] is False and res.get("refused") == "busy", res
    assert (cdir / "telegram.json").is_file() and (cdir / "discord.json").is_file()
    assert json.loads((cdir / "bindings.json").read_text()) == store


@pytest.mark.skipif(sys.platform == "win32", reason="the bindings lock uses POSIX flock")
def test_off_fails_retryably_when_the_lock_cannot_be_taken(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    import fcntl

    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "bindings.v2").write_text("accounts\n")
    (cdir / "telegram.json").write_text(json.dumps({"token": "1:tok", "consented": 1, "users": []}))
    content = json.dumps({"bindings": {"telegram:5": {"key": "k"}}})
    (cdir / "bindings.json").write_text(content)

    def boom(*_a: object) -> None:
        raise OSError("lock failed")

    monkeypatch.setattr(fcntl, "flock", boom)
    res = AdminChatActions.chat_telegram_off({})
    assert res["ok"] is False and res.get("refused") == "busy", res
    assert (cdir / "telegram.json").is_file()
    assert (cdir / "bindings.json").read_text() == content


@pytest.mark.parametrize("content", ["{not json", "[]", "{}"])
def test_telegram_remove_fails_retryably_when_the_bindings_store_is_malformed(
    chat_home: Path, content: str
) -> None:
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "bindings.v2").write_text("accounts\n")
    (cdir / "telegram.json").write_text(json.dumps({"token": "1:tok", "consented": 1, "users": []}))
    (cdir / "bindings.json").write_text(content)
    res = AdminChatActions.chat_telegram_remove({"id": "5"})
    assert res["ok"] is False and res.get("refused") == "busy", res
    assert (cdir / "bindings.json").read_text() == content


def test_telegram_remove_malformed_store_without_marker_is_busy(chat_home: Path) -> None:
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "telegram.json").write_text(
        json.dumps({"token": "1:tok", "consented": 1, "users": [5]})
    )
    (cdir / "bindings.json").write_text("{not json")
    res = AdminChatActions.chat_telegram_remove({"id": "5"})
    assert res["ok"] is False and res.get("refused") == "busy", res


def test_chat_off_that_cannot_delete_the_token_does_not_say_it_is_off(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    cdir = chat_home / ".ragon" / "chat"
    (cdir / "secrets").mkdir(parents=True)
    (cdir / "secrets" / "telegram-bot-token").write_text("123:abc\n", encoding="utf-8")
    (cdir / "telegram.json").write_text(json.dumps({"users": [1]}), encoding="utf-8")
    (cdir / "discord.json").write_text(json.dumps({"token": "x" * 40}), encoding="utf-8")
    real_unlink = Path.unlink

    def refuse(self: Path, *args: Any, **kwargs: Any) -> None:
        if self.parent == cdir / "secrets" or self.name == "discord.json":
            raise PermissionError(13, "denied")
        real_unlink(self, *args, **kwargs)

    monkeypatch.setattr(Path, "unlink", refuse)
    for action in ("chat.telegram.off", "chat.discord.off"):
        answer = _run(action, {})
        assert answer["ok"] is False, action
        assert "off:" not in answer["summary"], action
    assert (cdir / "secrets" / "telegram-bot-token").is_file()
    assert (cdir / "discord.json").is_file()


def test_fresh_supervised_setup_writes_bridge_telegram_and_dashboard_agrees_with_audit(
    chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """TG52-PROOF (#354): fresh supervised setup creates bridge-telegram metadata and readers agree."""
    import shutil

    from dreamference.audit.egress_audit import CHAT_UNIT, EgressAudit

    node = tmp_path / "fresh-node"
    (node / "node").mkdir(parents=True)
    monkeypatch.setenv("RAGON_NODE_DIR", str(node))
    synthetic = "123456:SYNTHETIC-tg52-fresh"
    monkeypatch.setattr(
        AdminChatActions,
        "TELEGRAM_GET_ME",
        lambda _root, tok: {"id": 9, "username": "tg52_bot", "matched": tok == synthetic},
    )
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(shutil, "which", lambda name, *a, **k: f"/usr/bin/{name}")
    monkeypatch.setattr(EgressAudit, "_unit_enabled", lambda unit, user=False: unit == CHAT_UNIT)
    monkeypatch.setattr(EgressAudit, "_signal_instances", list)

    setup = _run("chat.telegram.setup", {"botToken": synthetic})
    assert setup["ok"] is True
    assert synthetic not in json.dumps(setup)
    assert (node / "secrets" / "telegram-bot-token").is_file()
    assert (node / "bridge-telegram" / "telegram.json").is_file()
    assert "token" not in json.loads((node / "bridge-telegram" / "telegram.json").read_text())
    assert not (chat_home / ".ragon" / "chat" / "telegram.json").exists()

    # With bridge-telegram stopped and ragon-chat.service enabled without a user token, both stay off.
    (node / "node" / "sidecars-state.json").write_text(
        json.dumps([{"id": "bridge-telegram", "running": False, "state": "stopped"}])
    )
    stopped_dash = _run("dashboard.summary", {})
    assert stopped_dash["fields"]["bridges"]["telegram"] is False
    assert EgressAudit.declared_exceptions() == []

    # Once the supervisor marks bridge-telegram running, dashboard.summary and audit both turn on.
    (node / "node" / "sidecars-state.json").write_text(
        json.dumps([{"id": "bridge-telegram", "running": True, "state": "running"}])
    )
    running_dash = _run("dashboard.summary", {})
    assert running_dash["fields"]["bridges"]["telegram"] is True
    assert synthetic not in json.dumps(running_dash)
    lines = EgressAudit.declared_exceptions()
    assert len(lines) == 1 and "bridge-telegram" in lines[0]
    assert CHAT_UNIT not in lines[0] and synthetic not in lines[0]

    assert _run("chat.telegram.off", {})["ok"] is True
    assert not (node / "secrets" / "telegram-bot-token").exists()
    assert not (node / "bridge-telegram" / "telegram.json").exists()
    assert _run("dashboard.summary", {})["fields"]["bridges"]["telegram"] is False
    assert EgressAudit.declared_exceptions() == []


def test_telegram_readers_agree_on_secret_store_candidates_stale_inline_and_missing_systemctl(
    chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """TG52-PROOF (#354): user/bridge secret candidates, stale supervised inline token, and empty PATH."""
    import shutil

    from dreamference.audit.egress_audit import CHAT_UNIT, EgressAudit
    from dreamference.chat.telegram_bridge_sidecar import TelegramBridgeSidecar

    synthetic = "123456:SYNTHETIC-tg52-candidates"
    user_secret = chat_home / ".config" / "dreamference" / "secrets" / "telegram-bot-token"
    user_secret.parent.mkdir(parents=True)
    user_secret.write_text(f"{synthetic}\n", encoding="utf-8")
    user_chat = chat_home / ".ragon" / "chat"
    user_chat.mkdir(parents=True)
    (user_chat / "telegram.json").write_text(json.dumps({"consented": 1, "users": [7]}))

    with monkeypatch.context() as systemd_ctx:
        systemd_ctx.setattr(sys, "platform", "linux")
        systemd_ctx.setattr(shutil, "which", lambda name, *a, **k: f"/usr/bin/{name}")
        systemd_ctx.setattr(
            EgressAudit, "_unit_enabled", lambda unit, user=False: unit == CHAT_UNIT
        )
        systemd_ctx.setattr(EgressAudit, "_signal_instances", list)
        status_items = {r["id"]: r for r in _run("chat.status", {})["fields"]["items"]}
        assert status_items["telegram"]["configured"] is True
        assert EgressAudit.telegram_configured() is True
        assert _run("dashboard.summary", {})["fields"]["bridges"]["telegram"] is True
        assert any(CHAT_UNIT in line for line in EgressAudit.declared_exceptions())

    user_secret.unlink()
    (user_chat / "telegram.json").unlink()

    # Supervised bridge-local secret + stale inline token + genuinely empty PATH (no systemctl).
    node = tmp_path / "supervised-node"
    local_secret = node / "bridge-telegram" / "secrets" / "telegram-bot-token"
    local_secret.parent.mkdir(parents=True)
    local_secret.write_text(f"{synthetic}\n", encoding="utf-8")
    (node / "bridge-telegram" / "telegram.json").write_text(
        json.dumps({"token": "1:stale-inline", "consented": 1, "users": [5]})
    )
    (node / "node").mkdir(parents=True)
    (node / "node" / "sidecars-state.json").write_text(
        json.dumps([{"id": "bridge-telegram", "running": True, "state": "running"}])
    )
    empty_bin = tmp_path / "empty-bin"
    empty_bin.mkdir()
    monkeypatch.setenv("RAGON_NODE_DIR", str(node))
    monkeypatch.setenv("PATH", str(empty_bin))
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", str(tmp_path / "no-etc-systemd"))
    monkeypatch.setattr(EgressAudit, "SYSTEMD_RUNTIME_DIR", str(tmp_path / "no-run-systemd"))

    assert TelegramBridgeSidecar.has_configured_token(node / "bridge-telegram", (node,)) is True
    assert EgressAudit.telegram_configured() is True
    status_items = {r["id"]: r for r in _run("chat.status", {})["fields"]["items"]}
    assert status_items["telegram"]["configured"] is True
    assert _run("dashboard.summary", {})["fields"]["bridges"]["telegram"] is True
    assert any("bridge-telegram" in line for line in EgressAudit.declared_exceptions())
    assert any("bridge-telegram" in line for line in EgressAudit._bridge_exceptions())

    # Removing the secret disables Telegram everywhere despite the stale inline token in telegram.json.
    local_secret.unlink()
    assert TelegramBridgeSidecar.has_configured_token(node / "bridge-telegram", (node,)) is False
    assert EgressAudit.telegram_configured() is False
    status_items = {r["id"]: r for r in _run("chat.status", {})["fields"]["items"]}
    assert status_items["telegram"]["configured"] is False
    assert _run("dashboard.summary", {})["fields"]["bridges"]["telegram"] is False
    assert EgressAudit.declared_exceptions() == []


def test_windows_programdata_node_resolves_without_ragon_node_dir_when_codex_home_unset(
    chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """TG52-PROOF (#354): Windows node without RAGON_NODE_DIR or CODEX_HOME uses ProgramData/Ragon."""
    import shutil

    from dreamference.audit.egress_audit import EgressAudit

    del chat_home
    program_data = tmp_path / "ProgramData"
    node_root = program_data / "Ragon"
    (node_root / "node").mkdir(parents=True)
    (node_root / "node-id").write_text("node-win-fixture\n", encoding="utf-8")
    monkeypatch.delenv("RAGON_NODE_DIR", raising=False)
    monkeypatch.delenv("CODEX_HOME", raising=False)
    monkeypatch.setenv("PROGRAMDATA", str(program_data))
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(shutil, "which", lambda *_a, **_k: None)
    synthetic = "123456:SYNTHETIC-tg52-win"
    monkeypatch.setattr(
        AdminChatActions, "TELEGRAM_GET_ME", lambda _root, _tok: {"id": 9, "username": "win_bot"}
    )

    setup = AdminRunner.run(
        {"action": "chat.telegram.setup", "inputs": {"botToken": synthetic}},
        platform="win32",
        airgapped=False,
    )
    assert setup["ok"] is True
    assert (node_root / "secrets" / "telegram-bot-token").is_file()
    assert (node_root / "bridge-telegram" / "telegram.json").is_file()
    assert EgressAudit.telegram_configured() is True
    (node_root / "node" / "sidecars-state.json").write_text(
        json.dumps([{"id": "bridge-telegram", "running": True, "state": "running"}])
    )
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "other-user-profile"))
    summary = AdminRunner.run(
        {"action": "dashboard.summary", "inputs": {}}, platform="win32", airgapped=False
    )
    assert summary["fields"]["bridges"]["telegram"] is True
    assert any("bridge-telegram" in line for line in EgressAudit.declared_exceptions())


@pytest.mark.parametrize("fresh", [True, False], ids=["before-setup", "after-telegram-setup"])
def test_a_supervised_node_does_not_move_existing_discord_or_account_bindings(
    chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, fresh: bool
) -> None:
    from dreamference.accounts.accounts_rekey import AccountsRekey
    from dreamference.accounts.accounts_store import AccountsStore

    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir()
    (cdir / "discord.json").write_text(
        json.dumps({"token": "synthetic-token", "application_id": "", "users": {}}),
        encoding="utf-8",
    )
    (cdir / "bindings.json").write_text('{"bindings":{}}', encoding="utf-8")
    node = tmp_path / "fresh-node"
    monkeypatch.setenv("RAGON_NODE_DIR", str(node))
    rekey = AccountsRekey(AccountsStore(tmp_path / "accounts"))
    if not fresh:
        monkeypatch.setattr(
            AdminChatActions, "TELEGRAM_GET_ME", lambda _root, _tok: {"id": 9, "username": "bot"}
        )
        assert _run("chat.telegram.setup", {"botToken": "9:fixture"})["ok"]
        assert (node / "bridge-telegram" / "telegram.json").is_file()
    assert rekey.chat_folder("discord") == rekey.chat_folder("telegram") == cdir
    items = {item["id"]: item for item in _run("chat.status", {})["fields"]["items"]}
    assert items["discord"]["configured"]
    assert items["telegram"]["configured"] is not fresh
    assert _run("chat.discord.off", {})["ok"]
    assert not (cdir / "discord.json").exists()
    if not fresh:
        # The bridge's own pairings are rekeyed where the bridge keeps them.
        (node / "bridge-telegram" / "bindings.json").write_text('{"bindings":{}}', encoding="utf-8")
        assert rekey.chat_folder("telegram") == node / "bridge-telegram"
        assert rekey.chat_folder("discord") == cdir


@pytest.mark.parametrize("mode", ["user", "supervised"])
def test_telegram_setup_writes_the_files_the_mini_app_check_is_tested_with(
    chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, mode: str
) -> None:
    """`ragon-rs/web/src/server.rs` feeds this fixture to `POST /api/telegram/check`."""
    del chat_home
    fixture = Path(__file__).parents[1] / "ragon-rs/tests/fixtures/telegram_setup_files.json"
    expected = json.loads(fixture.read_text(encoding="utf-8"))[mode]
    if mode == "supervised":
        monkeypatch.setenv("RAGON_NODE_DIR", str(tmp_path / "node"))
    monkeypatch.setattr("dreamference.admin.chat_actions.time.time", lambda: 1)
    monkeypatch.setattr(
        AdminChatActions, "TELEGRAM_GET_ME", lambda _root, _tok: {"id": 9, "username": "bot"}
    )
    assert _run("chat.telegram.setup", {"botToken": "9:fixture"})["ok"]
    written = {
        path.relative_to(tmp_path).as_posix(): path.read_text(encoding="utf-8")
        for path in tmp_path.rglob("*telegram*")
        if path.is_file()
    }
    assert written == expected


@pytest.mark.parametrize("held", [True, False])
def test_removing_a_pairing_on_windows_takes_the_bridges_lock(
    chat_home: Path, monkeypatch: pytest.MonkeyPatch, held: bool
) -> None:
    """Bug #2317: with no fcntl, `bindings.json` was edited without the lock the bridges take.

    The bridges lock all of `bindings.lock`, so a lock on its first byte excludes them.
    """
    cdir = chat_home / ".ragon" / "chat"
    cdir.mkdir(parents=True)
    (cdir / "bindings.v2").write_text("accounts\n")
    (cdir / "telegram.json").write_text(json.dumps({"token": "1:tok", "consented": 1, "users": []}))
    store = cdir / "bindings.json"
    before = json.dumps({"bindings": {"telegram:42": {"username": "ada", "key": "k", "chat": "x"}}})
    store.write_text(before)
    locked: list[str] = []

    def locking(fileno: int, mode: int, length: int) -> None:
        lock_file = cdir / "bindings.lock"
        if not (lock_file.exists() and os.path.samestat(os.fstat(fileno), lock_file.stat())):
            return
        assert os.lseek(fileno, 0, os.SEEK_CUR) == 0 and length == 1
        if mode == 0:
            locked.append("unlock:" + ("written" if store.read_text() != before else "untouched"))
            return
        if held:
            raise OSError("another process holds the lock")
        locked.append("lock:" + ("written" if store.read_text() != before else "untouched"))

    fake = types.SimpleNamespace(LK_UNLCK=0, LK_LOCK=1, LK_NBLCK=2, locking=locking)
    monkeypatch.setitem(sys.modules, "fcntl", None)
    monkeypatch.setattr(file_lock, "fcntl", None)
    monkeypatch.setattr(file_lock, "msvcrt", fake)

    res = _run("chat.telegram.remove", {"id": "42"})

    if held:
        assert store.read_text() == before, "edited while a bridge held the lock"
        assert res["ok"] is False, res
    else:
        assert res["ok"] is True, res
        assert locked == ["lock:untouched", "unlock:written"]


NODE_TOKEN = "123456:SYNTHETIC-node-3479"


def _installed_node(node: Path) -> Path:
    """A node's folder as the supervisor and `chat.telegram.setup` leave it, its bridge running."""
    for folder in ("node", "secrets", "bridge-telegram/secrets"):
        (node / folder).mkdir(parents=True)
    (node / "node-id").write_text("node-fixture\n", encoding="utf-8")
    (node / "node" / "sidecars-state.json").write_text(
        json.dumps([{"id": "bridge-telegram", "running": True}]), encoding="utf-8"
    )
    for secrets in ("secrets", "bridge-telegram/secrets"):
        (node / secrets / "telegram-bot-token").write_text(f"{NODE_TOKEN}\n", encoding="utf-8")
    (node / "bridge-telegram" / "telegram.json").write_text('{"users": [5]}', encoding="utf-8")
    (node / "bridge-telegram" / "bindings.json").write_text(
        '{"bindings": {"telegram:5": "u"}}', encoding="utf-8"
    )
    return node


@pytest.fixture
def close_access() -> Any:
    """Take every right away from a real file or folder, and give it back afterwards."""
    if not hasattr(os, "geteuid") or os.geteuid() == 0:
        pytest.skip("a mode refuses nothing here")
    closed: list[tuple[Path, int]] = []

    def close(path: Path, mode: int = 0) -> None:
        closed.append((path, path.stat().st_mode))
        path.chmod(mode)

    try:
        yield close
    finally:
        for path, mode in reversed(closed):
            path.chmod(mode)


@pytest.fixture
def node(chat_home: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """An installed node named by `RAGON_NODE_DIR`, on a machine without systemd."""
    del chat_home
    folder = _installed_node(tmp_path / "Ragon")
    monkeypatch.setenv("RAGON_NODE_DIR", str(folder))
    monkeypatch.setattr("dreamference.audit.egress_audit.shutil.which", lambda _name: None)
    return folder


def _clean_audit(monkeypatch: pytest.MonkeyPatch) -> tuple[int, str]:
    """`EgressAudit.run` with its own judge and report, over a session that stayed at home."""
    from dreamference.audit.egress_audit import EgressAudit
    from dreamference.audit.strace_parser import StraceParser

    trace = StraceParser.parse(
        "7 connect(3, {sa_family=AF_INET, sin_port=htons(8000), "
        'sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n'
        '7 execve("/bin/true", ["true"], 0x0 /* 1 var */) = 0\n'
    )
    said: list[str] = []
    monkeypatch.setattr(
        "dreamference.audit.egress_audit.shutil.which",
        lambda name: name if name == "strace" else None,
    )
    monkeypatch.setattr("dreamference.audit.egress_audit._say", said.append)
    monkeypatch.setattr(EgressAudit, "trace_session", lambda *a, **k: (trace, True, None))
    code = EgressAudit.run(ragon_bin="ragon", vllm_host="http://127.0.0.1:8000")
    return code, "\n".join(said)


def test_the_audit_of_a_readable_node_names_its_bridge_and_passes(
    node: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    del node
    code, said = _clean_audit(monkeypatch)
    assert code == 0, said
    assert "bridge-telegram" in said and "Not checked" not in said


@pytest.mark.parametrize(
    "closed",
    [
        ".",
        "node",
        "secrets",
        "bridge-telegram",
        "bridge-telegram/secrets",
        "node/sidecars-state.json",
        "secrets/telegram-bot-token",
    ],
)
def test_an_audit_that_could_not_read_the_node_does_not_come_out_clean(
    node: Path, close_access: Any, monkeypatch: pytest.MonkeyPatch, closed: str
) -> None:
    close_access(node / closed)
    code, said = _clean_audit(monkeypatch)
    assert code == 2, said
    assert "trace failed" in said
    assert "Declared exception: Not checked" in said and str(node) in said
    assert "needs the model server" not in said


@pytest.mark.parametrize(
    "closed",
    [
        ".",
        "secrets",
        "bridge-telegram",
        "bridge-telegram/secrets",
        "bridge-telegram/bindings.json",
        "bridge-telegram/telegram.json",
        "secrets/telegram-bot-token",
    ],
)
def test_admin_chat_actions_say_a_refused_node_needs_an_administrator(
    node: Path, close_access: Any, closed: str
) -> None:
    close_access(node / closed)
    for action, inputs in (
        (AdminChatActions.chat_telegram_setup, {"botToken": "1:x"}),
        (AdminChatActions.chat_telegram_off, {}),
        (AdminChatActions.chat_telegram_users, {}),
        (AdminChatActions.chat_telegram_remove, {"id": "5"}),
    ):
        answer = action(inputs)
        assert answer["ok"] is False and "administrator" in answer["summary"], answer
        assert answer.get("refused") != "busy"
    status = AdminChatActions.chat_status({})
    assert status["ok"] is True and "administrator" in status["summary"]
    assert status["fields"]["items"][0]["needsAdministrator"] is True
    assert AdminChatActions.telegram_user_ids() == []


def test_admin_chat_status_does_not_mind_a_folder_it_does_not_read(
    node: Path, close_access: Any
) -> None:
    close_access(node / "node")
    status = AdminChatActions.chat_status({})
    assert status["fields"]["items"][0]["configured"] is True
    assert "administrator" not in status["summary"]


def test_admin_setup_says_a_node_it_may_not_write_needs_an_administrator(
    node: Path, close_access: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    shutil.rmtree(node / "secrets")
    close_access(node, 0o555)
    monkeypatch.setattr(AdminChatActions, "TELEGRAM_GET_ME", lambda _root, _token: {"id": 9})
    answer = AdminChatActions.chat_telegram_setup({"botToken": "123456:ABCDEF-test-token"})
    assert answer["ok"] is False and "administrator" in answer["summary"]


@pytest.mark.parametrize("closed", [".", "secrets"])
def test_a_refused_default_node_folder_is_reported_under_an_explicit_codex_home(
    chat_home: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    close_access: Any,
    closed: str,
) -> None:
    del chat_home  # it sets CODEX_HOME, as `ragon` does for every command it runs
    node = _installed_node(tmp_path / "Ragon")
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setenv("PROGRAMDATA", str(tmp_path))
    close_access(node / closed)
    code, said = _clean_audit(monkeypatch)
    assert code == 2 and "Declared exception: Not checked" in said and str(node) in said
