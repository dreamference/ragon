"""`ensure` must not clean up a rotation that another process is in the middle of."""

import shutil
import threading
import time
from pathlib import Path

import pytest

from dreamference.config.file_lock import FileLock
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_settings import RemoteSettings


def test_ensure_waits_for_a_rotation_in_progress(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    if shutil.which("openssl") is None:
        pytest.skip("RemoteCertificateAuthority shells out to openssl")
    monkeypatch.setattr(RemoteSettings, "folder", lambda: tmp_path / "remote")
    assert RemoteCertificateAuthority.ensure("box.example.test")
    new_key, new_certificate = RemoteCertificateAuthority._new_files()
    with (new_key.parent / "issue.lock").open("a") as lock:
        FileLock.lock(lock)  # a rotation holds the lock while its new pair is half made
        new_key.write_text("half")
        new_certificate.write_text("half")
        worker = threading.Thread(
            target=RemoteCertificateAuthority.ensure, args=("box.example.test",)
        )
        worker.start()
        time.sleep(0.5)
        survived = new_key.exists() and new_certificate.exists()
        FileLock.unlock(lock)
    worker.join(timeout=10)
    assert survived
