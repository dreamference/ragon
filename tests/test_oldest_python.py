"""The package works on the oldest Python it accepts (`python_requires` in setup.py), not only on 3.12.

`ruff` and `mypy` read the code as that version (pyproject.toml), so newer syntax and newer standard
library calls are findings of the two code-standard ratchets.
"""

import os
import re
import shutil
import sys
import tomllib
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.cli import code_index_setup
from dreamference.cli.code_index_setup import CodeIndexSetup
from dreamference.link_or_copy import JUNCTION_TAG, is_junction, is_link
from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remove_tree import remove_tree

ROOT = Path(__file__).resolve().parent.parent
SECRET = "ab" * 32


@pytest.fixture
def no_is_junction(monkeypatch):
    """`Path` as Python 3.11 has it."""
    monkeypatch.delattr(Path, "is_junction", raising=False)


def _make_junction(monkeypatch, junction: Path) -> None:
    """Lets `junction`, an ordinary folder, look like a directory junction to `os.lstat`."""
    real = os.lstat

    def lstat(path, *args, **kwargs):
        found = real(path, *args, **kwargs)
        if Path(path) != junction:
            return found
        return SimpleNamespace(st_mode=found.st_mode, st_reparse_tag=JUNCTION_TAG)

    monkeypatch.setattr(os, "lstat", lstat)


def test_code_setup_records_no_toolchains_without_is_junction(
    tmp_path, monkeypatch, no_is_junction
):
    monkeypatch.setattr(code_index_setup, "INDEXERS_DIR", str(tmp_path))
    (tmp_path / "go").symlink_to(tmp_path / "gone")
    CodeIndexSetup.record_toolchains({})
    assert not os.path.lexists(tmp_path / "go")


def test_a_junction_is_a_link_without_is_junction(tmp_path, monkeypatch, no_is_junction):
    junction, folder = tmp_path / "junction", tmp_path / "folder"
    junction.mkdir()
    folder.mkdir()
    _make_junction(monkeypatch, junction)
    assert is_link(junction)
    assert not is_link(folder)
    assert not is_link(tmp_path / "missing")


@pytest.mark.skipif(sys.platform != "win32", reason="only Windows has directory junctions")
def test_a_real_junction_is_recognised(tmp_path, no_is_junction):
    import _winapi

    (tmp_path / "target").mkdir()
    _winapi.CreateJunction(str(tmp_path / "target"), str(tmp_path / "junction"))
    assert is_junction(tmp_path / "junction")
    assert not is_junction(tmp_path / "target")


def test_the_route_secret_is_written_without_is_junction(tmp_path, monkeypatch, no_is_junction):
    monkeypatch.setattr(os, "supports_dir_fd", set())
    path = tmp_path / "private" / "route-secret"
    monkeypatch.setattr(RemotePublicRoute, "route_secret_path", classmethod(lambda _: path))
    assert RemotePublicRoute.write_route_secret(SECRET)
    assert path.read_text() == SECRET + "\n"

    path.unlink()
    _make_junction(monkeypatch, path.parent)
    assert not RemotePublicRoute.write_route_secret(SECRET)
    assert not path.exists()


def test_remove_tree_tells_the_exception_on_either_python(tmp_path, monkeypatch):
    real = shutil.rmtree
    keywords = []

    def rmtree(folder, **handler):
        keywords.append(*handler)
        real(folder, **handler)

    monkeypatch.setattr(shutil, "rmtree", rmtree)
    for version in (sys.version_info, (3, 11)):
        monkeypatch.setattr(sys, "version_info", version)
        told = []
        remove_tree(tmp_path / "missing", lambda _, target, error, told=told: told.append(error))
        assert told
        assert all(isinstance(error, FileNotFoundError) for error in told)
    assert keywords[-1] == "onerror"


def test_the_code_standard_reads_the_oldest_python_the_package_accepts():
    oldest = re.search(r'python_requires=">=3\.(\d+)"', (ROOT / "setup.py").read_text("utf-8"))
    tools = tomllib.loads((ROOT / "pyproject.toml").read_text("utf-8"))["tool"]
    assert oldest
    assert tools["ruff"]["target-version"] == f"py3{oldest[1]}"
    assert tools["mypy"]["python_version"] == f"3.{oldest[1]}"
