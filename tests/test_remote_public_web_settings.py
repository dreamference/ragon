"""PublicWebSettings: the node's public-page file, its restart permission and its refusals."""

import os
import stat
from pathlib import Path

import pytest

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_settings import MAX_BYTES, PublicWebSettings

pytestmark = pytest.mark.skipif(os.name != "posix", reason="restart permission needs flock")


def _plain(path: Path, text: str, mode: int = 0o600) -> None:
    path.write_text(text, encoding="utf-8")
    path.chmod(mode)


def test_write_then_read_round_trips_with_a_private_file(tmp_path: Path) -> None:
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("node.example.org", staging=True)
    assert settings.read() == ("node.example.org", True)
    assert stat.S_IMODE(settings.path.stat().st_mode) == 0o600
    assert settings.path.with_suffix(".resume").read_bytes() == b"1"


def test_a_missing_file_reads_as_off(tmp_path: Path) -> None:
    assert PublicWebSettings(tmp_path / "web-public.toml").read() is None


def test_disabling_leaves_the_page_off_and_grants_no_start(tmp_path: Path) -> None:
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("node.example.org", staging=False)
    settings.write("node.example.org", staging=False, enabled=False)
    assert settings.read() is None
    assert settings.path.with_suffix(".resume").read_bytes() == b""


def test_a_spent_grant_means_off_until_enable_again(tmp_path: Path) -> None:
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("node.example.org", staging=False)
    settings.path.with_suffix(".resume").write_bytes(b"")
    assert settings.read() is None
    settings.write("node.example.org", staging=False)
    assert settings.read() == ("node.example.org", False)


def test_a_name_that_is_not_a_host_name_is_refused_and_nothing_is_written(tmp_path: Path) -> None:
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    for bad in ("", "Node.Example.org", "10.0.0.1", "a b.example", "x" * 300):
        with pytest.raises(PublicRouteError, match="not a usable public name"):
            settings.write(bad, staging=False)
    assert not settings.path.exists()


def test_write_is_refused_while_a_service_holds_the_grant_unless_it_is_live(tmp_path: Path) -> None:
    import fcntl

    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("node.example.org", staging=False)
    with settings._permit(create=False) as held:
        fcntl.flock(held, fcntl.LOCK_SH | fcntl.LOCK_NB)
        with pytest.raises(PublicRouteError, match="busy"):
            settings.write("other.example.org", staging=False)
        assert settings.read() == ("node.example.org", False)
        settings.write("other.example.org", staging=True, live_responder=True)
    assert settings.path.read_text(encoding="utf-8").count("other.example.org") == 1


@pytest.mark.parametrize(
    ("text", "mode", "message"),
    [
        ("enabled = true\n", 0o666, "writable by others"),
        ("enabled = true\n" + "# x\n" * MAX_BYTES, 0o600, "small plain file"),
        ("enabled = [", 0o600, "cannot be read"),
        ('enabled = true\nname = "Bad_Name"\n', 0o600, "usable name"),
        ('enabled = true\nname = "a.example"\nstaging = "yes"\n', 0o600, "usable name"),
        ("enabled = true\nname = 5\n", 0o600, "usable name"),
    ],
)
def test_a_file_that_is_not_ours_or_does_not_parse_is_refused(
    tmp_path: Path, text: str, mode: int, message: str
) -> None:
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    _plain(settings.path, text, mode)
    with pytest.raises(PublicRouteError, match=message):
        settings.read()


def test_a_link_is_refused_and_a_not_enabled_file_reads_as_off(tmp_path: Path) -> None:
    real = tmp_path / "real.toml"
    _plain(real, 'enabled = true\nname = "a.example"\n')
    link = tmp_path / "web-public.toml"
    link.symlink_to(real)
    with pytest.raises(PublicRouteError, match="link"):
        PublicWebSettings(link).read()
    off = PublicWebSettings(tmp_path / "off.toml")
    _plain(off.path, 'enabled = false\nname = "Bad Name"\n')
    assert off.read() is None


def test_a_resume_file_that_is_a_link_or_shared_is_not_a_private_permission(tmp_path: Path) -> None:
    settings = PublicWebSettings(tmp_path / "web-public.toml")
    settings.write("node.example.org", staging=False)
    resume = settings.path.with_suffix(".resume")
    resume.chmod(0o644)
    with pytest.raises(PublicRouteError, match="cannot check|not a private"):
        settings.read()
    resume.unlink()
    resume.symlink_to(tmp_path / "elsewhere")
    with pytest.raises(PublicRouteError):
        settings.read()
