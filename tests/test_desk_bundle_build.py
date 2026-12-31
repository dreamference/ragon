"""Build the desk archives offline from synthetic fixtures and check the CI wiring."""

import hashlib
import importlib.util
import io
import json
import shutil
import struct
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path
from types import ModuleType
from typing import Final

import pytest

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
WORKFLOWS: Final[Path] = ROOT / ".github" / "workflows"
REAL_PINS: Final[Path] = ROOT / "ragon-rs" / "desk-env" / "pins"
NEEDS_ZSTD: Final = pytest.mark.skipif(shutil.which("zstd") is None, reason="zstd is not installed")


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "build_desk_bundle", ROOT / "scripts" / "build_desk_bundle.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules["build_desk_bundle"] = module
    spec.loader.exec_module(module)
    return module


B = _load()
TARGETS: Final[tuple[str, ...]] = B.TARGETS


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _tar_gz(members: dict[str, bytes], links: dict[str, str] | None = None) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755 if "/bin/" in name else 0o644
            archive.addfile(info, io.BytesIO(data))
        for name, link in (links or {}).items():
            info = tarfile.TarInfo(name)
            info.type, info.linkname = tarfile.SYMTYPE, link
            archive.addfile(info)
    return buffer.getvalue()


def _wheel(name: str, extra: dict[str, bytes] | None = None) -> bytes:
    buffer = io.BytesIO()
    module = name.replace("-", "_")
    with zipfile.ZipFile(buffer, "w") as bundle:
        bundle.writestr(f"{module}/__init__.py", f"NAME = {name!r}\n")
        bundle.writestr(f"{module}-1.0.dist-info/METADATA", f"Name: {name}\nVersion: 1.0\n")
        for member, data in (extra or {}).items():
            bundle.writestr(member, data)
    return buffer.getvalue()


def _mk(path: Path) -> Path:
    path.mkdir()
    return path


def _macho(major: int, minor: int = 0, *, legacy: bool = False) -> bytes:
    version = (major << 16) | (minor << 8)
    command = (
        struct.pack("<IIII", 0x24, 16, version, 0)
        if legacy
        else struct.pack("<IIIIII", 0x32, 24, 1, version, 0, 0)
    )
    return struct.pack("<8I", 0xFEEDFACF, 0x01000007, 3, 6, 1, len(command), 0, 0) + command


def _universal(first: bytes, second: bytes) -> bytes:
    header = struct.pack(">7I", 0xCAFEBABE, 2, 0x01000007, 3, 48, len(first), 0)
    header += struct.pack(">5I", 0x0100000C, 0, 48 + len(first), len(second), 0)
    return header + first + second


def make_fixtures(tmp: Path, target: str) -> tuple[Path, Path]:
    """Write synthetic pins and an offline directory for ``target``; return both."""
    pins, offline = tmp / "pins", tmp / "offline"
    pins.mkdir()
    offline.mkdir()
    windows = target == B.WINDOWS
    stdlib = "python/Lib" if windows else "python/lib/python3.12"
    python = {
        f"{stdlib}/site-packages/pip/__init__.py": b"pip",
        f"{stdlib}/site-packages/pip-24.0.dist-info/METADATA": b"pip",
        f"{stdlib}/ensurepip/__init__.py": b"ensurepip",
        f"{stdlib}/os.py": b"",
        "python/LICENSE.txt": b"PSF licence text",
        ("python/python.exe" if windows else "python/bin/python3"): b"python",
    }
    if not windows:
        python["python/bin/pip3"] = b"pip3"
    cpython = _tar_gz(python)
    node_files = {"node-v24/LICENSE": b"Node licence text"}
    node_binary = _macho(12) if target.endswith("-apple-darwin") else b"node"
    node_files["node-v24/node.exe" if windows else "node-v24/bin/node"] = node_binary
    if windows:
        buffer = io.BytesIO()
        with zipfile.ZipFile(buffer, "w") as bundle:
            for name, data in node_files.items():
                bundle.writestr(name, data)
        node = buffer.getvalue()
    else:
        node = _tar_gz(node_files)
    for name, blob in (("cpython", cpython), ("node", node)):
        (offline / _sha(blob)).write_bytes(blob)
        entry = {"url": f"https://example.invalid/{name}", "sha256": _sha(blob)}
        document = {"version": "1", "license": "PSF-2.0" if name == "cpython" else "MIT"}
        document["archives"] = dict.fromkeys(TARGETS, entry)
        (pins / f"{name}.json").write_text(json.dumps(document), encoding="utf-8")
    lines, reviews, notices = [], {}, ["# Notices\n"]
    for name in ("python-docx", "numpy", "reportlab"):
        blob = _wheel(name)
        digest = _sha(blob)
        (offline / digest).write_bytes(blob)
        lines.append(f"{name}==1.0 --hash=sha256:{digest} # license: MIT")
        if name != "python-docx":
            reviews[digest] = {
                "distribution": name,
                "release_status": "approved_exception",
                "exception_notice": "x",
            }
            notices.append(f"{name} wheel {digest}\n")
    (pins / f"python-{target}.txt").write_text(
        "\n".join(["# wheels", *lines]) + "\n", encoding="utf-8"
    )
    (pins / "wheel-bundles.json").write_text(json.dumps(reviews), encoding="utf-8")
    (pins / "THIRD_PARTY_NOTICES.md").write_text("".join(notices), encoding="utf-8")
    (offline / "node_modules" / "jszip").mkdir(parents=True)
    (offline / "node_modules" / "jszip" / "LICENSE.markdown").write_text(
        "jszip MIT notice", encoding="utf-8"
    )
    (offline / "node_modules" / ".package-lock.json").write_text("{}", encoding="utf-8")
    (offline / "desk-tool-win.exe").write_bytes(b"MZ-desk-tool")
    return pins, offline


