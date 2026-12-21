"""PublicWebSettings: reading refusals, the restart permission and the atomic write."""

from pathlib import Path

import pytest

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_settings import MAX_BYTES, PublicWebSettings

try:
    import fcntl
except ImportError:  # Windows has no fcntl: the restart permission is POSIX only
    fcntl = None  # type: ignore[assignment]

pytestmark = pytest.mark.skipif(fcntl is None, reason="POSIX restart permissions and file modes")


def _settings(tmp_path: Path) -> PublicWebSettings:
    return PublicWebSettings(tmp_path / "web-public.toml")


def _raw(settings: PublicWebSettings, text: str, mode: int = 0o600) -> None:
    settings.path.write_text(text, encoding="utf-8")
    settings.path.chmod(mode)


def test_missing_file_reads_as_off(tmp_path: Path) -> None:
    assert _settings(tmp_path).read() is None


def test_write_then_read_round_trips_with_a_fresh_grant(tmp_path: Path) -> None:
    s = _settings(tmp_path)
    s.write("node.example.org", staging=True)
    assert s.read() == ("node.example.org", True)
    assert oct(s.path.stat().st_mode & 0o777) == "0o600"
    assert not [p for p in tmp_path.iterdir() if p.name.startswith(".web-public-")]


def test_disabled_write_grants_no_start(tmp_path: Path) -> None:
    s = _settings(tmp_path)
    s.write("node.example.org", staging=False, enabled=False)
    assert s.read() is None
    assert s.path.with_suffix(".resume").read_bytes() == b""  # no fresh grant was issued
    s.write("node.example.org", staging=False, enabled=True)
    assert s.read() == ("node.example.org", False)


def test_spent_grant_is_not_reissued_while_idle_without_enable(tmp_path: Path) -> None:
    s = _settings(tmp_path)
    s.write("node.example.org", staging=False)
    s.path.with_suffix(".resume").write_bytes(b"")  # the service consumed it
    assert s.read() is None


def test_busy_permission_refuses_unless_a_live_responder_is_verified(tmp_path: Path) -> None:
    s = _settings(tmp_path)
    s.write("node.example.org", staging=False)
    with s._permit(create=False) as holder:
        holder.truncate(0)  # the running service spent its grant
        fcntl.flock(holder, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with pytest.raises(PublicRouteError, match="busy"):
            s.write("other.example.org", staging=False)
        assert s.read() == ("node.example.org", False)  # file untouched, held lock => authorized
        s.write("other.example.org", staging=True, live_responder=True)
        assert s.read() == ("other.example.org", True)
        holder.seek(0)
        assert holder.read(2) == b""  # no new grant while the service owns the spent one


@pytest.mark.parametrize("name", ["", "has space", "a/b", "-x"])
def test_write_refuses_names_that_are_not_host_names(tmp_path: Path, name: str) -> None:
    s = _settings(tmp_path)
    with pytest.raises(PublicRouteError):
        s.write(name, staging=False)
    assert not s.path.exists()


def test_read_refuses_group_writable_oversized_and_linked_files(tmp_path: Path) -> None:
    s = _settings(tmp_path)
    _raw(s, 'enabled = true\nname = "a.example.org"\n', mode=0o620)
    with pytest.raises(PublicRouteError, match="writable by others"):
        s.read()
    _raw(s, "#" * (MAX_BYTES + 1))
    with pytest.raises(PublicRouteError, match="small plain file"):
        s.read()
    target = tmp_path / "real.toml"
    target.write_text('enabled = true\nname = "a.example.org"\n')
    link = tmp_path / "link.toml"
    link.symlink_to(target)
    with pytest.raises(PublicRouteError, match="link"):
        PublicWebSettings(link).read()


@pytest.mark.parametrize(
    "text",
    [
        "not toml [",
        "enabled = true\nname = 7\n",
        'enabled = true\nname = "a.example.org"\nstaging = "yes"\n',
        'enabled = true\nname = "bad name"\n',
    ],
)
def test_read_refuses_unparsable_or_unusable_content(tmp_path: Path, text: str) -> None:
    s = _settings(tmp_path)
    _raw(s, text)
    with pytest.raises(PublicRouteError):
        s.read()


def test_enabled_must_be_exactly_true(tmp_path: Path) -> None:
    s = _settings(tmp_path)
    _raw(s, 'enabled = "true"\nname = 7\n')
    assert s.read() is None


def test_permission_file_that_is_not_private_is_refused(tmp_path: Path) -> None:
    s = _settings(tmp_path)
    s.write("node.example.org", staging=False)
    resume = s.path.with_suffix(".resume")
    resume.chmod(0o666)
    with pytest.raises(PublicRouteError, match="not a private restart permission"):
        s.read()
