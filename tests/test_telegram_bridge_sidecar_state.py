"""Error paths of the Telegram bridge sidecar's state and secret readers (Windows and Linux)."""

from __future__ import annotations

import json
import os
from pathlib import Path

import pytest

from dreamference.chat.telegram_bridge_sidecar import (
    BOT_TOKEN_SECRET_NAME,
    SIDECAR_ID,
    TelegramBridgeSidecar,
)

TOKEN = "123456789:ABCDEF_secret_token"


def _state(tmp_path: Path, filename: str, doc: object) -> Path:
    (tmp_path / filename).write_text(json.dumps(doc), encoding="utf-8")
    return tmp_path


@pytest.mark.parametrize(
    ("doc", "expected"),
    [
        ([{"id": SIDECAR_ID, "running": True}], True),
        ([{"id": SIDECAR_ID, "running": False, "state": "running"}], False),
        ([{"id": SIDECAR_ID, "state": " Healthy "}], True),
        ([{"id": SIDECAR_ID, "state": "starting"}], True),
        ([{"id": SIDECAR_ID, "state": "crashed"}], False),
        ([{"id": SIDECAR_ID}], False),
        ({"sidecars": [{"id": SIDECAR_ID, "running": True}]}, True),
        ({SIDECAR_ID: {"state": "stopped"}}, False),
        ({SIDECAR_ID: {"running": True}}, True),
        ([{"id": "other", "running": True}], None),
        ({"sidecars": "nope"}, None),
        ("a string", None),
        ([1, None, "x"], None),
    ],
)
def test_supervisor_state_shapes(tmp_path: Path, doc: object, expected: bool | None) -> None:
    state_dir = _state(tmp_path, "sidecars-state.json", doc)
    assert TelegramBridgeSidecar.sidecar_running_in_state(state_dir) is expected


def test_missing_corrupt_or_empty_state_reads_as_unknown(tmp_path: Path) -> None:
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is None
    (tmp_path / "sidecars-state.json").write_text("{not json", encoding="utf-8")
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is None
    (tmp_path / "sidecars-state.json").write_text("", encoding="utf-8")
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is None


def test_a_corrupt_first_state_file_falls_through_to_the_second(tmp_path: Path) -> None:
    (tmp_path / "sidecars-state.json").write_text("[[[", encoding="utf-8")
    _state(tmp_path, "sidecars.json", [{"id": SIDECAR_ID, "running": True}])
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is True


def test_a_state_file_without_the_sidecar_lets_the_next_file_answer(tmp_path: Path) -> None:
    _state(tmp_path, "sidecars-state.json", [{"id": "other", "running": True}])
    _state(tmp_path, "sidecars.json", [{"id": SIDECAR_ID, "running": False}])
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is False


@pytest.mark.skipif(os.name == "nt", reason="symlinks need privileges on Windows")
def test_a_symlinked_state_file_is_not_read(tmp_path: Path) -> None:
    real = tmp_path / "real.json"
    real.write_text(json.dumps([{"id": SIDECAR_ID, "running": True}]), encoding="utf-8")
    state_dir = tmp_path / "state"
    state_dir.mkdir()
    (state_dir / "sidecars-state.json").symlink_to(real)
    assert TelegramBridgeSidecar.sidecar_running_in_state(state_dir) is None


@pytest.mark.skipif(os.name == "nt", reason="symlinks need privileges on Windows")
def test_a_symlinked_secret_is_not_a_token(tmp_path: Path) -> None:
    real = tmp_path / "elsewhere"
    real.write_text(TOKEN, encoding="utf-8")
    secret = tmp_path / "data" / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.symlink_to(real)
    assert not TelegramBridgeSidecar.has_configured_token(tmp_path / "data")


@pytest.mark.parametrize(
    "text", ["", "   \n", "no-separator", "123 456:abc", "123:abc\n456:def", "12345:\tabc"]
)
def test_malformed_secrets_are_not_tokens(tmp_path: Path, text: str) -> None:
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_text(text, encoding="utf-8")
    assert not TelegramBridgeSidecar.has_configured_token(tmp_path)


def test_a_secret_with_trailing_newline_is_a_token_and_the_secret_beats_nothing(
    tmp_path: Path,
) -> None:
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_text(TOKEN + "\r\n", encoding="utf-8")
    assert TelegramBridgeSidecar.has_configured_token(tmp_path)


def test_a_non_utf8_secret_is_not_a_token_and_does_not_raise(tmp_path: Path) -> None:
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_bytes(b"\xff\xfe\x00bad")
    assert not TelegramBridgeSidecar.has_configured_token(tmp_path)


@pytest.mark.parametrize(
    "text", ["not json", "[1, 2]", '{"token": 5}', '{"token": ""}', '{"token": "no sep"}', "{}"]
)
def test_legacy_json_only_counts_a_well_formed_token(tmp_path: Path, text: str) -> None:
    (tmp_path / "telegram.json").write_text(text, encoding="utf-8")
    assert not TelegramBridgeSidecar.has_configured_token(tmp_path, allow_legacy_json=True)


def test_secret_candidates_order_and_dedupe(tmp_path: Path) -> None:
    data = tmp_path / "data"
    root = tmp_path / "node"
    found = TelegramBridgeSidecar.secret_candidates(data, (root, root, data))
    assert found[0] == data / "secrets" / BOT_TOKEN_SECRET_NAME
    assert found.count(root / "secrets" / BOT_TOKEN_SECRET_NAME) == 1
    assert found.count(data / "secrets" / BOT_TOKEN_SECRET_NAME) == 1
    assert found[1] == root / "secrets" / BOT_TOKEN_SECRET_NAME
    assert len(found) == 4  # data's own, root's two, data-as-root's .config one


def test_windows_node_paths_blank_program_data_uses_the_default() -> None:
    blank = TelegramBridgeSidecar.windows_node_paths("   ")
    assert blank == TelegramBridgeSidecar.windows_node_paths()
    custom = TelegramBridgeSidecar.windows_node_paths(r"D:\PD")
    assert str(custom["sidecars_state"]) == r"D:\PD\Ragon\node\sidecars-state.json"
    assert str(custom["local_secret"]) == (
        rf"D:\PD\Ragon\{SIDECAR_ID}\secrets\{BOT_TOKEN_SECRET_NAME}"
    )


def test_is_active_windows_without_state_is_false_and_never_asks_systemd(tmp_path: Path) -> None:
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_text(TOKEN, encoding="utf-8")

    def forbid(_unit: str) -> bool:
        raise AssertionError("systemd asked on Windows")

    assert not TelegramBridgeSidecar.is_active(
        data_dir=tmp_path,
        state_dir=tmp_path / "missing",
        platform_name="win32",
        unit_checker=forbid,
    )


def test_is_active_linux_state_file_beats_the_unit_checker(tmp_path: Path) -> None:
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_text(TOKEN, encoding="utf-8")
    state_dir = _state(tmp_path, "sidecars-state.json", [{"id": SIDECAR_ID, "running": False}])
    assert not TelegramBridgeSidecar.is_active(
        data_dir=tmp_path,
        state_dir=state_dir,
        platform_name="linux",
        unit_checker=lambda _unit: True,
    )
