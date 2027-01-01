"""Offline tests of the test-box dependency installer."""

import hashlib
import io
import os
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
