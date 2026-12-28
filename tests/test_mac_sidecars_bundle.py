"""The Mac sidecar runtime builder: links become copies, the layout is checked, the lock is pinned."""

from __future__ import annotations

import importlib.util
import io
import re
import tarfile
import zipfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location(
    "mac_sidecars_bundle", ROOT / "scripts" / "mac_sidecars_bundle.py"
)
msb = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(msb)


def _tar(path: Path, members: dict[str, bytes | tuple[str, str]]) -> Path:
    with tarfile.open(path, "w:gz") as tar:
        for name, body in members.items():
            info = tarfile.TarInfo(name)
            if isinstance(body, tuple):
                info.type, info.linkname = tarfile.SYMTYPE, body[1]
                tar.addfile(info)
                continue
            info.size, info.mode = len(body), 0o755
            tar.addfile(info, io.BytesIO(body))
    return path


def test_every_line_of_the_lock_is_pinned_by_hash():
    lines = [ln for ln in msb.LOCK.read_text().splitlines() if ln and not ln.startswith("#")]
    assert lines
    for line in lines:
        assert re.fullmatch(r"[a-z0-9._-]+==[0-9][^ ]* --hash=sha256:[0-9a-f]{64}", line), line
    names = {ln.split("==")[0] for ln in lines}
    assert {"faster-whisper", "onnxruntime", "pillow", "numpy", "lxml"} <= names


def test_advisor_certificate_wheel_is_in_the_mac_lock():
    assert any(line.startswith("cryptography==") for line in msb.LOCK.read_text().splitlines())


def test_sidecar_runtime_without_advisor_certificate_wheel_is_refused(tmp_path):
    py = tmp_path / msb.PYTHON
    py.parent.mkdir(parents=True)
    py.touch(mode=0o755)
    site = tmp_path / "python/lib/python3.12/site-packages"
    for member in ("dreamference/chat/mac_sidecars.py", "searx/webapp.py"):
        (site / member).parent.mkdir(parents=True)
        (site / member).touch()
    with pytest.raises(SystemExit, match="cryptography"):
        msb.check_layout(tmp_path)


def test_links_become_copies(tmp_path):
    (tmp_path / "bin").mkdir()
    (tmp_path / "bin" / "python3.12").write_bytes(b"py")
    (tmp_path / "bin" / "python3").symlink_to("python3.12")
    (tmp_path / "dir").mkdir()
    (tmp_path / "dir" / "f").write_text("x")
    (tmp_path / "dirlink").symlink_to("dir")
    (tmp_path / "dangling").symlink_to("nowhere")
    assert msb.dereference_links(tmp_path) == 3
    assert not any(p.is_symlink() for p in tmp_path.rglob("*"))
    assert (tmp_path / "bin" / "python3").read_bytes() == b"py"
    assert (tmp_path / "dirlink" / "f").read_text() == "x"


def test_the_assembled_bundle_has_the_layout_the_installer_and_packer_need(tmp_path):
    cpython = _tar(
        tmp_path / "cpython.tar.gz",
        {
            "python/bin/python3.12": b"py",
            "python/bin/python3": ("", "python3.12"),
            "python/lib/python3.12/site-packages/.keep": b"",
        },
    )
    searx = _tar(
        tmp_path / "searx.tar.gz",
        {"searxng-abc/searx/webapp.py": b"app", "searxng-abc/docs/x": b"no"},
    )
    wheel = tmp_path / "w-1-py3-none-any.whl"
    with zipfile.ZipFile(wheel, "w") as z:
        z.writestr("wmod/__init__.py", "")
        z.writestr("cryptography/__init__.py", "")
    repo = tmp_path / "repo"
    (repo / "dreamference" / "chat").mkdir(parents=True)
    (repo / "dreamference" / "chat" / "mac_sidecars.py").write_text("")
    out = tmp_path / "out"
    msb.assemble(out, cpython, [wheel], searx, repo)
    site = out / "python/lib/python3.12/site-packages"
    assert (site / "searx/webapp.py").is_file() and not (site / "docs").exists()
    assert (site / "wmod/__init__.py").is_file()
    assert (out / msb.PYTHON).read_bytes() == b"py" and not (out / msb.PYTHON).is_symlink()
    # The packer's own check accepts what this produces.
    spec = importlib.util.spec_from_file_location("met", ROOT / "scripts" / "mac_engine_tarball.py")
    met = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(met)
    stage = tmp_path / "stage"
    (stage / "bin").mkdir(parents=True)
    for name in ("ragon-serve", "ragon-mac-stage", "ragon-admin"):
        (stage / "bin" / name).touch(mode=0o755)
    met.shutil.copytree(out, stage / "sidecars", symlinks=True)
    met.check_members(met.pack(stage, tmp_path / "e.tar.gz"))


def test_a_bundle_without_searxng_is_refused(tmp_path):
    (tmp_path / "python/bin").mkdir(parents=True)
    (tmp_path / "python/bin/python3").write_bytes(b"py")
    (tmp_path / "python/bin/python3").chmod(0o755)
    with pytest.raises(SystemExit, match="SearXNG"):
        msb.check_layout(tmp_path)


def test_a_link_leaving_the_bundle_is_refused(tmp_path):
    outside = tmp_path / "outside"
    outside.write_text("host file")
    root = tmp_path / "root"
    root.mkdir()
    (root / "escape").symlink_to(outside)
    with pytest.raises(SystemExit, match="leaves"):
        msb.dereference_links(root)
    assert not (root / "escape").is_file() or (root / "escape").is_symlink()
