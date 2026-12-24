"""The public page's settings file: read refusals, the restart permission and the atomic write."""

import os
import sys
from pathlib import Path

import pytest

from dreamference import toml_reader
from dreamference.remote import remote_public_web_settings
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_settings import MAX_BYTES, PublicWebSettings

NAME = "node.example.org"

POSIX_ONLY = pytest.mark.skipif(os.name == "nt", reason="needs POSIX file modes, links or flock")

REQUIRES_RESTART_PERMIT = pytest.mark.skipif(
    sys.platform == "win32",
    reason="the public listener cannot start on Windows without a POSIX restart permit",
)


def _settings(tmp_path: Path) -> PublicWebSettings:
    return PublicWebSettings(tmp_path / "conf" / "web-public.toml")


def _plain(path: Path, text: str, mode: int = 0o600) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(mode)


def test_no_file_means_the_page_is_off(tmp_path):
    assert _settings(tmp_path).read() is None


def test_a_platform_that_cannot_serve_the_page_refuses_before_any_file_exists(
    tmp_path, monkeypatch
):
    """Bug #1381: Windows has no `fcntl`, and no `os.fchmod` before Python 3.13."""
    monkeypatch.setattr(remote_public_web_settings, "fcntl", None)
    monkeypatch.delattr(os, "fchmod", raising=False)
    settings = _settings(tmp_path)
    with pytest.raises(PublicRouteError, match="only a node that runs Linux or macOS"):
        settings.write(NAME, staging=True)
    assert not settings.path.parent.exists()


@REQUIRES_RESTART_PERMIT
def test_write_then_read_round_trips_with_a_private_file_and_a_grant(tmp_path):
    settings = _settings(tmp_path)
    settings.write(NAME, staging=True)
    assert settings.read() == (NAME, True)
    assert settings.path.stat().st_mode & 0o777 == 0o600
    assert settings.path.with_suffix(".resume").read_bytes() == b"1"
    assert not [p for p in settings.path.parent.iterdir() if p.name.startswith(".web-public-")]


@REQUIRES_RESTART_PERMIT
def test_a_disabled_write_turns_the_page_off_and_clears_the_grant(tmp_path):
    settings = _settings(tmp_path)
    settings.write(NAME, staging=False)
    settings.write(NAME, staging=False, enabled=False)
    assert settings.read() is None
    assert settings.path.with_suffix(".resume").read_bytes() == b""


def test_a_name_that_is_not_a_host_name_is_refused_before_any_file_exists(tmp_path):
    settings = _settings(tmp_path)
    for bad in ("", "Node.Example.org", "10.0.0.1", "a b.example"):
        with pytest.raises(PublicRouteError):
            settings.write(bad, staging=False)
    assert not settings.path.parent.exists()


@REQUIRES_RESTART_PERMIT
def test_a_spent_grant_means_off_until_the_next_enable(tmp_path):
    settings = _settings(tmp_path)
    settings.write(NAME, staging=False)
    settings.path.with_suffix(".resume").write_bytes(b"")  # the service consumed it
    assert settings.read() is None
    settings.write(NAME, staging=False)
    assert settings.read() == (NAME, False)


@POSIX_ONLY
def test_an_enabled_file_without_a_grant_means_off(tmp_path):
    settings = _settings(tmp_path)
    _plain(settings.path, f'enabled = true\nname = "{NAME}"\n')
    assert settings.read() is None


@POSIX_ONLY
def test_a_running_service_that_holds_its_lock_keeps_the_page_on(tmp_path):
    import fcntl

    settings = _settings(tmp_path)
    settings.write(NAME, staging=False)
    resume = settings.path.with_suffix(".resume")
    resume.write_bytes(b"")
    with resume.open("r+b") as service:
        fcntl.flock(service, fcntl.LOCK_EX)
        assert settings.read() == (NAME, False)


@POSIX_ONLY
def test_enable_against_a_busy_permission_needs_a_verified_live_responder(tmp_path):
    import fcntl

    settings = _settings(tmp_path)
    settings.write(NAME, staging=False)
    resume = settings.path.with_suffix(".resume")
    resume.write_bytes(b"")
    with resume.open("r+b") as service:
        fcntl.flock(service, fcntl.LOCK_EX)
        with pytest.raises(PublicRouteError, match="busy"):
            settings.write(NAME, staging=True)
        assert settings.read() == (NAME, False)  # the refused write changed nothing
        settings.write(NAME, staging=True, live_responder=True)
        assert resume.read_bytes() == b""  # the spent grant is not re-issued under a live lock
        assert settings.read() == (NAME, True)


