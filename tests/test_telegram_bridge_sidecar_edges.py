"""Error paths of the Telegram bridge sidecar helpers: token shape, state shapes, secret roots."""

from __future__ import annotations

import json
import shutil
from pathlib import Path

import pytest

from dreamference.chat.telegram_bridge_sidecar import (
    BOT_TOKEN_SECRET_NAME,
    SIDECAR_ID,
    TelegramBridgeSidecar,
)

GOOD_TOKEN = "123456789:ABCDEF_secret_token"


@pytest.mark.parametrize("text", ["", "   \n", "nocolon", "123 456:abc", "123:ab\ncd"])
def test_token_files_of_the_wrong_shape_do_not_count(tmp_path: Path, text: str) -> None:
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_text(text, encoding="utf-8")
    assert not TelegramBridgeSidecar.has_configured_token(tmp_path)


def test_a_symlinked_or_non_utf8_token_file_is_ignored(tmp_path: Path) -> None:
    real = tmp_path / "real-token"
    real.write_text(GOOD_TOKEN, encoding="utf-8")
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.symlink_to(real)
    assert not TelegramBridgeSidecar.has_configured_token(tmp_path)
    secret.unlink()
    secret.write_bytes(b"\xff\xfe\x00:\x80")
    assert not TelegramBridgeSidecar.has_configured_token(tmp_path)


def test_legacy_json_needs_a_valid_object_and_token_shape(tmp_path: Path) -> None:
    config = tmp_path / "telegram.json"
    for text in ["not json", "[1, 2]", json.dumps({"token": "nocolon"}), json.dumps({})]:
        config.write_text(text, encoding="utf-8")
        assert not TelegramBridgeSidecar.has_configured_token(tmp_path, allow_legacy_json=True)
    config.write_text(json.dumps({"token": f" {GOOD_TOKEN} "}), encoding="utf-8")
    assert TelegramBridgeSidecar.has_configured_token(tmp_path, allow_legacy_json=True)


def test_secret_candidates_are_ordered_and_deduplicated(tmp_path: Path) -> None:
    root = tmp_path / "root"
    paths = TelegramBridgeSidecar.secret_candidates(tmp_path / "data", (root, root))
    assert paths == [
        tmp_path / "data" / "secrets" / BOT_TOKEN_SECRET_NAME,
        root / "secrets" / BOT_TOKEN_SECRET_NAME,
        root / ".config" / "dreamference" / "secrets" / BOT_TOKEN_SECRET_NAME,
    ]


def test_token_in_the_user_config_folder_of_a_root_counts(tmp_path: Path) -> None:
    secret = tmp_path / "home" / ".config" / "dreamference" / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_text(GOOD_TOKEN, encoding="utf-8")
    assert TelegramBridgeSidecar.has_configured_token(tmp_path / "data", (tmp_path / "home",))


@pytest.mark.parametrize(
    ("doc", "expected"),
    [
        ([{"id": SIDECAR_ID, "running": True}], True),
        ([{"id": SIDECAR_ID, "running": False, "state": "running"}], False),
        ([{"id": SIDECAR_ID, "state": " Healthy "}], True),
        ([{"id": SIDECAR_ID, "state": "crashed"}], False),
        ([{"id": SIDECAR_ID}], False),
        ({"sidecars": [{"id": SIDECAR_ID, "state": "starting"}]}, True),
        ({SIDECAR_ID: {"running": True}}, True),
        ({SIDECAR_ID: {"state": "stopped"}}, False),
        ([{"id": "other", "running": True}], None),
        (["junk", 3, None], None),
        ({"sidecars": "nope"}, None),
        ("a string", None),
    ],
)
def test_supervisor_state_shapes(tmp_path: Path, doc: object, expected: bool | None) -> None:
    (tmp_path / "sidecars-state.json").write_text(json.dumps(doc), encoding="utf-8")
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is expected


def test_corrupt_state_falls_through_to_the_older_file_name(tmp_path: Path) -> None:
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is None
    (tmp_path / "sidecars-state.json").write_text("{broken", encoding="utf-8")
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is None
    (tmp_path / "sidecars.json").write_text(
        json.dumps([{"id": SIDECAR_ID, "running": True}]), encoding="utf-8"
    )
    assert TelegramBridgeSidecar.sidecar_running_in_state(tmp_path) is True


def test_is_active_on_linux_without_systemctl_or_with_corrupt_state(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    secret = tmp_path / "secrets" / BOT_TOKEN_SECRET_NAME
    secret.parent.mkdir(parents=True)
    secret.write_text(GOOD_TOKEN, encoding="utf-8")
    state = tmp_path / "state"
    state.mkdir()
    (state / "sidecars-state.json").write_text("{broken", encoding="utf-8")
    monkeypatch.setattr(shutil, "which", lambda _name: None)
    assert not TelegramBridgeSidecar.is_active(
        data_dir=tmp_path, state_dir=state, platform_name="linux"
    )
    # Corrupt state is no verdict: the unit checker decides.
    assert TelegramBridgeSidecar.is_active(
        data_dir=tmp_path, state_dir=state, platform_name="linux", unit_checker=lambda _u: True
    )


def test_windows_node_paths_blank_program_data_uses_the_default() -> None:
    blank = TelegramBridgeSidecar.windows_node_paths("   ")
    assert blank == TelegramBridgeSidecar.windows_node_paths(None)
    assert str(blank["node_secret"]) == "C:\\ProgramData\\Ragon\\secrets\\" + BOT_TOKEN_SECRET_NAME