def _stage(tmp: Path, target: str) -> Path:
    pins, offline = make_fixtures(tmp, target)
    source = B.Source(offline, tmp / "cache")
    return B.stage_bundle(target, pins, source, tmp / "stage", "unused-cc")


WINDOWS_RUNTIME: Final = ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll")


def _record_runtime(folder: Path) -> None:
    """The VERSION.txt the Windows job writes: each file's version and SHA-256."""
    lines = [f"{name} 14.0.0-test {_sha((folder / name).read_bytes())}" for name in WINDOWS_RUNTIME]
    (folder / "VERSION.txt").write_text("\n".join(lines) + "\n", encoding="utf-8-sig")


def test_the_windows_bundle_ships_the_visual_cpp_runtime_beside_its_addons(tmp_path: Path) -> None:
    """Node looks for an addon's libraries beside the addon, not beside node.exe."""
    pins, offline = make_fixtures(tmp_path, B.WINDOWS)
    addon = offline / "node_modules" / "@skia-canvas" / "win32-x64"
    addon.mkdir(parents=True)
    shutil.copy2(ROOT / "tests" / "fixtures" / "windows-crt-imports.pe", addon / "skia.node")
    crt = offline / "windows-crt"
    crt.mkdir()
    for name in WINDOWS_RUNTIME:
        (crt / name).write_bytes(f"runtime {name}".encode())
    _record_runtime(crt)

    source = B.Source(offline, tmp_path / "cache")
    root = B.stage_bundle(B.WINDOWS, pins, source, tmp_path / "stage", "unused-cc")

    beside = root / "node" / "node_modules" / "@skia-canvas" / "win32-x64"
    assert sorted(file.name for file in beside.glob("*.dll")) == list(WINDOWS_RUNTIME)
    for name in WINDOWS_RUNTIME:
        assert (beside / name).read_bytes() == f"runtime {name}".encode()
    licence = (beside / "MICROSOFT-VC-RUNTIME-LICENSE.txt").read_text(encoding="utf-8")
    assert "14.0.0-test" in licence and "https://aka.ms/vs/17/redistribution" in licence
    assert licence.strip() in (root / "THIRD_PARTY_NOTICES.md").read_text(encoding="utf-8")


