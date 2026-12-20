"""PublicWebSettings: the node's web-public.toml and its restart permission (error paths, restart)."""

import os
import stat
from pathlib import Path

import pytest

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_settings import (
    FILE_MODE,
    MAX_BYTES,
    PublicWebSettings,
)

pytest.importorskip("fcntl")


def _settings(tmp_path: Path) -> PublicWebSettings:
    return PublicWebSettings(tmp_path / "web-public.toml")


def _put(settings: PublicWebSettings, text: str, mode: int = FILE_MODE) -> None:
    settings.path.write_text(text, encoding="utf-8")
    settings.path.chmod(mode)


def test_no_file_means_off(tmp_path: Path) -> None:
    assert _settings(tmp_path).read() is None


def test_write_then_read_round_trips_and_file_is_private(tmp_path: Path) -> None:
    settings = _settings(tmp_path)
    settings.write("node.example.org", staging=True)
    assert settings.read() == ("node.example.org", True)
    assert stat.S_IMODE(settings.path.stat().st_mode) == FILE_MODE
    assert stat.S_IMODE(settings.path.with_suffix(".resume").stat().st_mode) == FILE_MODE


def test_write_refuses_a_name_that_is_not_a_host_name(tmp_path: Path) -> None:
    settings = _settings(tmp_path)
    for bad in ("", "UPPER.example", "10.0.0.1", "a b.example", 'x"y.example'):
        with pytest.raises(PublicRouteError):
            settings.write(bad, staging=False)
    assert not settings.path.exists()
    assert not list(tmp_path.glob(".web-public-*"))


def test_restart_permission_is_spent_once_disabled_page_grants_nothing(tmp_path: Path) -> None:
    settings = _settings(tmp_path)
    resume = settings.path.with_suffix(".resume")
    settings.write("node.example.org", staging=False, enabled=True)
    assert resume.read_bytes() != b""  # an enabled page leaves a restart grant
    settings.write("node.example.org", staging=False, enabled=False)
    assert settings.read() is None
    assert resume.read_bytes() == b""  # disabling clears the grant
    settings.write("node.example.org", staging=False, enabled=True)
    assert settings.read() == ("node.example.org", False)
    # A service that consumed the grant (emptied the permission file) leaves the page off.
    settings.path.with_suffix(".resume").write_bytes(b"")
    assert settings.read() is None


def test_running_service_holding_the_lock_keeps_the_page_on(tmp_path: Path) -> None:
    import fcntl

    settings = _settings(tmp_path)
    settings.write("node.example.org", staging=False)
    settings.path.with_suffix(".resume").write_bytes(b"")
    with settings._permit(create=False) as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        assert settings.read() == ("node.example.org", False)
        # enable while a service owns the spent permission: refused unless a live responder is verified
        with pytest.raises(PublicRouteError, match="busy"):
            settings.write("node.example.org", staging=False)
        settings.write("other.example.org", staging=False, live_responder=True)
    assert not list(tmp_path.glob(".web-public-*"))
    assert settings.path.read_text().count("other.example.org") == 1


def test_read_refuses_files_that_are_not_ours_or_too_big(tmp_path: Path) -> None:
    settings = _settings(tmp_path)
    _put(settings, 'enabled = true\nname = "node.example.org"\n', mode=0o666)
    with pytest.raises(PublicRouteError, match="writable by others"):
        settings.read()
    _put(settings, "#" * (MAX_BYTES + 1) + "\n")
    with pytest.raises(PublicRouteError, match="small plain file"):
        settings.read()
    _put(settings, "enabled = [")
    with pytest.raises(PublicRouteError, match="cannot be read"):
        settings.read()


def test_read_refuses_a_symlink_and_a_directory(tmp_path: Path) -> None:
    settings = _settings(tmp_path)
    real = tmp_path / "real.toml"
    real.write_text('enabled = true\nname = "node.example.org"\n')
    real.chmod(FILE_MODE)
    settings.path.symlink_to(real)
    with pytest.raises(PublicRouteError, match="link"):
        settings.read()
    settings.path.unlink()
    settings.path.mkdir()
    with pytest.raises(PublicRouteError):
        settings.read()


@pytest.mark.parametrize(
    "text",
    [
        "enabled = true\nname = 5\n",
        'enabled = true\nname = "Bad_Name"\n',
        'enabled = true\nname = "node.example.org"\nstaging = "yes"\n',
        "enabled = true\n",
    ],
)
def test_enabled_file_with_unusable_name_or_flag_is_an_error(tmp_path: Path, text: str) -> None:
    settings = _settings(tmp_path)
    _put(settings, text)
    with pytest.raises(PublicRouteError, match="usable name"):
        settings.read()


def test_not_enabled_is_off_even_with_junk_name(tmp_path: Path) -> None:
    settings = _settings(tmp_path)
    _put(settings, 'enabled = "true"\nname = 5\n')
    assert settings.read() is None


def test_permission_file_that_is_a_link_or_shared_is_refused(tmp_path: Path) -> None:
    settings = _settings(tmp_path)
    settings.write("node.example.org", staging=False)
    resume = settings.path.with_suffix(".resume")
    resume.chmod(0o644)
    with pytest.raises(PublicRouteError, match="not a private restart permission"):
        settings.read()
    resume.chmod(FILE_MODE)
    os.link(resume, tmp_path / "second-link")
    with pytest.raises(PublicRouteError, match="not a private restart permission"):
        settings.read()
    Path(tmp_path / "second-link").unlink()
    resume.unlink()
    resume.symlink_to(tmp_path / "web-public.toml")
    with pytest.raises(PublicRouteError, match="cannot check"):
        settings.read()
