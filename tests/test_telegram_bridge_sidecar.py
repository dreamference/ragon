"""Tests for native Windows and portable Telegram bridge sidecar path, secret, and state handling."""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path, PurePosixPath, PureWindowsPath

import pytest

from dreamference.chat.telegram_bridge_sidecar import (
    BOT_TOKEN_SECRET_NAME,
    DEFAULT_PORT,
    DESCRIPTOR_SCHEMA,
    SIDECAR_ID,
    TelegramBridgeSidecar,
)


def test_shipped_descriptor_satisfies_i1_and_i2_contract() -> None:
    """The checked-in `ragon-rs/supervisor/sidecars/bridge-telegram.json` matches Schema 1 (I1/I2)."""
    assert TelegramBridgeSidecar.has_source()
    descriptor = TelegramBridgeSidecar.load_descriptor()
    assert descriptor["schema"] == DESCRIPTOR_SCHEMA
    assert descriptor["id"] == SIDECAR_ID
    assert descriptor["program"] == "ragon.exe"
    assert descriptor["ports"] == [{"name": "http", "port": DEFAULT_PORT, "bind": "loopback"}]
    assert descriptor["network"] == "local"
    assert descriptor["gpu"] is None
    assert descriptor["health"]["kind"] == "http"
    assert descriptor["health"]["port"] == "http"
    assert descriptor["health"]["path"] == "/healthz"


def test_descriptor_validation_rejects_cli_secrets_and_lan_exposure() -> None:
    """Secrets on argv or non-loopback/advertised port definitions are rejected."""
    base = TelegramBridgeSidecar.load_descriptor()

    with_nested = {**base, "program": "bin/ragon.exe"}
    with pytest.raises(ValueError, match="adjacent to the supervisor executable"):
        TelegramBridgeSidecar.validate_descriptor(with_nested)

    with_secret = {**base, "args": [*base["args"], "--bot-token", "123:secret"]}
    with pytest.raises(ValueError, match="never pass a secret flag"):
        TelegramBridgeSidecar.validate_descriptor(with_secret)

    with_lan = {**base, "ports": [{"name": "http", "port": DEFAULT_PORT, "bind": "lan"}]}
    with pytest.raises(ValueError, match="loopback only"):
        TelegramBridgeSidecar.validate_descriptor(with_lan)

    with_advert = {
        **base,
        "ports": [
            {"name": "http", "port": DEFAULT_PORT, "bind": "loopback", "advertise": "telegram"}
        ],
    }
    with pytest.raises(ValueError, match="advertise"):
        TelegramBridgeSidecar.validate_descriptor(with_advert)


def test_windows_and_posix_command_expansion_uses_expected_folders() -> None:
    """Windows ProgramData and Unix install paths expand cleanly without unresolved placeholders."""
    descriptor = TelegramBridgeSidecar.load_descriptor()
    win_paths = TelegramBridgeSidecar.windows_node_paths(r"D:\ProgramData")
    assert win_paths["data_dir"] == PureWindowsPath(r"D:\ProgramData\Ragon\bridge-telegram")
    assert win_paths["state_dir"] == PureWindowsPath(r"D:\ProgramData\Ragon\node")
    assert win_paths["node_secret"] == PureWindowsPath(
        r"D:\ProgramData\Ragon\secrets\telegram-bot-token"
    )
    assert win_paths["log_file"] == PureWindowsPath(
        r"D:\ProgramData\Ragon\logs\bridge-telegram.log"
    )

    win_cmd = TelegramBridgeSidecar.expand_command(
        descriptor,
        install_dir=PureWindowsPath(r"C:\Program Files\Ragon"),
        data_root=win_paths["node_dir"],
        port_override=3299,
    )
    assert win_cmd == [
        r"C:\Program Files\Ragon\ragon.exe",
        "chat",
        "telegram",
        "serve",
        "--port",
        "3299",
        "--data-dir",
        r"D:\ProgramData\Ragon\bridge-telegram",
        "--state-dir",
        r"D:\ProgramData\Ragon\node",
    ]
    assert all("{" not in part for part in win_cmd)

    unix_cmd = TelegramBridgeSidecar.expand_command(
        descriptor,
        install_dir=PurePosixPath("/opt/ragon"),
        data_root=PurePosixPath("/var/lib/ragon"),
    )
    assert unix_cmd[0] == "/opt/ragon/ragon.exe"
    assert "--port" in unix_cmd and str(DEFAULT_PORT) in unix_cmd


def test_installed_layout_resolves_adjacent_ragon_exe_without_nested_bin(tmp_path: Path) -> None:
    """When `ragon.exe` runs the supervisor, `install_dir = current_exe.parent` finds `ragon.exe`."""
    descriptor = TelegramBridgeSidecar.load_descriptor()
    supervisor_exe = tmp_path / "Ragon" / "bin" / "ragon.exe"
    supervisor_exe.parent.mkdir(parents=True)
    supervisor_exe.write_bytes(b"MZ")
    assert not (supervisor_exe.parent / "bin" / "ragon.exe").exists()

    expanded = TelegramBridgeSidecar.expand_command(
        descriptor,
        install_dir=supervisor_exe.parent,
        data_root=tmp_path / "ProgramData" / "Ragon",
    )
    assert Path(expanded[0]) == supervisor_exe
    assert Path(expanded[0]).is_file()


