"""Unit tests for X14 batch 2 Admin handlers (`chat.*` and `chat.repos.full-access`)."""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.availability import READY, AdminAvailability
from dreamference.admin.chat_actions import AdminChatActions, DiscordPayload
from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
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
    assert any("Telegram bridge enabled" in line for line in EgressAudit.declared_exceptions())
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
