"""Offline tests of the test-box dependency installer."""

import base64
import hashlib
import io
import json
import os
import runpy
import shutil
import subprocess
import sys
import tarfile
import venv
from pathlib import Path
from zipfile import ZipFile

import pytest

ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / "scripts" / "install_test_deps.py"
VERSION = "0.1.0"
EDITABLE_BACKEND = """
from pathlib import Path
from zipfile import ZipFile

def build_editable(wheel_directory, config_settings=None, metadata_directory=None):
    info = "local_fixture-0.1.0.dist-info"
    name = "local_fixture-0.1.0-py3-none-any.whl"
    with ZipFile(Path(wheel_directory) / name, "w") as archive:
        archive.writestr("local_fixture.pth", str(Path.cwd()) + "\\n")
        archive.writestr(info + "/METADATA", "Metadata-Version: 2.1\\nName: local-fixture\\nVersion: 0.1.0\\n")
        archive.writestr(info + "/WHEEL", "Wheel-Version: 1.0\\nRoot-Is-Purelib: true\\nTag: py3-none-any\\n")
        archive.writestr(info + "/RECORD", "")
    return name
"""


@pytest.fixture
def install_python(tmp_path: Path) -> Path:
    """Create a fresh Python with pip from the standard library's offline bundle."""
    home = tmp_path / "venv"
    venv.EnvBuilder(with_pip=True).create(home)
    if os.name == "nt":
        return home / "Scripts" / "python.exe"
    return home / "bin" / "python"


def _wheel(folder: Path, name: str, source: str) -> Path:
    wheel = folder / f"{name}-{VERSION}-py3-none-any.whl"
    info = f"{name}-{VERSION}.dist-info"
    with ZipFile(wheel, "w") as archive:
        archive.writestr(f"{name}.py", source)
        archive.writestr(
            f"{info}/METADATA", f"Metadata-Version: 2.1\nName: {name}\nVersion: {VERSION}\n"
        )
        archive.writestr(
            f"{info}/WHEEL", "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n"
        )
        archive.writestr(f"{info}/RECORD", "")
    return wheel


def _lock(path: Path, name: str, artifact: Path) -> Path:
    digest = hashlib.sha256(artifact.read_bytes()).hexdigest()
    path.write_text(f"{name}=={VERSION} --hash=sha256:{digest}\n", encoding="utf-8")
    return path


def _install(
    python: Path, wheelhouse: Path, lock: Path, *args: str
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [
            str(python),
            str(HELPER),
            "python",
            "--lock",
            str(lock),
            "--wheelhouse",
            str(wheelhouse),
            *args,
        ],
        check=False,
        text=True,
        capture_output=True,
        timeout=90,
    )


def test_third_party_sdist_only_package_fails_while_local_pure_python_editable_succeeds(
    install_python: Path, tmp_path: Path
) -> None:
    wheelhouse = tmp_path / "wheelhouse"
    wheelhouse.mkdir()
    sdist = wheelhouse / f"no_wheel_pkg-{VERSION}.tar.gz"
    with tarfile.open(sdist, "w:gz") as archive:
        setup = b"raise SystemExit('sdist build should never run')\n"
        member = tarfile.TarInfo(f"no_wheel_pkg-{VERSION}/setup.py")
        member.size = len(setup)
        archive.addfile(member, io.BytesIO(setup))
    lock = _lock(tmp_path / "runtime.txt", "no-wheel-pkg", sdist)
    stamp = tmp_path / "installed"
    stamp.touch()
    refused = _install(install_python, wheelhouse, lock, "--stamp", str(stamp))
    assert refused.returncode == 1, refused.stderr
    assert (
        "Source compilation refused on test box (P7): pypi package 'no-wheel-pkg@0.1.0'"
        in refused.stderr
    )
    assert "sdist build should never run" not in refused.stderr
    assert not stamp.exists()

    bootstrap = _wheel(wheelhouse, "fixture_backend", EDITABLE_BACKEND)
    bootstrap_lock = _lock(tmp_path / "bootstrap.txt", "fixture-backend", bootstrap)
    runtime = _wheel(wheelhouse, "runtime_fixture", "VALUE = 'wheel'\n")
    lock = _lock(lock, "runtime-fixture", runtime)
    project = tmp_path / "project"
    project.mkdir()
    (project / "pyproject.toml").write_text(
        '[build-system]\nrequires = ["fixture-backend"]\nbuild-backend = "fixture_backend"\n',
        encoding="utf-8",
    )
    module = project / "local_fixture.py"
    module.write_text("VALUE = 'before'\n", encoding="utf-8")
    accepted = _install(
        install_python,
        wheelhouse,
        lock,
        "--bootstrap",
        str(bootstrap_lock),
        "--editable",
        str(project),
        "--stamp",
        str(stamp),
    )
    assert accepted.returncode == 0, accepted.stderr
    assert stamp.is_file()
    module.write_text("VALUE = 'editable'\n", encoding="utf-8")
    imported = subprocess.run(
        [
            str(install_python),
            "-c",
            "import local_fixture, runtime_fixture; print(local_fixture.VALUE, runtime_fixture.VALUE)",
        ],
        check=True,
        text=True,
        capture_output=True,
        timeout=30,
    )
    assert imported.stdout.strip() == "editable wheel"