@pytest.mark.parametrize(
    "text",
    [
        "enabled = true\nname = ",
        "enabled = true\nname = 7\n",
        'enabled = true\nname = "Bad Name"\n',
        'enabled = true\nname = "10.0.0.1"\n',
        f'enabled = true\nname = "{NAME}"\nstaging = "yes"\n',
        "enabled = true\n",
    ],
)
def test_an_unparsable_or_unusable_file_raises_rather_than_guessing(tmp_path, text):
    settings = _settings(tmp_path)
    _plain(settings.path, text)
    with pytest.raises(PublicRouteError):
        settings.read()


def test_a_file_that_is_not_enabled_is_off_even_with_a_bad_name(tmp_path):
    settings = _settings(tmp_path)
    _plain(settings.path, 'enabled = false\nname = "Bad Name"\n')
    assert settings.read() is None


@POSIX_ONLY
def test_an_oversized_or_group_writable_or_linked_file_is_refused(tmp_path):
    settings = _settings(tmp_path)
    _plain(settings.path, "# " + "x" * MAX_BYTES + "\n")
    with pytest.raises(PublicRouteError, match="small plain"):
        settings.read()
    _plain(settings.path, f'enabled = true\nname = "{NAME}"\n', mode=0o620)
    with pytest.raises(PublicRouteError, match="writable by others"):
        settings.read()
    real = tmp_path / "real.toml"
    _plain(real, f'enabled = true\nname = "{NAME}"\n')
    settings.path.unlink()
    settings.path.symlink_to(real)
    with pytest.raises(PublicRouteError, match="link"):
        settings.read()


@POSIX_ONLY
@pytest.mark.parametrize("kind", ["wrong-mode", "symlink", "hardlink"])
def test_a_restart_permission_that_is_not_private_refuses_enable_and_read(tmp_path, kind):
    settings = _settings(tmp_path)
    settings.write(NAME, staging=False)
    resume = settings.path.with_suffix(".resume")
    if kind == "wrong-mode":
        resume.chmod(0o644)
    elif kind == "symlink":
        other = tmp_path / "elsewhere"
        other.write_bytes(b"1")
        resume.unlink()
        resume.symlink_to(other)
    else:
        os.link(resume, tmp_path / "second-name")
    with pytest.raises(PublicRouteError):
        settings.read()
    # A symlinked permission is refused by O_NOFOLLOW as a raw OSError (not wrapped: reported).
    with pytest.raises(OSError if kind == "symlink" else PublicRouteError):
        settings.write(NAME, staging=False)


@REQUIRES_RESTART_PERMIT
def test_the_limits_an_admin_set_survive_disable_and_enable(tmp_path):
    """Bug #1417: the file is where an admin sets the limits, and each command rewrote it whole."""
    settings = _settings(tmp_path)
    _plain(
        settings.path,
        f'enabled = true\nname = "{NAME}"\n[limits]\nconns_per_addr = 7\nws_per_account = 3\n',
    )
    limits = {"conns_per_addr": 7, "ws_per_account": 3}
    settings.turn_off()
    off = toml_reader.loads(settings.path.read_text(encoding="utf-8"))
    assert off == {"enabled": False, "name": NAME, "staging": False, "limits": limits}
    settings.write(NAME, staging=True)
    on = toml_reader.loads(settings.path.read_text(encoding="utf-8"))
    assert on == {"enabled": True, "name": NAME, "staging": True, "limits": limits}


@REQUIRES_RESTART_PERMIT
@pytest.mark.parametrize(
    "limits",
    ["limits = 7\n", '[limits]\nconns_per_addr = "7"\n', '[limits]\n"a b" = 7\n'],
)
def test_unusable_limits_stop_enable_but_never_disable(tmp_path, limits):
    settings = _settings(tmp_path)
    text = f'enabled = true\nname = "{NAME}"\n{limits}'
    _plain(settings.path, text)
    with pytest.raises(PublicRouteError, match="limits"):
        settings.write(NAME, staging=False)
    assert settings.path.read_text(encoding="utf-8") == text
    settings.turn_off()
    assert not settings.recorded_on()