@pytest.mark.parametrize("named", [True, False])
def test_a_real_windows_build_takes_the_runtime_from_the_named_folder(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, named: bool
) -> None:
    """Outside the offline fixtures the folder comes from the variable, and its absence refuses."""
    node = tmp_path / "node"
    (node / "node_modules" / "addon").mkdir(parents=True)
    (node / "node_modules" / "addon" / "addon.node").write_bytes(b"MZ")
    runtime = tmp_path / "runtime"
    runtime.mkdir()
    for name in WINDOWS_RUNTIME:
        (runtime / name).write_bytes(b"x")
    _record_runtime(runtime)
    source = B.Source(None, tmp_path / "cache")
    if named:
        monkeypatch.setenv("RAGON_DESK_WINDOWS_CRT", str(runtime))
        B.ship_windows_crt(node, source)
        assert (node / "node_modules" / "addon" / "vcruntime140_1.dll").read_bytes() == b"x"
    else:
        monkeypatch.delenv("RAGON_DESK_WINDOWS_CRT", raising=False)
        with pytest.raises(B.GateError, match="RAGON_DESK_WINDOWS_CRT"):
            B.ship_windows_crt(node, source)


def test_a_runtime_file_that_is_not_the_recorded_one_is_refused(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The bytes that reach the Linux build are the ones the Windows job hashed."""
    node = tmp_path / "node"
    (node / "node_modules" / "addon").mkdir(parents=True)
    (node / "node_modules" / "addon" / "addon.node").write_bytes(b"MZ")
    runtime = tmp_path / "runtime"
    runtime.mkdir()
    for name in WINDOWS_RUNTIME:
        (runtime / name).write_bytes(b"x")
    _record_runtime(runtime)
    (runtime / "msvcp140.dll").write_bytes(b"changed")
    monkeypatch.setenv("RAGON_DESK_WINDOWS_CRT", str(runtime))
    with pytest.raises(B.GateError, match=r"msvcp140\.dll does not match"):
        B.ship_windows_crt(node, B.Source(None, tmp_path / "cache"))


def test_darwin_wheel_platforms_do_not_exceed_macos_12_floor() -> None:
    """Reject wheel tags whose minimum system exceeds the Mac client floor."""
    for target in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
        platforms = B.WHEEL_PLATFORMS[target]
        assert platforms, target
        for platform in platforms:
            _, major, minor, _ = platform.split("_", 3)
            assert (int(major), int(minor)) <= (12, 0), (target, platform)


def test_macos_floor_reads_every_slice_even_without_a_binary_suffix(tmp_path: Path) -> None:
    """Check thin and universal Mach-O load commands under arbitrary file names."""
    (tmp_path / "node").write_bytes(_macho(12))
    extension = tmp_path / "extension"
    extension.write_bytes(_universal(_macho(10, 15, legacy=True), _macho(12)))
    assert B.verify_macos_floor(tmp_path) == 2

    extension.write_bytes(_universal(_macho(10, 15, legacy=True), _macho(12, 1)))
    with pytest.raises(B.GateError, match=r"extension: Mach-O requires macOS 12\.1\.0"):
        B.verify_macos_floor(tmp_path)

    extension.write_bytes(_macho(12)[:40])
    with pytest.raises(B.GateError, match=r"extension: truncated Mach-O load commands"):
        B.verify_macos_floor(tmp_path)


def test_mac_build_refuses_a_native_npm_module_above_the_floor(tmp_path: Path) -> None:
    """Refuse the bundle before publishing even when wheel platform tags are allowed."""
    target = "aarch64-apple-darwin"
    pins, offline = make_fixtures(tmp_path, target)
    addon = offline / "node_modules" / "jszip" / "addon.node"
    addon.write_bytes(_macho(13))
    out = tmp_path / "out"
    with pytest.raises(B.GateError, match=r"addon\.node: Mach-O requires macOS 13\.0\.0"):
        B.build(target, out, pins, offline, "unused-cc", None)
    assert not list(out.iterdir())


def test_macos_floor_refuses_x86_64_wheel_and_invalid_load_commands(tmp_path: Path) -> None:
    """Reject out-of-floor wheel slices on x86_64 Mac and slices without a macOS version."""
    no_version = tmp_path / "bare"
    no_version.write_bytes(struct.pack("<8I", 0xFEEDFACF, 0x01000007, 3, 6, 0, 0, 0, 0))
    with pytest.raises(B.GateError, match="bare: Mach-O slice has no macOS deployment target"):
        B.verify_macos_floor(tmp_path)

    ios_command = struct.pack("<IIIIII", 0x32, 24, 2, 12 << 16, 0, 0)
    ios_header = struct.pack("<8I", 0xFEEDFACF, 0x01000007, 3, 6, 1, len(ios_command), 0, 0)
    no_version.write_bytes(ios_header + ios_command)
    with pytest.raises(B.GateError, match="bare: Mach-O platform 2 is not macOS"):
        B.verify_macos_floor(tmp_path)

    target = "x86_64-apple-darwin"
    work = _mk(tmp_path / "x86")
    pins, offline = make_fixtures(work, target)
    old_digest = _sha(_wheel("python-docx"))
    bad_wheel = _wheel("python-docx", {"docx/_ext.cpython-312-darwin.so": _macho(13)})
    bad_digest = _sha(bad_wheel)
    (offline / bad_digest).write_bytes(bad_wheel)
    req_file = pins / f"python-{target}.txt"
    req_text = req_file.read_text(encoding="utf-8").replace(old_digest, bad_digest, 1)
    req_file.write_text(req_text, encoding="utf-8")
    out = work / "out"
    pattern = r"_ext\.cpython-312-darwin\.so: Mach-O requires macOS 13\.0\.0"
    with pytest.raises(B.GateError, match=pattern):
        B.build(target, out, pins, offline, "unused-cc", None)
    assert not list(out.iterdir())


def test_run_5279_script_keeps_the_mac_run_contract() -> None:
    """Require valid coord-run header fields, declared tools and syntax for runs/5279.sh."""
    script = ROOT / "runs" / "5279.sh"
    text = script.read_text(encoding="utf-8")
    header: dict[str, str] = {}
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if not stripped.startswith("#"):
            break
        for key, sep, value in (part.partition("=") for part in stripped.lstrip("#").split()):
            if sep:
                header[key] = value
    allowed_platforms = {"spark", "mac", "windows", "linux", "android"}
    assert set(header["platform"].split(",")) <= allowed_platforms, header
    assert header["platform"] == "mac"
    assert header["needs"] == "none"
    assert header["scope"] == "platform-specific"
    assert header["kit"] == "none"
    assert 1 <= int(header["est_minutes"]) <= 240
    assert {"python3.11", "zstd"} <= set(header.get("tools", "").split(","))
    assert "RUN_PYTHON" in text
    assert "RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none" in text
    codeowners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text(encoding="utf-8")
    assert "/runs/5279.sh" in codeowners
    if sys.platform != "win32" and shutil.which("bash"):
        subprocess.run(["bash", "-n", str(script)], check=True)


@pytest.mark.parametrize("target", TARGETS)
def test_real_pins_pass_the_gate(target: str) -> None:
    """The committed pins hold 30 reviewed wheels for every target."""
    assert len(B.check_gate(REAL_PINS, target)) == 30


def test_cpython_pins_are_the_upstream_standalone_archives() -> None:
    """One PSF-2.0 CPython 3.12 archive and SHA-256 per target, from the pinned release."""
    runtime = json.loads((REAL_PINS / "cpython.json").read_text(encoding="utf-8"))
    assert runtime["license"] == "PSF-2.0"
    assert runtime["version"].startswith("3.12.")
    assert set(runtime["archives"]) == set(TARGETS)
    for target, entry in runtime["archives"].items():
        assert entry["url"].startswith(
            "https://github.com/astral-sh/python-build-standalone/releases/download/"
        )
        assert target in entry["url"] and runtime["release"] in entry["url"]
        assert len(entry["sha256"]) == 64


@pytest.mark.parametrize("target", TARGETS)
def test_stage_layout(tmp_path: Path, target: str) -> None:
    """Every target gets the README layout, with pip and ensurepip removed and wheels installed."""
    root = _stage(tmp_path, target)
    posix = target != B.WINDOWS
    assert (root / ".conversion.lock").read_bytes() == b""
    assert (root / "extra").is_dir() and not list((root / "extra").iterdir())
    assert (root / ("python/bin/python3" if posix else "python/python.exe")).is_file()
    assert (root / ("node/bin/node" if posix else "node/node.exe")).is_file()
    assert (root / "node/node_modules/jszip/LICENSE.markdown").is_file()
    packages = B.site_packages(root / "python", target)
    assert (packages / "numpy" / "__init__.py").is_file()
    assert (packages / "numpy-1.0.dist-info" / "INSTALLER").read_text(
        encoding="utf-8"
    ) == "ragon-desk\n"
    assert not (packages / "pip").exists() and not list(packages.glob("pip-*"))
    assert not (packages.parent / "ensurepip").exists()
    if posix:
        assert not (root / "python/bin/pip3").exists()
        if sys.platform == "win32":  # Without the symlink privilege the stage writes a copy.
            assert (root / "bin/python3").is_file()
        else:
            assert (root / "bin/python3").is_symlink() and (
                root / "bin/python3"
            ).readlink().name == "desk-tool"
        if sys.platform != "win32":  # Windows has no POSIX mode bits.
            assert (root / "bin/desk-tool").stat().st_mode & 0o111
        assert not (root / "bin/desk-tool-win.c").exists()
    else:
        names = sorted(p.name for p in (root / "bin").glob("*.exe"))
        assert names == sorted(f"{c}.exe" for c in B.WINDOWS_COMMANDS)
        assert (root / "bin/desk_tool.py").is_file() and (
            root / "bin/node.exe"
        ).read_bytes() == b"MZ-desk-tool"
    notices = (root / "THIRD_PARTY_NOTICES.md").read_text(encoding="utf-8")
    assert notices.startswith("# Notices") and "PSF licence text" in notices
    assert "Node licence text" in notices and "jszip MIT notice" in notices
    assert "MIT option" in notices


def test_the_gate_rejects_tampered_or_pending_metadata(tmp_path: Path) -> None:
    """A pending review, an unreviewed numpy, a copyleft licence or a bad digest stops the build."""
    target = "x86_64-unknown-linux-gnu"
    pins, _ = make_fixtures(tmp_path, target)
    reviews = json.loads((pins / "wheel-bundles.json").read_text(encoding="utf-8"))
    first = next(iter(reviews))
    original = (pins / "wheel-bundles.json").read_text(encoding="utf-8")
    reviews[first]["release_status"] = "pending"
    (pins / "wheel-bundles.json").write_text(json.dumps(reviews), encoding="utf-8")
    with pytest.raises(B.GateError, match="pending"):
        B.check_gate(pins, target)
    (pins / "wheel-bundles.json").write_text("{}", encoding="utf-8")
    with pytest.raises(B.GateError, match="no licence review"):
        B.check_gate(pins, target)
    (pins / "wheel-bundles.json").write_text(original, encoding="utf-8")
    (pins / "THIRD_PARTY_NOTICES.md").write_text("nothing", encoding="utf-8")
    with pytest.raises(B.GateError, match="not in the notices"):
        B.check_gate(pins, target)
    pins2, _ = make_fixtures(_mk(tmp_path / "two"), target)
    path = pins2 / f"python-{target}.txt"
    path.write_text(
        path.read_text(encoding="utf-8").replace("# license: MIT", "# license: GPL-3.0-only", 1)
    )
    with pytest.raises(B.GateError, match="not permissive"):
        B.check_gate(pins2, target)
    path.write_text(path.read_text(encoding="utf-8").replace("sha256:", "sha256:zz", 1))
    with pytest.raises(B.GateError, match="malformed"):
        B.check_gate(pins2, target)


def test_a_checksum_mismatch_is_refused(tmp_path: Path) -> None:
    """A swapped runtime archive or wheel fails before anything is installed."""
    target = "aarch64-apple-darwin"
    pins, offline = make_fixtures(tmp_path, target)
    runtime = json.loads((pins / "cpython.json").read_text(encoding="utf-8"))["archives"][target]
    (offline / runtime["sha256"]).write_bytes(b"tampered")
    with pytest.raises(B.GateError, match="checksum mismatch"):
        B.stage_bundle(target, pins, B.Source(offline, tmp_path / "c"), tmp_path / "s", "cc")
    pins2, offline2 = make_fixtures(_mk(tmp_path / "two"), target)
    digest = next(d for d in json.loads((pins2 / "wheel-bundles.json").read_text(encoding="utf-8")))
    (offline2 / digest).write_bytes(_wheel("other"))
    with pytest.raises(B.GateError, match="missing or its hash differs"):
        B.stage_bundle(target, pins2, B.Source(offline2, tmp_path / "c2"), tmp_path / "s2", "cc")


def test_archive_members_cannot_escape(tmp_path: Path) -> None:
    """Path traversal and absolute links in a runtime archive are refused."""
    archive = tmp_path / "evil.tar.gz"
    archive.write_bytes(_tar_gz({"top/../../escape": b"x"}))
    with pytest.raises(B.GateError, match="leaves"):
        B.extract_archive(archive, tmp_path / "out")
    archive.write_bytes(_tar_gz({"top/a": b"x"}, {"top/link": "/etc/passwd"}))
    # Windows reads the absolute link target as a member path that leaves the folder.
    unsafe = "leaves" if sys.platform == "win32" else "unsafe link"
    with pytest.raises(B.GateError, match=unsafe):
        B.extract_archive(archive, tmp_path / "out2")


@pytest.mark.skipif(sys.platform == "win32", reason="the fixture makes symlinks")
@pytest.mark.parametrize("target", TARGETS)
def test_only_the_windows_bundle_drops_node_bin_links(tmp_path: Path, target: str) -> None:
    """A Linux npm run links node_modules/.bin; a stock Windows account cannot unpack links."""
    pins, offline = make_fixtures(tmp_path, target)
    bin_dir = offline / "node_modules" / ".bin"
    bin_dir.mkdir()
    (bin_dir / "sre").symlink_to("../jszip/LICENSE.markdown")
    (bin_dir / "image-size").symlink_to("../jszip/LICENSE.markdown")
    source = B.Source(offline, tmp_path / "cache")
    root = B.stage_bundle(target, pins, source, tmp_path / "stage", "unused-cc")
    tar_path = tmp_path / "bundle.tar"
    B.write_tar(root, tar_path)
    with tarfile.open(tar_path) as archive:
        members = archive.getmembers()
    node_links = [m.name for m in members if m.issym() and m.name.startswith("node/")]
    if target == B.WINDOWS:
        assert not [m.name for m in members if m.issym() or m.islnk()]
        assert not [m.name for m in members if "/.bin" in m.name]
    else:
        assert sorted(node_links) == [
            "node/node_modules/.bin/image-size",
            "node/node_modules/.bin/sre",
        ]


@pytest.mark.skipif(sys.platform == "win32", reason="the cross-packager creates POSIX links")
def test_windows_stages_npm_packages_beside_bundled_npm(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    pins = _mk(tmp_path / "pins")
    for name in ("package.json", "package-lock.json"):
        (pins / name).write_text("{}", encoding="utf-8")
    node = tmp_path / "node"
    modules = node / "node_modules"
    modules.mkdir(parents=True)
    runtime_file = _mk(modules / "npm") / "package.json"
    runtime_file.write_text("{}", encoding="utf-8")
    work = tmp_path / "install"

    def npm_ci(command: list[str], *, cwd: Path, **kwargs: object) -> None:
        assert command[:2] == ["npm", "ci"]
        installed = cwd / "node_modules"
        for directory in (installed, installed / "parent/node_modules"):
            directory.mkdir(parents=True)
            package = _mk(directory / "tool")
            (package / "cli.js").write_text("entry", encoding="utf-8")
            launchers = _mk(directory / ".bin")
            for name in ("image-size", "sre"):
                (launchers / name).symlink_to("../tool/cli.js")

    monkeypatch.setattr(B.subprocess, "run", npm_ci)
    B.install_node_modules(B.Source(None, tmp_path / "cache"), pins, B.WINDOWS, node, work)
    assert runtime_file.is_file()
    for directory in (modules, modules / "parent/node_modules"):
        assert (directory / "tool/cli.js").read_text(encoding="utf-8") == "entry"
        assert not (directory / ".bin").exists()
    assert not (modules / "node_modules").exists()


def test_a_windows_bundle_with_any_other_link_is_refused(tmp_path: Path) -> None:
    modules = tmp_path / "node_modules"
    (modules / "a").mkdir(parents=True)
    (modules / "a" / "x").write_text("x", encoding="utf-8")
    (modules / "a" / "y").symlink_to("x")
    with pytest.raises(B.GateError, match="links"):
        B._no_links_for_windows(modules, B.WINDOWS)
    B._no_links_for_windows(modules, "x86_64-unknown-linux-gnu")


@NEEDS_ZSTD
@pytest.mark.parametrize("target", TARGETS)
def test_build_writes_a_deterministic_archive_and_checksum(tmp_path: Path, target: str) -> None:
    """The .tar.zst round-trips, its checksum line is sha256sum's, and a rebuild is byte-identical."""
    pins, offline = make_fixtures(tmp_path, target)
    sums = tmp_path / f"ragon-{target}.sha256sums"
    sums.write_text(f"{'0' * 64}  ragon-{target}.gz\n", encoding="utf-8")
    first = B.build(target, tmp_path / "o1", pins, offline, "cc", sums)
    second = B.build(target, tmp_path / "o2", pins, offline, "cc", None)
    assert first.name == f"ragon-desk-{target}.tar.zst"
    assert first.read_bytes() == second.read_bytes()
    line = (tmp_path / "o1" / f"ragon-desk-{target}.sha256").read_text(encoding="utf-8")
    assert line == f"{B.sha256_file(first)}  {first.name}\n"
    assert sums.read_text(encoding="utf-8").splitlines() == [
        f"{'0' * 64}  ragon-{target}.gz",
        line.strip(),
    ]
    B.build(target, tmp_path / "o1", pins, offline, "cc", sums)
    assert sums.read_text(encoding="utf-8").count(first.name) == 1
    listing = subprocess.run(["zstd", "-dc", str(first)], check=True, capture_output=True).stdout
    with tarfile.open(fileobj=io.BytesIO(listing)) as archive:
        members = {m.name: m for m in archive}
    assert (
        ".conversion.lock" in members and "THIRD_PARTY_NOTICES.md" in members and "extra" in members
    )
    assert all(m.uid == 0 and m.gid == 0 and m.mtime == B.EPOCH for m in members.values())
    assert list(members) == sorted(members)
    if target != B.WINDOWS:
        assert members["bin/python3"].issym() and members["bin/python3"].linkname == "desk-tool"
        assert members["bin/desk-tool"].mode == 0o755


def test_cli_gate_only_and_refusal(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    """--gate-only passes on the real pins; a broken pins directory exits 1 with a message."""
    assert (
        B.main(["--target", "x86_64-pc-windows-msvc", "--out", str(tmp_path), "--gate-only"]) == 0
    )
    pins, _ = make_fixtures(tmp_path, "x86_64-pc-windows-msvc")
    (pins / "node.json").unlink()
    with pytest.raises(FileNotFoundError):
        B.main(
            [
                "--target",
                "x86_64-pc-windows-msvc",
                "--out",
                str(tmp_path),
                "--pins",
                str(pins),
                "--gate-only",
            ]
        )
    assert "gate passed" in capsys.readouterr().out


def test_ci_builds_and_publishes_the_five_archives() -> None:
    """desk-bundles.yml builds all targets and release.yml folds the line into each sums file."""
    desk = (WORKFLOWS / "desk-bundles.yml").read_text(encoding="utf-8")
    for target in TARGETS:
        assert f"target: {target}" in desk
    assert "scripts/build_desk_bundle.py" in desk
    assert "--gate-only" in desk
    assert "gcc-mingw-w64-x86-64" in desk and "zstd" in desk
    assert "ragon-desk-${{ matrix.target }}" in desk
    build = (WORKFLOWS / "release-build.yml").read_text(encoding="utf-8")
    assert "uses: ./.github/workflows/desk-bundles.yml" in build and "build_desk" in build
    release = (WORKFLOWS / "release.yml").read_text(encoding="utf-8")
    assert "ragon-desk-" in release and ".sha256sums" in release
    assert release.index("ragon-desk-") < release.index("Write and sign SHA256SUMS")
    for name in ("release-build.yml", "release.yml", "release-dry-run.yml"):
        assert "build_desk" in (WORKFLOWS / name).read_text(encoding="utf-8"), name
    codeowners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text(encoding="utf-8")
    for path in (
        "/scripts/build_desk_bundle.py",
        "/tests/test_desk_bundle_build.py",
        "/.github/workflows/desk-bundles.yml",
    ):
        assert path in codeowners


@NEEDS_ZSTD
def test_append_to_a_checksum_file_that_does_not_exist_yet_creates_it(tmp_path: Path) -> None:
    """--append-to names a file the release may not have made yet: the line starts it."""
    target = TARGETS[0]
    pins, offline = make_fixtures(tmp_path, target)
    sums = tmp_path / f"ragon-{target}.sha256sums"
    archive = B.build(target, tmp_path / "o", pins, offline, "cc", sums)
    assert sums.read_text(encoding="utf-8") == f"{B.sha256_file(archive)}  {archive.name}\n"
