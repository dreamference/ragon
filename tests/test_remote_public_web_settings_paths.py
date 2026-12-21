"""PublicWebSettings: refusal paths of read, the restart permission and the write grant."""

import os
import sys

import pytest

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_settings import MAX_BYTES, READY, PublicWebSettings

posix = pytest.mark.skipif(sys.platform == "win32", reason="POSIX file modes and flock")


def _settings(tmp_path, text, mode=0o600):
    path = tmp_path / "web-public.toml"
    path.write_text(text, encoding="utf-8")
    path.chmod(mode)
    return PublicWebSettings(path)


def test_no_file_means_off(tmp_path):
    assert PublicWebSettings(tmp_path / "absent.toml").read() is None


@posix
def test_read_refuses_a_symlink(tmp_path):
    real = tmp_path / "real.toml"
    real.write_text('enabled = true\nname = "a.example.org"\n')
    real.chmod(0o600)
    link = tmp_path / "web-public.toml"
    link.symlink_to(real)
    with pytest.raises(PublicRouteError, match="link"):
        PublicWebSettings(link).read()


@posix
def test_read_refuses_a_file_writable_by_others(tmp_path):
    settings = _settings(tmp_path, 'enabled = true\nname = "a.example.org"\n', mode=0o666)
    with pytest.raises(PublicRouteError, match="writable by others"):
        settings.read()


def test_read_refuses_an_oversize_file(tmp_path):
    settings = _settings(tmp_path, "# " + "x" * MAX_BYTES + "\n")
    with pytest.raises(PublicRouteError):
        settings.read()


def test_read_refuses_text_that_does_not_parse(tmp_path):
    with pytest.raises(PublicRouteError, match="cannot be read"):
        _settings(tmp_path, "enabled = [").read()


def test_read_refuses_a_directory(tmp_path):
    with pytest.raises(PublicRouteError):
        PublicWebSettings(tmp_path).read()


def test_disabled_file_is_off_without_validating_the_name(tmp_path):
    assert _settings(tmp_path, 'enabled = false\nname = "!!"\n').read() is None


@pytest.mark.parametrize(
    "body",
    [
        'enabled = true\nname = "no_dot_or space"\n',
        "enabled = true\nname = 7\n",
        'enabled = true\nname = "a.example.org"\nstaging = "yes"\n',
        "enabled = true\n",
    ],
)
def test_enabled_with_an_unusable_name_or_flag_is_refused(tmp_path, body):
    with pytest.raises(PublicRouteError, match="not a usable name"):
        _settings(tmp_path, body).read()


@posix
def test_enabled_without_a_grant_is_off_and_a_write_grants_one(tmp_path):
    settings = _settings(tmp_path, 'enabled = true\nname = "a.example.org"\nstaging = true\n')
    assert settings.read() is None  # no .resume file: an idle service has no start permission
    settings.write("a.example.org", staging=True)
    assert settings.read() == ("a.example.org", True)
    permit = settings.path.with_suffix(".resume")
    assert permit.read_bytes() == READY
    assert oct(permit.stat().st_mode & 0o777) == "0o600"


@posix
def test_a_disabling_write_clears_the_grant(tmp_path):
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("a.example.org", staging=False)
    settings.write("a.example.org", staging=False, enabled=False)
    assert settings.path.with_suffix(".resume").read_bytes() == b""
    assert settings.read() is None


@posix
def test_a_permission_file_that_is_not_private_is_refused(tmp_path):
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("a.example.org", staging=False)
    settings.path.with_suffix(".resume").chmod(0o644)
    with pytest.raises(PublicRouteError, match=r"cannot check|not a private"):
        settings.read()
    with pytest.raises(PublicRouteError, match="not a private restart permission"):
        settings.write("a.example.org", staging=False)


@posix
def test_a_permission_file_with_a_second_link_is_refused(tmp_path):
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("a.example.org", staging=False)
    os.link(settings.path.with_suffix(".resume"), tmp_path / "other")
    with pytest.raises(PublicRouteError, match="not a private restart permission"):
        settings.write("a.example.org", staging=False)


@posix
def test_a_running_service_holds_the_lock_so_read_stays_on_and_write_waits(tmp_path):
    import fcntl

    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("a.example.org", staging=False)
    with settings._permit(create=False) as service:
        fcntl.flock(service, fcntl.LOCK_EX | fcntl.LOCK_NB)
        assert settings.read() == ("a.example.org", False)  # the lock marks a running service
        with pytest.raises(PublicRouteError, match="busy"):
            settings.write("b.example.org", staging=False)
        assert settings.read() == ("a.example.org", False)  # a refused write changed nothing
        settings.write("b.example.org", staging=False, live_responder=True)
        assert settings.read() == ("b.example.org", False)


def test_write_refuses_a_name_that_is_not_a_host_name(tmp_path):
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    with pytest.raises(PublicRouteError, match="not a usable public name"):
        settings.write('x"\nenabled = true', staging=False)
    assert list(tmp_path.iterdir()) == []


@posix
def test_a_failed_publish_leaves_no_temporary_file(tmp_path):
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("a.example.org", staging=False)
    settings.path.with_suffix(".resume").chmod(0o644)
    with pytest.raises(PublicRouteError):
        settings.write("b.example.org", staging=False)
    assert sorted(p.name for p in tmp_path.iterdir()) == ["web-public.resume", "web-public.toml"]
    assert "a.example.org" in settings.path.read_text()
