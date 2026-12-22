"""AppCredentials.private picks the permission check by platform; each branch refuses or accepts."""

from __future__ import annotations

import importlib.util
import os
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("as_team_private", ROOT / "scripts" / "as_team.py")
as_team = importlib.util.module_from_spec(_spec)
sys.modules["as_team_private"] = as_team
_spec.loader.exec_module(as_team)


@pytest.mark.skipif(os.name == "nt", reason="POSIX mode bits")
@pytest.mark.parametrize(
    ("mode", "refused"),
    [(0o600, False), (0o400, False), (0o640, True), (0o604, True), (0o610, True), (0o700, False)],
)
def test_posix_refuses_any_group_or_other_bit(tmp_path: Path, mode: int, refused: bool):
    key = tmp_path / "k.pem"
    key.write_text("x")
    key.chmod(mode)
    if refused:
        with pytest.raises(as_team.Refusal, match="chmod go="):
            as_team.AppCredentials.private(key)
    else:
        as_team.AppCredentials.private(key)


@pytest.mark.parametrize("private", [True, False])
def test_on_windows_the_acl_check_decides_and_mode_bits_are_ignored(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, private: bool
):
    key = tmp_path / "k.pem"
    key.write_text("x")
    key.chmod(0o666)  # world-writable mode bits mean nothing on Windows
    seen: list[Path] = []
    monkeypatch.setattr(as_team, "os", SimpleNamespace(name="nt"))
    monkeypatch.setattr(
        as_team.AppCredentials,
        "_windows_is_private",
        staticmethod(lambda p: seen.append(p) or private),
    )
    if private:
        as_team.AppCredentials.private(key)
    else:
        with pytest.raises(as_team.Refusal, match="can be read by others"):
            as_team.AppCredentials.private(key)
    assert seen == [key]


def test_a_missing_key_is_a_file_error_not_a_pass(tmp_path: Path):
    with pytest.raises(FileNotFoundError):
        as_team.AppCredentials.private(tmp_path / "gone.pem")
