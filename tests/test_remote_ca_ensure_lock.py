"""`ensure`, `ensure_ca` and `issue` stay atomic and LibreSSL-2.8.3-clean, also under load."""

import os
import shutil
import subprocess
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority
from dreamference.config.file_lock import FileLock
from dreamference.node.node_identity import NodeIdentity
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.vllm_server.model_gate_tls import ModelGateTls

BOX = "box.example.test"
MATRIX_NAME = "ragon-0b6f3f6e.netbird.selfhosted"
OTHER_MATRIX_NAME = "ragon-99999999.netbird.selfhosted"
NODE_UUID = "7bf13a7f-0d54-4e56-9c46-50be82abfb5b"


def _install_libre_283(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, *, missing_openssl_conf: bool = False
) -> None:
    """Puts a macOS 12.3 LibreSSL 2.8.3 stand-in first on PATH."""
    if os.name == "nt" or shutil.which("openssl") is None:
        pytest.skip("needs openssl and a POSIX shell")
    real = shutil.which("openssl")
    bin_dir = tmp_path / "libre-bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    wrapper = bin_dir / "openssl"
    wrapper.write_text(
        f"""#!/bin/sh
sub=$1
curve= named= sign= digest= has_config= is_new=
for word in "$@"; do
    case $word in
        -addext) echo "unknown option -addext" >&2; exit 1 ;;
        ec_paramgen_curve:*) echo "parameter error \\"$word\\"" >&2; exit 1 ;;
        ec_param_enc:named_curve)
            [ "$curve" ] || {{ echo "parameter error" >&2; exit 1; }}
            named=1
            ;;
        -config) has_config=1 ;;
        -new|-x509) is_new=1 ;;
        -req) sign=1 ;;
        -sha256) digest=1 ;;
    esac
done
if [ "$sub" = "req" ] && [ "$is_new" ] && [ ! "$has_config" ]; then
    if [ -n "${{OPENSSL_CONF:-}}" ] && [ ! -f "$OPENSSL_CONF" ]; then
        echo "error on line -1 of $OPENSSL_CONF" >&2
        exit 1
    fi
fi
if [ "$sign" ] && [ ! "$digest" ]; then set -- "$@" -sha1; fi
exec {real} "$@"
""",
        encoding="utf-8",
    )
    wrapper.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    if missing_openssl_conf:
        monkeypatch.setenv("OPENSSL_CONF", str(tmp_path / "missing-openssl.cnf"))