def test_secret_store_and_supervisor_process_state_differences(tmp_path: Path) -> None:
    """Windows uses supervisor `sidecars-state.json` + secret store instead of Linux `systemctl`."""
    node_dir = tmp_path / "ProgramData" / "Ragon"
    data_dir = node_dir / SIDECAR_ID
    state_dir = node_dir / "node"
    data_dir.mkdir(parents=True)
    state_dir.mkdir(parents=True)

    # Unconfigured: inactive even if sidecar process is running idle on /healthz.
    (state_dir / "sidecars-state.json").write_text(
        json.dumps(
            [
                {
                    "id": SIDECAR_ID,
                    "port": DEFAULT_PORT,
                    "running": True,
                    "state": "running",
                    "pid": 900,
                }
            ]
        ),
        encoding="utf-8",
    )
    assert not TelegramBridgeSidecar.has_configured_token(data_dir, (node_dir,))
    assert not TelegramBridgeSidecar.is_active(
        data_dir=data_dir,
        state_dir=state_dir,
        secret_roots=(node_dir,),
        platform_name="win32",
    )

    # Bot token placed in node secret store (`ProgramData\Ragon\secrets\telegram-bot-token`).
    secret_file = node_dir / "secrets" / BOT_TOKEN_SECRET_NAME
    secret_file.parent.mkdir(parents=True)
    secret_file.write_text("123456789:ABCDEF_secret_token\n", encoding="utf-8")

    def _forbid_systemctl(_unit: str) -> bool:
        msg = "must not call systemctl"
        raise AssertionError(msg)

    assert TelegramBridgeSidecar.has_configured_token(data_dir, (node_dir,))
    assert TelegramBridgeSidecar.is_active(
        data_dir=data_dir,
        state_dir=state_dir,
        secret_roots=(node_dir,),
        platform_name="win32",
        unit_checker=_forbid_systemctl,
    )

    # Conflicting legacy token in `telegram.json` must not keep the supervised sidecar active
    # after the secret-store credential is removed.
    (data_dir / "telegram.json").write_text(
        json.dumps({"token": "999:legacy_json_token", "consented": 1, "users": [42]}),
        encoding="utf-8",
    )
    secret_file.unlink()
    assert not TelegramBridgeSidecar.has_configured_token(data_dir, (node_dir,))
    assert TelegramBridgeSidecar.has_configured_token(data_dir, (node_dir,), allow_legacy_json=True)
    secret_file.write_text("123456789:ABCDEF_secret_token\n", encoding="utf-8")

    # Supervisor marks sidecar stopped (e.g. crash loop or manual stop).
    (state_dir / "sidecars-state.json").write_text(
        json.dumps([{"id": SIDECAR_ID, "running": False, "state": "stopped"}]),
        encoding="utf-8",
    )
    assert not TelegramBridgeSidecar.is_active(
        data_dir=data_dir,
        state_dir=state_dir,
        secret_roots=(node_dir,),
        platform_name="win32",
    )

    # Linux without supervisor state falls back to the user unit checker.
    empty_state = tmp_path / "linux-no-sup"
    empty_state.mkdir()
    checked_units: list[str] = []

    def _record_unit(unit: str) -> bool:
        checked_units.append(unit)
        return True

    assert TelegramBridgeSidecar.is_active(
        data_dir=data_dir,
        state_dir=empty_state,
        secret_roots=(node_dir,),
        platform_name="linux",
        unit_checker=_record_unit,
    )
    assert checked_units == ["ragon-chat.service"]


def test_is_active_honors_explicit_platform_name_when_os_name_is_nt(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An explicit `platform_name='linux'` must not be overridden when `os.name == 'nt'`."""
    node_dir = tmp_path / "node"
    data_dir = node_dir / SIDECAR_ID
    empty_state = node_dir / "state"
    secret_file = node_dir / "secrets" / BOT_TOKEN_SECRET_NAME
    data_dir.mkdir(parents=True)
    empty_state.mkdir(parents=True)
    secret_file.parent.mkdir(parents=True)
    secret_file.write_text("123456789:ABCDEF_secret_token\n", encoding="utf-8")

    monkeypatch.setattr(os, "name", "nt")
    monkeypatch.setattr(sys, "platform", "win32")

    checked_units: list[str] = []

    def _record_unit(unit: str) -> bool:
        checked_units.append(unit)
        return True

    assert not TelegramBridgeSidecar.is_active(
        data_dir=data_dir,
        state_dir=empty_state,
        secret_roots=(node_dir,),
        unit_checker=_record_unit,
    )
    assert checked_units == []

    assert TelegramBridgeSidecar.is_active(
        data_dir=data_dir,
        state_dir=empty_state,
        secret_roots=(node_dir,),
        platform_name="linux",
        unit_checker=_record_unit,
    )
    assert checked_units == ["ragon-chat.service"]
