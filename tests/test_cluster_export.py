"""What `ragon-admin node archive export` writes, and when it refuses to (tracker #1115)."""

import errno
import os
import shutil
import sys
import tarfile
from pathlib import Path

import pytest

from dreamference.accounts import accounts_home
from dreamference.node import cluster_export
from dreamference.node.cluster_archive import ClusterArchive
from dreamference.node.cluster_export import PARTIAL
from dreamference.node.node_settings import NodeSettings
from tests.test_cluster_role import NEW_PRIMARY, OLD_PRIMARY, _cli, _primary, killed_while_joining

__all__ = ["killed_while_joining"]

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="an archive's homes are on Linux")
LONG = "thread-" + "n" * 120 + ".jsonl"


@pytest.fixture
def archive():
    """A node that was a primary with one person; returns the archive and the person's id."""
    folder = _primary()
    with ClusterArchive.aside("join") as kept:
        NodeSettings.set_pinned_primary(NEW_PRIMARY)
    return kept, folder.name


@pytest.fixture
def home(archive, tmp_path, monkeypatch):
    """The home of that person in the folder of all homes, and a stand-in for `sudo` that runs the command."""
    homes = tmp_path / "homes"
    monkeypatch.setattr(accounts_home, "HOMES", str(homes))
    mine = homes / accounts_home.AccountsHome.short_id(archive[1])
    (mine / ".ragon").mkdir(parents=True)
    (mine / ".ragon" / LONG).write_text("what was said")
    os.link(mine / ".ragon" / LONG, mine / "second-name")
    (homes / "someoneelse1").mkdir()
    tools = tmp_path / "tools"
    tools.mkdir()
    (tools / "as-root").write_text('#!/bin/sh\necho "$@" >> "$0.asked"\nexec "$@"\n')
    (tools / "as-root").chmod(0o755)
    assert cluster_export.AS_ROOT == ("sudo",)
    monkeypatch.setattr(cluster_export, "AS_ROOT", (str(tools / "as-root"),))
    monkeypatch.setattr(os, "geteuid", lambda: 1000)
    return mine


def _export(out, *more):
    return _cli("archive", "export", "--out", str(out), *more)


@pytest.mark.parametrize("form", ["gnu", "posix"])
def test_the_homes_of_further_accounts_are_in_the_export(home, tmp_path, form):
    """Whatever format the system's `tar` writes: a long name comes in another way in each."""
    root = tmp_path / "tools" / "as-root"
    if form == "gnu" and sys.platform == "darwin":
        form = "gnutar"  # what Apple's tar calls it
    root.write_text(f'#!/bin/sh\necho "$@" >> "$0.asked"\nshift\nexec tar --format={form} "$@"\n')
    out = tmp_path / "export.tar.gz"
    assert _export(out) == 0
    with tarfile.open(out) as tar:
        names = tar.getnames()
        assert tar.extractfile(f"homes/{home.name}/.ragon/{LONG}").read() == b"what was said"
        assert tar.extractfile(f"homes/{home.name}/second-name").read() == b"what was said"
    assert not [name for name in names if "someoneelse1" in name]
    assert (home / ".ragon" / LONG).exists(), "the home itself stays"
    assert (tmp_path / "tools" / "as-root.asked").read_text().startswith("tar --create")
    assert f"{home.name}\n" in (tmp_path / "tools" / "as-root.asked").read_text()


@pytest.mark.parametrize(
    "script", ["exit 1", 'shift 3; tar -c -f - "$@" | head -c 700; kill -9 $$', '"$@"; exit 2']
)
def test_homes_that_cannot_be_read_refuse_the_export(home, tmp_path, capsys, script):
    (tmp_path / "tools" / "as-root").write_text(f"#!/bin/sh\n{script}\n")
    out = tmp_path / "export.tar.gz"
    assert _export(out) == 1
    said = capsys.readouterr().out
    assert "homes of ada" in said and "--without-homes" in said
    assert not out.exists() and not list(tmp_path.glob(".export*"))


def test_an_export_without_homes_says_whose_are_missing(home, tmp_path, capsys):
    (tmp_path / "tools" / "as-root").write_text("#!/bin/sh\nexit 1\n")
    out = tmp_path / "export.tar.gz"
    assert _export(out, "--without-homes") == 0
    assert "Not in it, as you asked: the homes of ada" in capsys.readouterr().out
    with tarfile.open(out) as tar:
        assert not [name for name in tar.getnames() if name.startswith("homes")]


@pytest.mark.parametrize("item", ["accounts", "users"])
def test_an_archive_that_lacks_something_is_not_exported(archive, tmp_path, capsys, item):
    kept, _ = archive
    shutil.move(kept / item, tmp_path / "elsewhere")
    out = tmp_path / "export.tar.gz"
    assert _export(out) == 1 and not out.exists()
    said = capsys.readouterr().out
    assert "nothing was exported" in said and f"/{item} is not in" in said
    assert _cli("archive", "list") == 0
    assert "not complete" in capsys.readouterr().out


def test_an_export_after_a_killed_join_puts_the_accounts_back(
    killed_while_joining,
    tmp_path,
    capsys,
):
    folder = _primary()
    killed_while_joining()
    out = tmp_path / "export.tar.gz"
    assert _export(out) == 1 and not out.exists()
    said = capsys.readouterr().out
    assert "back in place" in said and "no archive" in said
    assert (folder / "notes.txt").exists() and NodeSettings.role() == "primary"


def test_a_move_cut_off_before_another_command_chose_a_primary_is_finished(monkeypatch, tmp_path):
    folder = _primary()
    rename = Path.rename

    def killed(self, target):
        if self.name == "users":
            raise KeyboardInterrupt
        return rename(self, target)

    # `_put_aside` undoes the move for an error of the disk only; so nothing after this runs.
    monkeypatch.setattr(Path, "rename", killed)
    from dreamference.node.cluster_role_before import ClusterRoleBefore

    with pytest.raises(KeyboardInterrupt):
        ClusterArchive._put_aside("join", ClusterRoleBefore(None, True))
    monkeypatch.setattr(Path, "rename", rename)
    NodeSettings.set_pinned_primary(OLD_PRIMARY)  # `ragon-admin node primary <id>`
    out = tmp_path / "export.tar.gz"
    assert _export(out) == 0
    with tarfile.open(out) as tar:
        assert f"users/{folder.name}/notes.txt" in tar.getnames()


def test_what_a_killed_export_left_is_replaced_and_a_file_that_is_there_is_not(archive, tmp_path):
    out = tmp_path / "export.tar.gz"
    partial = out.with_name(PARTIAL.format(out.name))
    partial.write_bytes(b"half")
    assert _export(out) == 0 and not partial.exists()
    whole = out.read_bytes()
    assert _export(out) == 1 and out.read_bytes() == whole


def test_a_disk_without_hard_links_gets_the_file_too(archive, tmp_path, monkeypatch):
    def none(*_, **__):
        raise OSError(errno.EPERM, "Operation not permitted")

    monkeypatch.setattr(os, "link", none)
    out = tmp_path / "export.tar.gz"
    assert _export(out) == 0 and tarfile.is_tarfile(out)
    assert sorted(path.name for path in tmp_path.glob("*export*")) == [out.name]


def test_a_file_made_during_the_export_is_not_replaced(archive, tmp_path, monkeypatch):
    out = tmp_path / "export.tar.gz"
    monkeypatch.setattr(
        tarfile.TarFile, "add", lambda *_, **__: out.write_text("made by someone else")
    )
    assert _export(out) == 1 and out.read_text() == "made by someone else"