def test_ensure_waits_for_a_rotation_in_progress(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    if shutil.which("openssl") is None:
        pytest.skip("RemoteCertificateAuthority shells out to openssl")
    monkeypatch.setattr(RemoteSettings, "folder", lambda: tmp_path / "remote")
    assert RemoteCertificateAuthority.ensure(BOX)
    new_key, new_certificate = RemoteCertificateAuthority._new_files()
    with (new_key.parent / "issue.lock").open("a") as lock:
        FileLock.lock(lock)  # a rotation holds the lock while its new pair is half made
        new_key.write_text("half")
        new_certificate.write_text("half")
        worker = threading.Thread(target=RemoteCertificateAuthority.ensure, args=(BOX,))
        worker.start()
        time.sleep(0.5)
        survived = new_key.exists() and new_certificate.exists()
        FileLock.unlock(lock)
    worker.join(timeout=10)
    assert survived


def test_libre_283_runs_ensure_lock_matrix_ca_and_admin_cert_list(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    _install_libre_283(tmp_path, monkeypatch, missing_openssl_conf=True)
    test_ensure_waits_for_a_rotation_in_progress(monkeypatch, tmp_path / "lock-case")

    remote_dir = tmp_path / "node-remote"
    tls_dir = tmp_path / "node-tls"
    id_file = tmp_path / "node-id"
    id_file.write_text(NODE_UUID + "\n", encoding="utf-8")
    monkeypatch.setattr(NodeIdentity, "path", classmethod(lambda cls: id_file))
    monkeypatch.setattr(RemoteSettings, "folder", classmethod(lambda cls: remote_dir))
    monkeypatch.setattr(ModelGateTls, "directory", classmethod(lambda cls: tls_dir))
    monkeypatch.setattr(
        ModelGateTls, "names", classmethod(lambda cls: ["node.example.test", "localhost"])
    )
    ModelGateTls.ensure()
    RemoteSettings.write(
        {
            "dns_name": BOX,
            "overlay_name": RemoteSettings.overlay_name(NODE_UUID),
            "ssh": "SYNTHETIC-SECRET",
        }
    )
    assert RemoteCertificateAuthority.ensure(BOX)
    control = RemoteCertificateAuthority.issue("control-plane", [BOX])
    relay = RemoteCertificateAuthority.issue("relay", [BOX])
    matrix = MatrixCertificateAuthority.ensure_certificate("matrix", [MATRIX_NAME])
    assert control is not None and relay is not None and matrix is not None
    RemoteSettings.write_private("server/tls.crt", control[0].read_text(encoding="utf-8"))
    RemoteSettings.write_private("server/tls.key", "SYNTHETIC-SECRET")

    out = AdminRunner.run(
        {"action": "cert.list", "inputs": {}, "admin": {"id": "0" * 32, "username": "root"}},
        platform="darwin",
        airgapped=False,
    )
    assert out["ok"] is True
    assert out["fields"]["certificatesUnavailable"] is False
    states = {row["service"]: row["state"] for row in out["fields"]["certificates"]}
    assert states == {
        "model_gate_ca": "available",
        "model_gate": "available",
        "overlay_ca": "available",
        "remote_control_plane": "available",
        "remote_relay": "available",
    }


def test_failed_ca_config_signing_leaves_existing_pair_and_no_orphans(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    _install_libre_283(tmp_path, monkeypatch)
    monkeypatch.setattr(RemoteSettings, "folder", classmethod(lambda cls: tmp_path / "remote"))
    real_run = RemoteCertificateAuthority._run.__func__

    def fail_req(
        cls: type[RemoteCertificateAuthority],
        argv: list[str],
        input_text: str | None = None,
    ) -> subprocess.CompletedProcess[str]:
        if argv[:3] == ["openssl", "req", "-x509"]:
            return subprocess.CompletedProcess(argv, 1, "", "config failure")
        return real_run(cls, argv, input_text)

    with monkeypatch.context() as broken:
        broken.setattr(RemoteCertificateAuthority, "_run", classmethod(fail_req))
        assert not RemoteCertificateAuthority.ensure(BOX)
        assert not MatrixCertificateAuthority.ensure_ca([MATRIX_NAME])

    for authority in (RemoteCertificateAuthority, MatrixCertificateAuthority):
        assert not authority.ca_key().exists()
        assert not authority.ca_certificate().exists()
        leftovers = [p.name for p in authority.ca_key().parent.iterdir() if p.name != "issue.lock"]
        assert leftovers == []

    assert MatrixCertificateAuthority.ensure_ca([MATRIX_NAME])
    before = (
        MatrixCertificateAuthority.ca_certificate().read_bytes(),
        MatrixCertificateAuthority.ca_key().read_bytes(),
    )
    with monkeypatch.context() as broken:
        broken.setattr(RemoteCertificateAuthority, "_run", classmethod(fail_req))
        assert not MatrixCertificateAuthority.ensure_ca([OTHER_MATRIX_NAME])

    assert (
        MatrixCertificateAuthority.ca_certificate().read_bytes(),
        MatrixCertificateAuthority.ca_key().read_bytes(),
    ) == before
    assert MatrixCertificateAuthority._pair_matches(
        MatrixCertificateAuthority.ca_certificate(), MatrixCertificateAuthority.ca_key()
    )
    ca_folder = MatrixCertificateAuthority.ca_key().parent
    leftovers = [p.name for p in ca_folder.iterdir() if p.name != "issue.lock"]
    assert sorted(leftovers) == ["ca.crt", "ca.key"]


def test_concurrent_ca_creation_and_issuance_under_load(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    _install_libre_283(tmp_path, monkeypatch)
    monkeypatch.setattr(RemoteSettings, "folder", classmethod(lambda cls: tmp_path / "remote"))
    real_run = RemoteCertificateAuthority._run.__func__
    count_lock = threading.Lock()
    ecparam_calls = 0

    def staggered_ecparam(
        cls: type[RemoteCertificateAuthority],
        argv: list[str],
        input_text: str | None = None,
    ) -> subprocess.CompletedProcess[str]:
        nonlocal ecparam_calls
        if argv[:2] == ["openssl", "ecparam"]:
            with count_lock:
                ecparam_calls += 1
                call_no = ecparam_calls
            if call_no % 2 == 0:
                time.sleep(0.3)
        return real_run(cls, argv, input_text)

    monkeypatch.setattr(RemoteCertificateAuthority, "_run", classmethod(staggered_ecparam))

    def remote_worker(index: int) -> tuple[Path, Path]:
        assert RemoteCertificateAuthority.ensure(BOX)
        label = f"leaf-{index}"
        issued = RemoteCertificateAuthority.issue(label, [BOX])
        assert issued is not None
        return issued

    def matrix_worker(index: int) -> tuple[Path, Path]:
        issued = MatrixCertificateAuthority.ensure_certificate(f"matrix-{index}", [MATRIX_NAME])
        assert issued is not None
        return issued

    with ThreadPoolExecutor(max_workers=8) as pool:
        remote_futures = [pool.submit(remote_worker, idx) for idx in range(4)]
        matrix_futures = [pool.submit(matrix_worker, idx) for idx in range(4)]
        for future in [*remote_futures, *matrix_futures]:
            future.result(timeout=30)

    for authority in (RemoteCertificateAuthority, MatrixCertificateAuthority):
        assert authority._pair_matches(authority.ca_certificate(), authority.ca_key())
        names = {p.name for p in authority.ca_key().parent.iterdir()}
        assert not {name for name in names if name.endswith((".cnf", ".new", ".tmp"))}

    for index in range(4):
        for label, ca_cert in (
            (f"leaf-{index}", RemoteCertificateAuthority.ca_certificate()),
            (f"matrix-{index}", MatrixCertificateAuthority.ca_certificate()),
        ):
            cert = RemoteSettings.path("certs", f"{label}.crt")
            key = RemoteSettings.path("certs", f"{label}.key")
            assert RemoteCertificateAuthority._pair_matches(cert, key)
            verified = subprocess.run(
                ["openssl", "verify", "-CAfile", str(ca_cert), str(cert)],
                capture_output=True,
                text=True,
                check=False,
            )
            assert verified.returncode == 0, verified.stderr


def test_matrix_ca_waits_for_lock_recovers_and_keeps_leaf_on_failed_reissue(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    _install_libre_283(tmp_path, monkeypatch, missing_openssl_conf=True)
    monkeypatch.setattr(RemoteSettings, "folder", classmethod(lambda cls: tmp_path / "remote"))
    assert MatrixCertificateAuthority.ensure_ca([MATRIX_NAME])
    new_key, new_certificate = MatrixCertificateAuthority._new_files()
    with (new_key.parent / "issue.lock").open("a") as lock:
        FileLock.lock(lock)
        new_key.write_text("half", encoding="utf-8")
        new_certificate.write_text("half", encoding="utf-8")
        worker = threading.Thread(
            target=MatrixCertificateAuthority.ensure_ca, args=([MATRIX_NAME],)
        )
        worker.start()
        time.sleep(0.5)
        survived = new_key.exists() and new_certificate.exists()
        FileLock.unlock(lock)
    worker.join(timeout=10)
    assert survived
    assert not new_key.exists() and not new_certificate.exists()

    assert RemoteCertificateAuthority.ensure(BOX)
    foreign = RemoteCertificateAuthority.issue("matrix", [MATRIX_NAME])
    assert foreign is not None
    foreign_bytes = foreign[0].read_bytes()
    with monkeypatch.context() as broken:
        broken.setattr(
            MatrixCertificateAuthority,
            "issue",
            classmethod(lambda cls, label, names: None),
        )
        assert MatrixCertificateAuthority.ensure_certificate("matrix", [MATRIX_NAME]) is None
    assert foreign[0].is_file() and foreign[0].read_bytes() == foreign_bytes
