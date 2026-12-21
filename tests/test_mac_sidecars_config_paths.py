"""Error paths of the macOS sidecar installer's config reads (SIDECARS M1)."""

import os
import plistlib
import sys
from pathlib import Path

import pytest

from dreamference.chat import mac_sidecars, searxng_macos
from dreamference.chat.mac_sidecars import GIB, IMAGES, SEARXNG

MACOS_CONFIG_IO = pytest.mark.skipif(
    sys.platform == "win32", reason="macOS sidecar config I/O requires POSIX open flags and modes"
)


def _write(directory: Path, name: str, doc: object) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{mac_sidecars._label(name)}.plist").write_bytes(plistlib.dumps(doc))


@pytest.fixture
def daemons(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    directory = tmp_path / "daemons"
    monkeypatch.setattr(mac_sidecars, "LAUNCH_DAEMONS", directory)
    return directory


@MACOS_CONFIG_IO
def test_installed_limit_reads_the_key_of_each_daemon(daemons: Path) -> None:
    _write(
        daemons,
        IMAGES,
        {"Label": mac_sidecars._label(IMAGES), "HardResourceLimits": {"ResidentSetSize": 3 * GIB}},
    )
    _write(
        daemons,
        SEARXNG,
        {"Label": mac_sidecars._label(SEARXNG), "HardResourceLimits": {"Data": 2 * GIB}},
    )
    assert mac_sidecars._installed_limit(IMAGES) == 3 * GIB
    assert mac_sidecars._installed_limit(SEARXNG) == 2 * GIB


@MACOS_CONFIG_IO
@pytest.mark.parametrize(
    "doc",
    [
        {"Label": "someone.else", "HardResourceLimits": {"ResidentSetSize": GIB}},
        {"Label": "{label}", "HardResourceLimits": {"Data": GIB}},
        {"Label": "{label}", "HardResourceLimits": {"ResidentSetSize": 0}},
        {"Label": "{label}", "HardResourceLimits": {"ResidentSetSize": True}},
        {"Label": "{label}", "HardResourceLimits": {"ResidentSetSize": 17 * GIB}},
        {"Label": "{label}", "HardResourceLimits": []},
        {"Label": "{label}"},
    ],
)
def test_an_untrusted_installed_limit_reads_as_unknown(daemons: Path, doc: dict) -> None:
    label = mac_sidecars._label(IMAGES)
    _write(daemons, IMAGES, {k: (label if v == "{label}" else v) for k, v in doc.items()})
    assert mac_sidecars._installed_limit(IMAGES) is None


@MACOS_CONFIG_IO
def test_missing_or_garbage_plist_reads_as_unknown(daemons: Path) -> None:
    assert mac_sidecars._installed_limit(IMAGES) is None
    daemons.mkdir(parents=True)
    (daemons / f"{mac_sidecars._label(IMAGES)}.plist").write_bytes(b"<plist><dict>")
    assert mac_sidecars._installed_limit(IMAGES) is None


def test_read_config_refuses_a_fifo_without_blocking(tmp_path: Path) -> None:
    fifo = tmp_path / "settings.yml"
    os.mkfifo(fifo)
    with pytest.raises(ValueError, match="regular file"):
        mac_sidecars._read_config(fifo)


@MACOS_CONFIG_IO
def test_read_config_accepts_the_limit_exactly_and_refuses_one_over(tmp_path: Path) -> None:
    path = tmp_path / "c"
    path.write_bytes(b"x" * mac_sidecars.MAX_CONFIG_BYTES)
    assert len(mac_sidecars._read_config(path)) == mac_sidecars.MAX_CONFIG_BYTES
    path.write_bytes(b"x" * (mac_sidecars.MAX_CONFIG_BYTES + 1))
    with pytest.raises(ValueError, match="size limit"):
        mac_sidecars._read_config(path)


def test_prepare_search_refuses_a_linked_settings_directory(tmp_path: Path) -> None:
    real = tmp_path / "real"
    real.mkdir()
    link = tmp_path / "searxng"
    link.symlink_to(real)
    with pytest.raises(ValueError, match="must not be a link"):
        mac_sidecars._prepare_search(link)
    assert list(real.iterdir()) == []


@MACOS_CONFIG_IO
def test_prepare_search_refuses_a_linked_settings_file_and_writes_nothing(tmp_path: Path) -> None:
    target = tmp_path / "elsewhere"
    target.write_text("x")
    (tmp_path / "settings.yml").symlink_to(target)
    with pytest.raises(OSError):
        mac_sidecars._prepare_search(tmp_path)
    assert target.read_text() == "x"


@MACOS_CONFIG_IO
def test_prepare_search_creates_settings_once_with_world_readable_mode(tmp_path: Path) -> None:
    data = tmp_path / "a" / "searxng"
    mac_sidecars._prepare_search(data)
    first = (data / "settings.yml").read_bytes()
    assert first and (data / "settings.yml").stat().st_mode & 0o777 == 0o644
    mac_sidecars._prepare_search(data)
    assert (data / "settings.yml").read_bytes() == first
    assert [p.name for p in data.iterdir()] == ["settings.yml"]


def test_copy_existing_settings_refuses_a_fifo_and_a_symlink(tmp_path: Path) -> None:
    staged = tmp_path / "staged"
    fifo = tmp_path / "fifo"
    os.mkfifo(fifo)
    with pytest.raises(OSError, match="regular file"):
        searxng_macos._copy_existing_settings(fifo, staged)
    link = tmp_path / "link"
    link.symlink_to(tmp_path)
    with pytest.raises(OSError):
        searxng_macos._copy_existing_settings(link, staged)
    assert not staged.exists()


@MACOS_CONFIG_IO
def test_copy_existing_settings_missing_file_is_a_no_op(tmp_path: Path) -> None:
    searxng_macos._copy_existing_settings(tmp_path / "none", tmp_path / "staged")
    assert not (tmp_path / "staged").exists()


@MACOS_CONFIG_IO
def test_copy_existing_settings_limit_is_inclusive(tmp_path: Path) -> None:
    src, staged = tmp_path / "s", tmp_path / "staged"
    src.write_bytes(b"y" * searxng_macos.MAX_SETTINGS_BYTES)
    searxng_macos._copy_existing_settings(src, staged)
    assert staged.stat().st_size == searxng_macos.MAX_SETTINGS_BYTES
    src.write_bytes(b"y" * (searxng_macos.MAX_SETTINGS_BYTES + 1))
    with pytest.raises(OSError, match="size limit"):
        searxng_macos._copy_existing_settings(src, tmp_path / "staged2")
