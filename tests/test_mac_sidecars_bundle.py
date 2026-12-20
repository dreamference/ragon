"""The Mac sidecar runtime builder, `scripts/mac_sidecars_bundle.py`: the layout, with the downloads stubbed.

The real build needs a macOS 14+ arm64 runner (pinned wheels). Here the downloads and pip are
stand-ins that write the files the script then checks, so the bundle's members can be held to
`mac_engine_tarball.check_members` and the module closure to the daemons' real imports.
"""

import importlib.util
import io
import json
import stat
import tarfile
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, REPO / "scripts" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


bundle = load("mac_sidecars_bundle")
tarball = load("mac_engine_tarball")
HASH = "a" * 64


def tar_of(
    path: Path,
    files: dict[str, bytes],
    executable: tuple[str, ...] = (),
    links: dict[str, str] | None = None,
) -> None:
    with tarfile.open(path, "w:gz") as tar:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755 if name in executable else 0o644
            tar.addfile(info, io.BytesIO(data))
        for name, target in (links or {}).items():
            info = tarfile.TarInfo(name)
            info.type = tarfile.SYMTYPE
            info.linkname = target
            tar.addfile(info)


def fake_fetch(url: str, sha256: str, dest: Path) -> None:
    assert url.startswith("https://") and len(sha256) == 64
    if "cpython" in url:
        tar_of(
            dest,
            {
                "python/bin/python3.12": b"#!/bin/sh\n",
                "python/lib/python3.12/site-packages/README.txt": b"x",
                "python/lib/python3.12/ensurepip/__init__.py": b"",
            },
            executable=("python/bin/python3.12",),
            links={"python/bin/python3": "python3.12", "python/bin/python": "python3.12"},
        )
    else:
        tar_of(dest, {"searxng-abc/searx/webapp.py": b"", "searxng-abc/searx/__init__.py": b""})


def fake_run(command: list[str], env: dict[str, str]) -> None:
    assert env["SOURCE_DATE_EPOCH"]
    assert "--require-hashes" in command or "uninstall" in command  # no unpinned install, ever


@pytest.fixture
def built(tmp_path: Path) -> tuple[Path, list[str]]:
    out = tmp_path / "sidecars-bundle"
    return out, bundle.build(out, fetch=fake_fetch, run=fake_run)


def test_the_bundle_members_pass_the_packers_member_check(built):
    _, members = built
    assert tarball.SIDECAR_PYTHON in members
    assert "sidecars/platform.json" in members
    tarball.check_members(["bin/ragon-serve", *members])


def test_the_runtime_has_searxng_and_the_daemon_modules_and_no_pip(built):
    out, _ = built
    site = out / "python/lib/python3.12/site-packages"
    assert (site / "searx/webapp.py").is_file()
    assert (site / "searx/version_frozen.py").is_file()
    for module in bundle.ENTRY_MODULES:
        assert (site / (module.replace(".", "/") + ".py")).is_file()
    assert not list(out.rglob("ensurepip"))
    assert stat.S_IMODE((out / "python/bin/python3").stat().st_mode) & 0o111


def test_platform_json_is_the_darwin_entry_with_the_three_caps(built):
    out, _ = built
    entry = json.loads((out / "platform.json").read_text())
    assert entry["platform"] == "darwin"
    assert set(entry["sidecar_memory_bytes"]) == {"searxng", "images", "speech"}


def test_the_module_closure_covers_what_each_daemon_imports():
    names = {p.as_posix() for p in bundle.module_closure(REPO)}
    for module in bundle.ENTRY_MODULES:
        assert module.replace(".", "/") + ".py" in names
    assert "dreamference/chat/searxng_macos_layout.py" in names
    assert (
        "dreamference/chat/siglip_onnx_backend.py" in names
        or "dreamference/chat/siglip_backend.py" in names
    )
    # the product's heavy package __init__ is never copied: the sidecars get a bare package
    assert "dreamference/chat/__init__.py" not in names


def test_an_existing_output_directory_is_refused(tmp_path):
    with pytest.raises(SystemExit):
        bundle.build(tmp_path, fetch=fake_fetch, run=fake_run)


def test_an_empty_pin_makes_the_build_refuse(tmp_path):
    repo = tmp_path / "repo"
    (repo / "ragon-rs/desk-env/pins").mkdir(parents=True)
    (repo / "scripts/mac_sidecars").mkdir(parents=True)
    (repo / "ragon-rs/desk-env/pins/cpython.json").write_text(
        json.dumps({"archives": {bundle.TARGET: {"url": "https://x/cpython.tgz", "sha256": HASH}}})
    )
    (repo / "scripts/mac_sidecars/pins.json").write_text(
        json.dumps({"searxng": {"url": "", "sha256": ""}})
    )
    with pytest.raises(SystemExit, match="pin for searxng is empty"):
        bundle.build(tmp_path / "out", repo=repo, fetch=fake_fetch, run=fake_run)


def test_a_download_that_misses_its_hash_is_refused(tmp_path, monkeypatch):
    class Reply(io.BytesIO):
        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

    monkeypatch.setattr(
        bundle.urllib.request, "urlopen", lambda url: Reply(b"not the pinned bytes")
    )
    dest = tmp_path / "f"
    with pytest.raises(SystemExit, match="pinned sha256"):
        bundle.download("https://example.invalid/f", HASH, dest)
    assert not dest.exists()
    with pytest.raises(SystemExit, match="https"):
        bundle.download("http://example.invalid/f", HASH, dest)


def test_an_archive_member_that_escapes_is_refused(tmp_path):
    archive = tmp_path / "bad.tgz"
    tar_of(archive, {"../evil": b"x"})
    with pytest.raises(SystemExit, match="unsafe"):
        bundle.extract(archive, tmp_path / "into")


def test_every_wheel_is_hash_pinned_and_the_pins_are_filled():
    lines = [
        line
        for line in (REPO / "scripts/mac_sidecars/requirements.txt").read_text().splitlines()
        if line and not line.startswith("#")
    ]
    assert lines
    assert all("==" in line and "--hash=sha256:" in line for line in lines)
    pins = json.loads((REPO / "scripts/mac_sidecars/pins.json").read_text())
    assert pins["searxng"]["url"].startswith("https://") and len(pins["searxng"]["sha256"]) == 64


def test_the_bundle_has_no_links_and_no_bytecode(built):
    out, members = built
    assert not [p for p in out.rglob("*") if p.is_symlink()]
    assert (out / "python/bin/python3").is_file()
    assert (out / "python/bin/python3").stat().st_mode & 0o111
    assert not [m for m in members if "__pycache__" in m or m.endswith(".pyc")]


def test_the_packer_accepts_the_bundle_it_would_get(built, tmp_path):
    out, _ = built
    stage = tmp_path / "stage"
    (stage / "bin").mkdir(parents=True)
    (stage / "bin/ragon-serve").write_bytes(b"x")
    import shutil

    shutil.copytree(out, stage / "sidecars", symlinks=True)
    names = tarball.pack(stage, tmp_path / "t.tar.gz")
    tarball.check_members(names)


def test_a_link_leaving_the_runtime_is_refused(tmp_path):
    (tmp_path / "root").mkdir()
    (tmp_path / "root/escape").symlink_to("/etc/hosts")
    with pytest.raises(SystemExit, match="links outside"):
        bundle.materialize_links(tmp_path / "root")
