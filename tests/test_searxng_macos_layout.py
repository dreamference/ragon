"""Tests for the packed SearXNG bundle layout check (SIDECARS SC6, M4)."""

import os
from pathlib import Path

import pytest

from dreamference.chat.searxng_macos_layout import Layout
from dreamference.chat.searxng_macos_layout_error import LayoutError


def _bundle(root: Path, *, searx: bool = True, python: bool = True) -> None:
    if python:
        py = root / "python" / "bin" / "python3"
        py.parent.mkdir(parents=True)
        py.write_text("#!/bin/sh\n")
        py.chmod(0o755)
    if searx:
        web = root / "python" / "lib" / "python3.12" / "site-packages" / "searx" / "webapp.py"
        web.parent.mkdir(parents=True)
        web.write_text("")


def test_a_complete_bundle_passes(tmp_path: Path) -> None:
    _bundle(tmp_path)
    layout = Layout(tmp_path)
    assert layout.check() == tmp_path / "python/bin/python3"
    assert len(layout.site_packages()) == 1


def test_relative_root_is_refused() -> None:
    with pytest.raises(LayoutError, match="absolute"):
        Layout(Path("bundle")).check()


def test_missing_interpreter(tmp_path: Path) -> None:
    _bundle(tmp_path, python=False)
    with pytest.raises(LayoutError, match="no packed interpreter"):
        Layout(tmp_path).check()


def test_interpreter_linked_outside_bundle(tmp_path: Path) -> None:
    bundle = tmp_path / "bundle"
    _bundle(bundle)
    py = bundle / "python/bin/python3"
    outside = tmp_path / "system-python"
    outside.write_text("")
    outside.chmod(0o755)
    py.unlink()
    py.symlink_to(outside)
    with pytest.raises(LayoutError, match="outside the bundle"):
        Layout(bundle).check()


def test_link_inside_bundle_is_fine(tmp_path: Path) -> None:
    _bundle(tmp_path)
    real = tmp_path / "python/bin/python3.12"
    py = tmp_path / "python/bin/python3"
    py.rename(real)
    py.symlink_to(real.name)
    assert Layout(tmp_path).check() == py


@pytest.mark.skipif(
    not hasattr(os, "geteuid") or os.geteuid() == 0, reason="root can execute anything"
)
def test_not_executable(tmp_path: Path) -> None:
    _bundle(tmp_path)
    (tmp_path / "python/bin/python3").chmod(0o644)
    with pytest.raises(LayoutError, match="not executable"):
        Layout(tmp_path).check()


def test_searx_missing_or_without_webapp(tmp_path: Path) -> None:
    _bundle(tmp_path, searx=False)
    with pytest.raises(LayoutError, match="SearXNG is not installed"):
        Layout(tmp_path).check()
    pkg = tmp_path / "python/lib/python3.12/site-packages/searx"
    pkg.mkdir(parents=True)
    with pytest.raises(LayoutError, match="SearXNG is not installed"):
        Layout(tmp_path).check()
