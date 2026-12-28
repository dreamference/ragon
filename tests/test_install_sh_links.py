"""install.sh and links in the folder it installs into.

RAGON_INSTALL_DIR can be a folder that holds other things too. What a link there leads to is not Ragon's:
the install replaces the link, leaves it, or refuses, and never writes through it (trackers #2615, #2921).
"""

# ruff: noqa: F811 (the fixtures of test_release_install)
import os
import sys

import pytest

from tests.test_release_install import (  # noqa: F401 (fixtures)
    binaries,
    linux_release,
    mac_release,
    release_keys,
    release_server,
    run_install,
)

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="install.sh is for Linux and macOS")

THEIRS = "4.2.0\n"


@pytest.fixture
def shared(tmp_path):
    """An install folder of a person's choice, beside a file that is theirs."""
    folder = tmp_path / "shared"
    (folder / "bin").mkdir(parents=True)
    (tmp_path / "theirs").write_text(THEIRS)
    return folder


def install(tmp_path, server, *options, **kwargs):
    env = {"RAGON_INSTALL_DIR": str(tmp_path / "shared")}
    home = tmp_path / "home"
    home.mkdir(exist_ok=True)
    return run_install(home, server, "--role", "client", *options, env_extra=env, **kwargs)


def works(shared):
    return "ragon from the release" in (shared / "bin/ragon").read_text()


@pytest.mark.parametrize("target", ["theirs", "gone"])
def test_a_linked_version_stays_with_what_it_leads_to(tmp_path, release_server, shared, target):
    version = shared / "VERSION"
    version.symlink_to(tmp_path / target)
    result = install(tmp_path, release_server(binaries()))
    assert result.returncode == 0, result.stdout + result.stderr
    assert works(shared)
    assert (tmp_path / "theirs").read_text() == THEIRS
    assert version.is_symlink() and not (tmp_path / "gone").exists()
    # Not noted as Ragon's, so an uninstall leaves it; and said.
    record = (shared / "ragon-install-record").read_text()
    assert "\tbin/ragon\n" in record and "\tVERSION\n" not in record
    assert f"{version} is a link" in result.stdout


def test_a_version_with_a_second_name_is_replaced_not_written_into(
    tmp_path, release_server, shared
):
    os.link(tmp_path / "theirs", shared / "VERSION")
    result = install(tmp_path, release_server(binaries()))
    assert result.returncode == 0, result.stdout + result.stderr
    assert (shared / "VERSION").read_text() == "v9.9.9\n"
    # As with the install record (#4327), the new file has the rights of the one it replaces.
    assert (shared / "VERSION").stat().st_mode == (tmp_path / "theirs").stat().st_mode
    assert (tmp_path / "theirs").read_text() == THEIRS


@pytest.mark.parametrize("system", ["Linux", "Darwin"])
def test_a_linked_record_of_the_app_is_replaced_not_written_through(
    tmp_path,
    release_server,
    shared,
    system,
):
    (shared / "desktop-app").symlink_to(tmp_path / "theirs")
    assets, machine = (linux_release(), {})
    if system == "Darwin":
        assets, machine = mac_release(), {"uname_s": "Darwin", "uname_m": "arm64"}
    result = install(tmp_path, release_server(assets), **machine)
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / "theirs").read_text() == THEIRS
    record = shared / "desktop-app"
    assert not record.is_symlink()
    lines = record.read_text().splitlines()
    assert lines[0].startswith("path=") and lines[1:] == ["version=v9.9.9"]


def test_a_link_at_the_name_of_a_file_that_is_being_placed_is_not_followed(
    tmp_path,
    release_server,
    shared,
):
    folder = tmp_path / "their-folder"
    folder.mkdir()
    (shared / "bin/.ragon.new").symlink_to(folder)
    result = install(tmp_path, release_server(binaries()))
    assert result.returncode == 0, result.stdout + result.stderr
    assert list(folder.iterdir()) == []
    assert not (shared / "bin/ragon").is_symlink() and works(shared)


@pytest.mark.parametrize("linked", [False, True])
def test_a_folder_at_the_name_of_a_program_is_refused_before_anything(
    tmp_path,
    release_server,
    shared,
    linked,
):
    folder = tmp_path / "their-folder" if linked else shared / "bin/ragon"
    folder.mkdir()
    if linked:
        (shared / "bin/ragon").symlink_to(folder)
    server = release_server(binaries())
    result = install(tmp_path, server)
    assert result.returncode == 1
    assert f"{shared}/bin/ragon is a folder" in result.stderr
    assert "Nothing was" in result.stderr
    assert list(folder.iterdir()) == []
    assert [path.name for path in shared.rglob("*")] == ["bin", "ragon"]
    assert server.requests == []


def test_a_folder_at_the_name_of_a_program_the_release_does_not_carry_stays(
    tmp_path,
    release_server,
    shared,
):
    (shared / "bin/ragon-rescue").mkdir()
    result = install(tmp_path, release_server(binaries()))
    assert result.returncode == 0, result.stdout + result.stderr
    assert works(shared)
    assert list((shared / "bin/ragon-rescue").iterdir()) == []


def test_a_folder_at_the_name_of_an_optional_program_of_the_release_is_refused_before_any_write(
    tmp_path,
    release_server,
    shared,
):
    (shared / "bin/ragon-rescue").mkdir()
    names = ("ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-rescue")
    result = install(tmp_path, release_server(binaries(names)))
    assert result.returncode == 1, result.stdout + result.stderr
    assert f"{shared}/bin/ragon-rescue is a folder" in result.stderr
    assert "Nothing was installed" in result.stderr
    assert sorted(path.name for path in shared.rglob("*")) == ["bin", "ragon-rescue"]


def test_a_linked_bin_folder_goes_on_working(tmp_path, release_server, shared):
    """A person who keeps the programs on another disk: that worked before, and it is their own link."""
    (shared / "bin").rmdir()
    (tmp_path / "disk").mkdir()
    (shared / "bin").symlink_to(tmp_path / "disk")
    for _ in range(2):
        result = install(tmp_path, release_server(binaries()))
        assert result.returncode == 0, result.stdout + result.stderr
    assert (shared / "bin").is_symlink() and works(shared)
    assert (tmp_path / "disk/ragon").is_file()
    assert (shared / "VERSION").read_text() == "v9.9.9\n"


def test_a_bin_that_leads_nowhere_is_refused_before_the_download(tmp_path, release_server, shared):
    (shared / "bin").rmdir()
    (shared / "bin").symlink_to(tmp_path / "gone")
    server = release_server(binaries())
    result = install(tmp_path, server)
    assert result.returncode == 1
    assert f"{shared}/bin is a link to a folder that is not there" in result.stderr
    assert "Nothing was" in result.stderr
    assert server.requests == []
    assert not (tmp_path / "gone").exists()
    assert [path.name for path in shared.iterdir()] == ["bin"]
