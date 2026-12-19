"""Every read of a public-page file goes through one no-follow, bounded open (a link or a big file is refused)."""

from pathlib import Path

import pytest

from dreamference.remote.remote_launchd import LaunchdError, RemoteLaunchd
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_admin import PublicWebAdmin
from dreamference.remote.remote_public_web_first_notice import PublicWebFirstNotice
from dreamference.remote.remote_public_web_settings import (
    MAX_BYTES,
    PublicWebSettings,
    read_plain_file,
)

GOOD = 'enabled = true\nname = "a.example.org"\n'


def _linked(tmp_path: Path, content: str) -> Path:
    target = tmp_path / "elsewhere.toml"
    target.write_text(content, encoding="utf-8")
    link = tmp_path / "settings.toml"
    link.symlink_to(target)
    return link


def test_read_plain_file_refuses_a_link_a_big_file_and_a_folder(tmp_path: Path) -> None:
    plain = tmp_path / "p"
    plain.write_bytes(b"ok")
    assert read_plain_file(plain, 8) == b"ok"
    link = tmp_path / "l"
    link.symlink_to(plain)
    with pytest.raises(PublicRouteError):
        read_plain_file(link, 8)
    big = tmp_path / "b"
    big.write_bytes(b"x" * 9)
    with pytest.raises(PublicRouteError):
        read_plain_file(big, 8)
    with pytest.raises(PublicRouteError):
        read_plain_file(tmp_path, 8)
    with pytest.raises(FileNotFoundError):
        read_plain_file(tmp_path / "missing", 8)


def test_recorded_on_refuses_a_link_and_an_oversized_file(tmp_path: Path) -> None:
    settings = PublicWebSettings(_linked(tmp_path, GOOD))
    with pytest.raises(PublicRouteError):
        settings.recorded_on()
    big = tmp_path / "big.toml"
    big.write_text("#" * (MAX_BYTES * 50), encoding="utf-8")
    with pytest.raises(PublicRouteError):
        PublicWebSettings(big).recorded_on()


def test_raw_name_refuses_a_link_and_an_oversized_file(tmp_path: Path) -> None:
    with pytest.raises(PublicRouteError):
        PublicWebSettings(_linked(tmp_path, GOOD))._raw_name()
    big = tmp_path / "big.toml"
    big.write_text(GOOD + "#" * (MAX_BYTES * 50), encoding="utf-8")
    with pytest.raises(PublicRouteError):
        PublicWebSettings(big)._raw_name()


def test_the_remembered_name_is_not_taken_from_a_link_or_a_big_file(tmp_path: Path) -> None:
    admin = PublicWebAdmin(settings=PublicWebSettings(_linked(tmp_path, GOOD)))
    assert admin._remembered_name() is None
    big = tmp_path / "big.toml"
    big.write_text(GOOD + "#" * (MAX_BYTES * 50), encoding="utf-8")
    assert PublicWebAdmin(settings=PublicWebSettings(big))._remembered_name() is None
    plain = tmp_path / "plain.toml"
    plain.write_text(GOOD, encoding="utf-8")
    assert PublicWebAdmin(settings=PublicWebSettings(plain))._remembered_name() == "a.example.org"


def test_a_linked_acceptance_record_is_not_an_acceptance(tmp_path: Path) -> None:
    from dreamference.remote.remote_public_web_first_notice import ACCEPTED_PREFIX

    good = tmp_path / "good"
    good.write_text(ACCEPTED_PREFIX + PublicWebFirstNotice.digest() + "\n", encoding="utf-8")
    assert PublicWebFirstNotice(good).accepted() is True
    link = tmp_path / "link"
    link.symlink_to(good)
    assert PublicWebFirstNotice(link).accepted() is False


def test_a_linked_plist_is_refused_by_the_snapshot(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    real = tmp_path / "real.plist"
    real.write_bytes(b"<plist/>")
    link = tmp_path / "ai.example.plist"
    link.symlink_to(real)
    monkeypatch.setattr(RemoteLaunchd, "plist_path", staticmethod(lambda label="x": link))
    # The name check is passed (the swap happens after it): only the open itself can refuse.
    monkeypatch.setattr(Path, "is_symlink", lambda self: False)
    monkeypatch.setattr(RemoteLaunchd, "_is_loaded", classmethod(lambda cls, label: False))
    with pytest.raises(LaunchdError, match="plain file"):
        RemoteLaunchd._snapshot(("x",))
