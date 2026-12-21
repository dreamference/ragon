"""Check the Windows Signal runtime staging script with fake archives and a fake verifier."""

import hashlib
import importlib.util
import io
import subprocess
import tarfile
import zipfile
from pathlib import Path

import pytest

SCRIPT = (
    Path(__file__).resolve().parent.parent / "ragon-rs" / "signal" / "windows" / "stage_runtime.py"
)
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


def verifier(root: Path) -> Path:
    return root / "verifier.exe"


def stub_verifier(monkeypatch, code=0):
    """Replace the signature verifier run; return the recorded calls."""

    class Calls(list):
        def __init__(self):
            super().__init__()
            # (archive bytes, signature bytes) read while the files still exist
            self.staged = []

    calls = Calls()

    def run(cmd, check=False):
        calls.append(cmd)
        if "--file" in cmd:
            calls.staged.append(
                (
                    Path(cmd[cmd.index("--file") + 1]).read_bytes(),
                    Path(cmd[cmd.index("--signature") + 1]).read_bytes(),
                )
            )
        if code and check:
            raise subprocess.CalledProcessError(code, cmd)
        return subprocess.CompletedProcess(cmd, code)

    monkeypatch.setattr(stage_runtime.subprocess, "run", run)
    return calls


@pytest.fixture
def pinned(monkeypatch, tmp_path):
    def build(**kw):
        downloads = make_downloads(tmp_path, **kw)
        monkeypatch.setattr(
            stage_runtime, "SIGNAL_SHA", sha(downloads / f"{stage_runtime.SIGNAL}.tar.gz")
        )
        monkeypatch.setattr(stage_runtime, "JRE_SHA", sha(downloads / stage_runtime.JRE))
        install = tmp_path / "install"
        install.mkdir()
        return install, downloads

    return build


def test_check_accepts_the_pinned_digest_and_rejects_any_other(tmp_path):
    f = tmp_path / "a.bin"
    f.write_bytes(b"abc")
    stage_runtime.check(f, sha(f))
    with pytest.raises(ValueError, match=r"a\.bin does not match the release pin"):
        stage_runtime.check(f, "0" * 64)


def test_stage_publishes_the_runtime_and_leaves_no_temporary_directory(
    pinned, tmp_path, monkeypatch
):
    install, downloads = pinned()
    calls = stub_verifier(monkeypatch)
    stage_runtime.stage(install, verifier(tmp_path), downloads)
    runtime = install / "signal-runtime"
    assert (runtime / "jre/bin/java.exe").is_file()
    assert (runtime / "signal-cli/lib/libsignal-client-0.103.0.jar").is_file()
    assert [p.name for p in install.iterdir()] == ["signal-runtime"]
    assert len(calls) == 1
    cmd = calls[0]
    assert cmd[0] == verifier(tmp_path).resolve()
    assert cmd[1] == "verify-signal-cli"
    assert cmd[2] == "--file"
    assert cmd[4] == "--signature"
    assert Path(cmd[3]).name == f"{stage_runtime.SIGNAL}.tar.gz"
    assert Path(cmd[5]).name == f"{stage_runtime.SIGNAL}.tar.gz.asc"
    assert calls.staged == [((downloads / f"{stage_runtime.SIGNAL}.tar.gz").read_bytes(), b"sig")]


def test_stage_refuses_an_existing_runtime_before_touching_the_downloads(tmp_path):
    install = tmp_path / "install"
    (install / "signal-runtime").mkdir(parents=True)
    with pytest.raises(FileExistsError):
        stage_runtime.stage(install, tmp_path / "missing", tmp_path / "missing")


def test_stage_rejects_a_tampered_archive_and_publishes_nothing(pinned, tmp_path, monkeypatch):
    install, downloads = pinned()
    monkeypatch.setattr(stage_runtime, "JRE_SHA", "0" * 64)
    stub_verifier(monkeypatch)
    with pytest.raises(ValueError, match="does not match the release pin"):
        stage_runtime.stage(install, verifier(tmp_path), downloads)
    assert list(install.iterdir()) == []


def test_stage_stops_when_the_signature_verifier_fails(pinned, tmp_path, monkeypatch):
    install, downloads = pinned()
    stub_verifier(monkeypatch, 1)
    with pytest.raises(subprocess.CalledProcessError):
        stage_runtime.stage(install, verifier(tmp_path), downloads)
    assert list(install.iterdir()) == []


def test_stage_requires_the_windows_java_launcher(pinned, tmp_path, monkeypatch):
    install, downloads = pinned(java=False)
    stub_verifier(monkeypatch)
    with pytest.raises(ValueError, match="no Windows Java launcher"):
        stage_runtime.stage(install, verifier(tmp_path), downloads)
    assert list(install.iterdir()) == []


def test_stage_requires_the_windows_jni_library(pinned, tmp_path, monkeypatch):
    install, downloads = pinned(dll=False)
    stub_verifier(monkeypatch)
    with pytest.raises(ValueError, match="no Windows x64 JNI library"):
        stage_runtime.stage(install, verifier(tmp_path), downloads)
    assert list(install.iterdir()) == []