def test_python_lock_rejects_direct_source_references_and_wrong_hashes(
    install_python: Path, tmp_path: Path
) -> None:
    lock = tmp_path / "runtime.txt"
    wheel = _wheel(tmp_path, "runtime_fixture", "")
    digest = "0" * 64
    lock.write_text(
        f"runtime-fixture @ {wheel.as_uri()} --hash=sha256:{digest}\n", encoding="utf-8"
    )
    direct = _install(install_python, tmp_path, lock)
    assert direct.returncode == 1
    assert "expected a hashed name==version requirement" in direct.stderr

    lock.write_text(f"runtime-fixture=={VERSION} --hash=sha256:{digest}\n", encoding="utf-8")
    tampered = _install(install_python, tmp_path, lock)
    assert tampered.returncode == 1
    assert "DO NOT MATCH THE HASHES" in tampered.stderr
    assert "Source compilation refused" not in tampered.stderr


@pytest.mark.xfail(strict=True, reason="bug #5566: colored pip errors hide the package refusal")
def test_colored_pip_error_names_the_missing_binary(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    run_pip = runpy.run_path(str(HELPER))["run_pip"]
    stderr = "\x1b[31mERROR: No matching distribution found for no-wheel-pkg==0.1.0\x1b[0m\n"

    def pip_result(*args, **kwargs):
        return subprocess.CompletedProcess(args[0], 1, "", stderr)

    monkeypatch.setattr(subprocess, "run", pip_result)
    assert not run_pip(["--only-binary=:all:"], locked=True)
    assert (
        "Source compilation refused on test box (P7): pypi package 'no-wheel-pkg@0.1.0'"
        in capsys.readouterr().err
    )


def test_npm_entry_prefers_javascript_cli_over_windows_shell_shim(tmp_path: Path) -> None:
    npm_entry = runpy.run_path(str(HELPER))["npm_entry"]
    node = tmp_path / "node.exe"
    shell_shim = tmp_path / "npm"
    shell_shim.write_text("#!/bin/sh\n", encoding="utf-8")
    cli = tmp_path / "node_modules" / "npm" / "bin" / "npm-cli.js"
    cli.parent.mkdir(parents=True)
    cli.write_text("#!/usr/bin/env node\n", encoding="utf-8")

    assert npm_entry(node) == cli

    cli.unlink()
    assert npm_entry(node) == shell_shim.resolve()


@pytest.mark.parametrize(
    ("case", "dependency"),
    [
        ("pinned-rebuild", "node-gyp"),
        ("different-artifact", "node-gyp"),
        ("binding-gyp", "node-gyp"),
        ("dependency-only", "node-gyp"),
        ("dependency-only", "prebuild-install"),
        ("dependency-only", "node-pre-gyp"),
    ],
)
def test_native_verifier_checks_dependency_only_packages(
    tmp_path: Path, case: str, dependency: str
) -> None:
    node = shutil.which("node")
    if not node:
        pytest.skip("pinned Node is required for native addon verification")

    rebuild = case != "dependency-only"
    name = "@electron/rebuild" if rebuild else "fixture-native"
    location = f"node_modules/{name}"
    lockfile = ROOT / "desktop" / "electron" / "package-lock.json"
    entry = (
        json.loads(lockfile.read_text(encoding="utf-8"))["packages"][location]
        if rebuild
        else {"version": VERSION}
    )
    if case == "different-artifact":
        entry.pop("integrity")
    package = tmp_path / location
    package.mkdir(parents=True)
    manifest = {
        "name": name,
        "version": entry["version"],
        "dependencies": {dependency: "*"},
    }
    (package / "package.json").write_text(json.dumps(manifest), encoding="utf-8")
    (package / "index.js").write_text("module.exports = {};", encoding="utf-8")
    if case == "binding-gyp":
        (package / "binding.gyp").write_text("{}", encoding="utf-8")
    (tmp_path / "package-lock.json").write_text(
        json.dumps({"packages": {location: entry}}), encoding="utf-8"
    )

    result = subprocess.run(
        [node, str(HELPER.with_name("verify_test_native_addons.cjs")), "verify", tmp_path, "test"],
        check=False,
        text=True,
        capture_output=True,
        timeout=40,
    )
    if case == "pinned-rebuild":
        assert result.returncode == 0, result.stderr
    else:
        assert result.returncode == 1, result.stderr
        assert f"npm package '{name}@{entry['version']}' has no prebuilt binary" in result.stderr


def _npm_tarball(folder: Path, manifest: dict, files: dict[str, bytes]) -> Path:
    version = manifest["version"]
    archive_path = folder / f"{manifest['name']}-{version}.tgz"
    with tarfile.open(archive_path, "w:gz") as archive:
        members = {"package.json": json.dumps(manifest).encode(), **files}
        for name, content in members.items():
            entry = tarfile.TarInfo(f"package/{name}")
            entry.size = len(content)
            archive.addfile(entry, io.BytesIO(content))
    return archive_path


def _npm_fixture(folder: Path, binary: bytes | None, *, platform_entry: bool) -> None:
    name = "fixture-native"
    manifest = {
        "name": name,
        "version": VERSION,
        "gypfile": True,
        "main": "index.cjs",
        "scripts": {"install": "node -e \"require('fs').writeFileSync('compiled', 'no')\""},
    }
    addon_files = {"binding.gyp": b"{}", "index.cjs": b"module.exports = require('./addon.node');"}
    packages = {}
    optional = {}
    if platform_entry:
        platform_name = "fixture-platform"
        archive = _npm_tarball(
            folder,
            {"name": platform_name, "version": VERSION, "main": "addon.node"},
            {"addon.node": binary} if binary is not None else {},
        )
        optional[platform_name] = f"file:{archive.name}"
        manifest["optionalDependencies"] = {platform_name: VERSION}
        addon_files["index.cjs"] = b"module.exports = require('fixture-platform');"
        packages[f"node_modules/{platform_name}"] = _npm_resolution(archive) | {"optional": True}
    elif binary is not None:
        addon_files["addon.node"] = binary
    addon = _npm_tarball(folder, manifest, addon_files)
    root = {"name": "fixture-app", "version": VERSION, "dependencies": {name: f"file:{addon.name}"}}
    if optional:
        root["optionalDependencies"] = optional
    packages[""] = root
    packages[f"node_modules/{name}"] = _npm_resolution(addon) | {
        "hasInstallScript": True,
        **({"optionalDependencies": manifest["optionalDependencies"]} if platform_entry else {}),
    }
    (folder / "package.json").write_text(json.dumps(root), encoding="utf-8")
    (folder / "package-lock.json").write_text(
        json.dumps({"lockfileVersion": 3, "packages": packages, **root}), encoding="utf-8"
    )


def _npm_resolution(archive: Path) -> dict[str, str]:
    digest = hashlib.sha512(archive.read_bytes()).digest()
    return {
        "version": VERSION,
        "resolved": f"file:{archive.name}",
        "integrity": "sha512-" + base64.b64encode(digest).decode(),
    }


@pytest.fixture(scope="module")
def node_addons(tmp_path_factory: pytest.TempPathFactory) -> tuple[str, bytes, bytes]:
    """Build matching and ABI-mismatched offline test inputs outside npm."""
    if sys.platform != "linux":
        pytest.skip("native addon fixtures use the Linux build host toolchain")
    node = shutil.which("node")
    compiler = shutil.which("c++")
    if not node or not compiler:
        pytest.skip("pinned Node and C++ compiler are required for native addon fixtures")
    node = str(Path(node).resolve())
    include = Path(node).parent.parent / "include" / "node"
    if not (include / "node.h").is_file():
        pytest.skip("pinned Node SDK headers are required for native addon fixtures")
    folder = tmp_path_factory.mktemp("node-addons")
    binaries = []
    for version in ("NODE_MODULE_VERSION", "1"):
        source = folder / "fixture.cc"
        source.write_text(
            "#include <node.h>\n"
            f"#define FIXTURE_ABI {version}\n"
            "static void Init(v8::Local<v8::Object>, v8::Local<v8::Value>, void*) {}\n"
            "static node::node_module fixture = {FIXTURE_ABI, 0, nullptr, __FILE__, "
            'reinterpret_cast<node::addon_register_func>(Init), nullptr, "fixture", nullptr, nullptr};\n'
            "__attribute__((constructor)) static void Register() { node_module_register(&fixture); }\n",
            encoding="utf-8",
        )
        binary = folder / "addon.node"
        subprocess.run(
            [
                compiler,
                "-std=c++20",
                "-shared",
                "-fPIC",
                "-I",
                str(include),
                str(source),
                "-o",
                str(binary),
            ],
            check=True,
            capture_output=True,
            timeout=40,
        )
        binaries.append(binary.read_bytes())
    return node, *binaries


@pytest.mark.parametrize(
    ("case", "platform_entry"),
    [("matching", True), ("wrong-abi", False), ("missing", True), ("source-only", False)],
)
def test_npm_wrapper_verifies_the_selected_native_prebuild(
    tmp_path: Path, node_addons: tuple[str, bytes, bytes], case: str, platform_entry: bool
) -> None:
    """Probe the real selected addon, and leave installation incomplete when loading fails."""
    node, matching, incorrect = node_addons
    version = subprocess.check_output([node, "--version"], text=True, timeout=10).strip()
    binaries = {"matching": matching, "wrong-abi": incorrect}
    _npm_fixture(tmp_path, binaries.get(case), platform_entry=platform_entry)
    stamp = tmp_path / "installed"
    stamp.touch()
    completed = subprocess.run(
        [
            sys.executable,
            str(HELPER),
            "npm",
            "--project",
            str(tmp_path),
            "--node",
            node,
            "--node-version",
            version,
            "--offline",
            "--stamp",
            str(stamp),
        ],
        env={**os.environ, "npm_config_cache": str(tmp_path / "cache")},
        check=False,
        capture_output=True,
        text=True,
        timeout=90,
    )
    assert not (tmp_path / "node_modules" / "fixture-native" / "compiled").exists()
    if case == "matching":
        assert completed.returncode == 0, completed.stderr
        assert stamp.is_file()
    else:
        assert completed.returncode == 1, completed.stderr
        assert (
            "Source compilation refused on test box (P7): npm package 'fixture-native@0.1.0'"
            in completed.stderr
        )
        assert not stamp.exists()


def test_unrun_ide_job_installs_npm_through_the_wrapper() -> None:
    text = (ROOT / ".github" / "workflows" / "unrun-tests.yml").read_text(encoding="utf-8")
    job = text.split("\n  ide-vscode:\n")[1].split("\n  ide-jetbrains:\n")[0]
    assert "npm ci" not in job
    assert job.count("install_test_deps.py npm") == 2
    assert job.count('--node-version "$TEST_NODE_VERSION"') == 2
