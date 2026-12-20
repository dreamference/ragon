"""Check the Windows Signal runtime staging script with fake archives and a fake verifier."""

import hashlib
import importlib.util
import io
import stat
import sys
import tarfile
import zipfile
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "ragon-rs" / "signal" / "windows" / "stage_runtime.py"
spec = importlib.util.spec_from_file_location("signal_stage_runtime", SCRIPT)
stage_runtime = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stage_runtime)


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def make_downloads(root: Path, java=True, dll=True) -> Path:
    """Write the three upstream files under the names the script expects."""
    downloads = root / "downloads"
    downloads.mkdir()
    jar = io.BytesIO()
    with zipfile.ZipFile(jar, "w") as z:
        z.writestr(stage_runtime.JNI_DLL if dll else "other.dll", b"x")
    with tarfile.open(downloads / f"{stage_runtime.SIGNAL}.tar.gz", "w:gz") as t:
        info = tarfile.TarInfo(f"{stage_runtime.SIGNAL}/lib/libsignal-client-0.103.0.jar")
        info.size = len(jar.getvalue())
        t.addfile(info, io.BytesIO(jar.getvalue()))
    (downloads / f"{stage_runtime.SIGNAL}.tar.gz.asc").write_bytes(b"sig")
    with zipfile.ZipFile(downloads / stage_runtime.JRE, "w") as z:
        z.writestr("jdk-25.0.4.1+1-jre/bin/" + ("java.exe" if java else "javaw.exe"), b"j")
    return downloads


def verifier(root: Path, code: int) -> Path:
    script = root / "verifier.py"
    script.write_text(f"#!{sys.executable}\nimport sys\nsys.exit({code})\n")
    script.chmod(script.stat().st_mode | stat.S_IXUSR)
    return script


@pytest.fixture
def pinned(monkeypatch, tmp_path):
    def build(**kw):
        downloads = make_downloads(tmp_path, **kw)
        monkeypatch.setattr(stage_runtime, "SIGNAL_SHA", sha(downloads / f"{stage_runtime.SIGNAL}.tar.gz"))
        monkeypatch.setattr(stage_runtime, "JRE_SHA", sha(downloads / stage_runtime.JRE))
        install = tmp_path / "install"
        install.mkdir()
        return install, downloads

    return build


def test_check_accepts_the_pinned_digest_and_rejects_any_other(tmp_path):
    f = tmp_path / "a.bin"
    f.write_bytes(b"abc")
    stage_runtime.check(f, sha(f))
    with pytest.raises(ValueError, match="a.bin does not match the release pin"):
        stage_runtime.check(f, "0" * 64)


def test_stage_publishes_the_runtime_and_leaves_no_temporary_directory(pinned, tmp_path):
    install, downloads = pinned()
    stage_runtime.stage(install, verifier(tmp_path, 0), downloads)
    runtime = install / "signal-runtime"
    assert (runtime / "jre/bin/java.exe").is_file()
    assert (runtime / "signal-cli/lib/libsignal-client-0.103.0.jar").is_file()
    assert [p.name for p in install.iterdir()] == ["signal-runtime"]


def test_stage_refuses_an_existing_runtime_before_touching_the_downloads(tmp_path):
    install = tmp_path / "install"
    (install / "signal-runtime").mkdir(parents=True)
    with pytest.raises(FileExistsError):
        stage_runtime.stage(install, tmp_path / "missing", tmp_path / "missing")


def test_stage_rejects_a_tampered_archive_and_publishes_nothing(pinned, tmp_path, monkeypatch):
    install, downloads = pinned()
    monkeypatch.setattr(stage_runtime, "JRE_SHA", "0" * 64)
    with pytest.raises(ValueError, match="does not match the release pin"):
        stage_runtime.stage(install, verifier(tmp_path, 0), downloads)
    assert list(install.iterdir()) == []


def test_stage_stops_when_the_signature_verifier_fails(pinned, tmp_path):
    import subprocess

    install, downloads = pinned()
    with pytest.raises(subprocess.CalledProcessError):
        stage_runtime.stage(install, verifier(tmp_path, 1), downloads)
    assert list(install.iterdir()) == []


def test_stage_requires_the_windows_java_launcher(pinned, tmp_path):
    install, downloads = pinned(java=False)
    with pytest.raises(ValueError, match="no Windows Java launcher"):
        stage_runtime.stage(install, verifier(tmp_path, 0), downloads)
    assert list(install.iterdir()) == []


def test_stage_requires_the_windows_jni_library(pinned, tmp_path):
    install, downloads = pinned(dll=False)
    with pytest.raises(ValueError, match="no Windows x64 JNI library"):
        stage_runtime.stage(install, verifier(tmp_path, 0), downloads)
    assert list(install.iterdir()) == []
