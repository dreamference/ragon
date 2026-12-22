"""The node's public-page settings file: parsing limits, ownership checks and the restart grant."""

import os
import sys

import pytest

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_settings import MAX_BYTES, PublicWebSettings

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes and flock")
NAME = "node.example.org"


@pytest.fixture
def settings(tmp_path):
    return PublicWebSettings(tmp_path / "web-public.toml")


def _raw(settings, text, mode=0o600):
    settings.path.write_text(text)
    settings.path.chmod(mode)


def test_a_missing_file_means_off(settings):
    assert settings.read() is None


def test_write_then_read_round_trips_with_a_fresh_grant(settings):
    settings.write(NAME, staging=True)
    assert settings.path.stat().st_mode & 0o777 == 0o600
    assert settings.read() == (NAME, True)


def test_a_disabled_file_reads_as_off(settings):
    settings.write(NAME, staging=False, enabled=False)
    assert settings.read() is None


def test_an_enabled_file_without_a_grant_reads_as_off(settings):
    _raw(settings, f'enabled = true\nname = "{NAME}"\nstaging = false\n')
    assert settings.read() is None


def test_a_spent_grant_is_not_reissued_by_a_second_write(settings):
    import fcntl

    settings.write(NAME, staging=False)
    assert settings.read() == (NAME, False)
    with settings._permit(create=False) as held:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        held.truncate(0)  # the running service consumed the grant and holds the lock
        settings.write(NAME, staging=True, live_responder=True)
        assert settings.read() == (NAME, True)  # readable while the service holds the lock
    assert settings.read() is None  # released with the grant spent: no reissue


@pytest.mark.parametrize(
    "text",
    [
        "enabled = true\nname = 5\n",
        'enabled = true\nname = "node.example.org"\nstaging = "yes"\n',
        'enabled = true\nname = "not a host"\n',
        "enabled = [",
    ],
)
def test_a_file_that_does_not_parse_or_validate_is_an_error(settings, text):
    _raw(settings, text)
    with pytest.raises(PublicRouteError):
        settings.read()


def test_a_file_over_the_limit_is_an_error(settings):
    _raw(settings, "# " + "x" * MAX_BYTES + "\n")
    with pytest.raises(PublicRouteError, match="small plain file"):
        settings.read()


def test_a_group_writable_file_is_an_error(settings):
    _raw(settings, f'enabled = true\nname = "{NAME}"\n', mode=0o660)
    with pytest.raises(PublicRouteError, match="writable by others"):
        settings.read()


def test_a_symlink_is_an_error(settings, tmp_path):
    target = tmp_path / "elsewhere.toml"
    target.write_text("enabled = false\n")
    os.symlink(target, settings.path)
    with pytest.raises(PublicRouteError, match="link"):
        settings.read()


def test_write_refuses_a_name_that_is_not_a_host_name(settings):
    with pytest.raises(PublicRouteError, match="not a usable public name"):
        settings.write("bad name;", staging=False)
    assert not settings.path.exists()


def test_a_busy_permission_refuses_a_write_unless_a_responder_is_live(settings):
    import fcntl

    settings.write(NAME, staging=False)
    with settings._permit(create=False) as held:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with pytest.raises(PublicRouteError, match="busy"):
            settings.write(NAME, staging=False)
        settings.write(NAME, staging=True, live_responder=True)
    assert settings.read() == (NAME, True)
