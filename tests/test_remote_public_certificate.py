"""lego, Cloudflare, the CAA record, the served certificate and the renewal timer.

The unit tests replace external services. The opt-in Pebble test uses local ACME, DNS and TLS
fixtures started by scripts/remote_acceptance/public-certificate-pebble.sh.
"""

import datetime
import hashlib
import io
import json
import os
import socket
import ssl
import stat
import subprocess
import sys
import tarfile
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Thread

import pytest
import yaml

from dreamference.remote import (
    RemoteAccess,
    RemoteControlPlane,
    RemotePublicCertificate,
    RemoteRelayCertificate,
    RemoteSettings,
)
from dreamference.remote import remote_public_certificate as module

# A change of the relay box first looks at it over ssh.
pytestmark = pytest.mark.usefixtures("box_may_change")

BOX = "remote.example.org"
ACCOUNT = "https://acme-v02.api.letsencrypt.org/acme/acct/1"


def _done(argv, out="", code=0, err=""):
    return subprocess.CompletedProcess(argv, code, out, err)


def _token(text="cf-secret-token\n"):
    from pathlib import Path

    path = Path(module.CLOUDFLARE_TOKEN_FILE).expanduser()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(0o600)
    return path


def _commands(monkeypatch, results=None):
    """Replaces `_run`; `results` maps a word in the argv to a CompletedProcess."""
    calls = []

    def fake(cls, argv, env=None, timeout=0):
        calls.append(argv)
        for word, result in (results or {}).items():
            if word in argv:
                return result
        return _done(argv)

    monkeypatch.setattr(RemotePublicCertificate, "_run", classmethod(fake))
    return calls


def _archive(*members):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, data in members:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


# -- the seams


def test_a_missing_tool_or_a_timeout_is_a_failed_command_not_a_raise(monkeypatch):
    def missing(argv, **kwargs):
        raise FileNotFoundError("openssl")

    monkeypatch.setattr(subprocess, "run", missing)
    assert RemotePublicCertificate._run(["openssl"]).returncode == 127

    def slow(argv, **kwargs):
        raise subprocess.TimeoutExpired(argv, 1)

    monkeypatch.setattr(subprocess, "run", slow)
    assert RemotePublicCertificate._run(["lego"]).returncode == 127


def test_a_failed_download_is_none_not_a_raise(monkeypatch):
    def refuse(url, timeout):
        raise urllib.error.URLError("unreachable")

    monkeypatch.setattr(urllib.request, "urlopen", refuse)
    assert RemotePublicCertificate._download("https://203.0.113.5/lego.tar.gz") is None


def test_cloudflare_without_a_token_makes_no_request(monkeypatch):
    monkeypatch.setattr(
        urllib.request, "urlopen", lambda *a, **k: pytest.fail("requested without a token")
    )
    status, body = RemotePublicCertificate._cloudflare("GET", "/zones")
    assert status == 0 and "no Cloudflare token" in body["errors"][0]["message"]


def test_cloudflare_gets_the_token_as_a_bearer_and_never_returns_it(monkeypatch):
    _token("cf-secret-token\n")
    seen = {}

    class Reply(io.BytesIO):
        status = 200

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

    def urlopen(request, timeout):
        seen["auth"] = request.get_header("Authorization")
        seen["data"] = request.data
        return Reply(b'{"result": []}')

    monkeypatch.setattr(urllib.request, "urlopen", urlopen)
    assert RemotePublicCertificate._cloudflare("POST", "/x", {"a": 1}) == (200, {"result": []})
    assert seen["auth"] == "Bearer cf-secret-token" and json.loads(seen["data"]) == {"a": 1}


def test_a_cloudflare_error_page_that_is_not_json_is_an_empty_body(monkeypatch):
    _token()

    def refuse(request, timeout):
        raise urllib.error.HTTPError(request.full_url, 502, "bad", {}, io.BytesIO(b"<html>"))

    monkeypatch.setattr(urllib.request, "urlopen", refuse)
    assert RemotePublicCertificate._cloudflare("GET", "/zones") == (502, {})


def test_a_cloudflare_error_with_a_json_body_keeps_the_body(monkeypatch):
    _token()

    def refuse(request, timeout):
        raise urllib.error.HTTPError(
            request.full_url, 403, "no", {}, io.BytesIO(b'{"errors": [{"message": "denied"}]}')
        )

    monkeypatch.setattr(urllib.request, "urlopen", refuse)
    assert RemotePublicCertificate._cloudflare("GET", "/zones") == (
        403,
        {"errors": [{"message": "denied"}]},
    )


def test_an_unreachable_or_garbled_cloudflare_is_status_zero_naming_only_the_error_type(
    monkeypatch,
):
    _token()

    class Garbled(io.BytesIO):
        status = 200

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

    monkeypatch.setattr(urllib.request, "urlopen", lambda r, timeout: Garbled(b"not json"))
    status, body = RemotePublicCertificate._cloudflare("GET", "/zones")
    assert status == 0 and body == {"errors": [{"message": "JSONDecodeError"}]}

    def down(request, timeout):
        raise urllib.error.URLError("cf-secret-token in a message")

    monkeypatch.setattr(urllib.request, "urlopen", down)
    status, body = RemotePublicCertificate._cloudflare("GET", "/zones")
    assert status == 0 and "secret" not in json.dumps(body)


def test_a_cloudflare_reply_that_is_not_an_object_is_an_empty_body_not_a_crash(monkeypatch):
    _token()

    class Reply(io.BytesIO):
        status = 200

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

    monkeypatch.setattr(urllib.request, "urlopen", lambda r, timeout: Reply(b'["x"]'))
    assert RemotePublicCertificate._cloudflare("GET", "/zones") == (200, {})
    assert RemotePublicCertificate.zone_id(BOX) is None


def test_a_server_that_cannot_be_reached_has_no_served_certificate(monkeypatch):
    def refuse(address, timeout):
        raise ConnectionRefusedError()

    monkeypatch.setattr(socket, "create_connection", refuse)
    assert RemotePublicCertificate._served_der("127.0.0.1", 33443, BOX) is None


def test_the_token_is_none_when_missing_or_blank():
    assert RemotePublicCertificate.token() is None
    _token("  \n")
    assert RemotePublicCertificate.token() is None
    _token(" abc \n")
    assert RemotePublicCertificate.token() == "abc"


# -- reading certificates


def test_a_fingerprint_is_the_sha256_of_the_leafs_der_for_a_chain():
    leaf, other = b"leaf-der", b"intermediate-der"
    chain = ssl.DER_cert_to_PEM_cert(leaf) + ssl.DER_cert_to_PEM_cert(other)
    expected = hashlib.sha256(leaf).hexdigest()
    assert RemotePublicCertificate.fingerprint(chain) == expected
    assert RemotePublicCertificate.fingerprint(leaf) == expected
    path = RemoteSettings.path("chain.pem")
    RemoteSettings.write_private("chain.pem", chain)
    assert RemotePublicCertificate.fingerprint(path) == expected


def test_no_certificate_gives_no_fingerprint_and_garbage_is_not_a_raise():
    assert RemotePublicCertificate.fingerprint(None) is None
    assert RemotePublicCertificate.fingerprint(RemoteSettings.path("missing.pem")) is None
    assert RemotePublicCertificate.fingerprint("no certificate here") is None
    garbage = "-----BEGIN CERTIFICATE-----\n!!!not base64!!!\n-----END CERTIFICATE-----\n"
    assert RemotePublicCertificate.fingerprint(garbage) is None


def _enddate(years=1):
    when = datetime.datetime.now(datetime.UTC) + datetime.timedelta(days=365 * years + 5)
    return when.strftime("notAfter=%b %d %H:%M:%S %Y GMT")


def test_a_certificates_issuer_and_days_left_are_read_from_openssl(monkeypatch):
    out = f"{_enddate()}\nissuer=\n    organizationName = Let's Encrypt\n    commonName = E7\n"
    _commands(monkeypatch, {"openssl": _done([], out)})
    facts = RemotePublicCertificate.describe(RemoteSettings.path("c.pem"))
    assert facts["issuer"] == "Let's Encrypt E7" and 360 <= facts["days"] <= 371


def test_an_issuer_with_no_name_is_called_unknown(monkeypatch):
    _commands(monkeypatch, {"openssl": _done([], _enddate() + "\n")})
    assert RemotePublicCertificate.describe(RemoteSettings.path("c.pem"))["issuer"] == "unknown"


@pytest.mark.parametrize(
    "out, code",
    [
        ("", 1),
        ("issuer=\n    commonName = X\n", 0),
        ("notAfter=next Tuesday\n", 0),
        ("garbage \x00 output", 0),
    ],
)
def test_an_openssl_reply_that_has_no_usable_end_date_is_none(monkeypatch, out, code):
    _commands(monkeypatch, {"openssl": _done([], out, code)})
    assert RemotePublicCertificate.describe(RemoteSettings.path("c.pem")) is None


# -- lego


def _pin(monkeypatch, data, arch="amd64"):
    monkeypatch.setattr(
        module.platform, "machine", lambda: "x86_64" if arch == "amd64" else "aarch64"
    )
    monkeypatch.setattr(RemotePublicCertificate, "_download", classmethod(lambda cls, url: data))
    monkeypatch.setitem(module.LEGO_ARCHIVES, arch, hashlib.sha256(data or b"").hexdigest())


def test_an_unsupported_architecture_downloads_no_lego(monkeypatch):
    monkeypatch.setattr(module.platform, "machine", lambda: "riscv64")
    monkeypatch.setattr(
        RemotePublicCertificate,
        "_download",
        classmethod(lambda cls, url: pytest.fail("downloaded")),
    )
    assert RemotePublicCertificate.lego() is None


def test_a_failed_lego_download_is_none(monkeypatch):
    monkeypatch.setattr(module.platform, "machine", lambda: "x86_64")
    monkeypatch.setattr(RemotePublicCertificate, "_download", classmethod(lambda cls, url: None))
    assert RemotePublicCertificate.lego() is None


@pytest.mark.parametrize(
    "members",
    [
        [("README", b"r")],
        [("lego", b"")],
        [("bin/lego", b"binary")],
    ],
)
def test_an_archive_without_a_usable_top_level_lego_installs_nothing(monkeypatch, members):
    _pin(monkeypatch, _archive(*members))
    assert RemotePublicCertificate.lego() is None
    assert not list(RemoteSettings.path("acme").rglob("lego-*"))


def test_lego_is_kept_private_and_executable_for_its_owner_only(monkeypatch):
    _pin(monkeypatch, _archive(("lego", b"#!/bin/sh\n")))
    binary = RemotePublicCertificate.lego()
    assert binary is not None and binary.read_bytes() == b"#!/bin/sh\n"
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(binary) and is_private_path(binary.parent)
    else:
        assert stat.S_IMODE(binary.stat().st_mode) == 0o700
        assert stat.S_IMODE(binary.parent.stat().st_mode) == 0o700
    monkeypatch.setattr(
        RemotePublicCertificate, "_download", classmethod(lambda cls, url: pytest.fail("again"))
    )
    assert RemotePublicCertificate.lego() == binary, "a binary already there is not fetched again"


# -- the ACME account


def _write_account(text, staging=False):
    host = "acme-staging-v02.api.letsencrypt.org" if staging else "acme-v02.api.letsencrypt.org"
    folder = RemotePublicCertificate.folder(staging) / "accounts" / host / module.ACCOUNT_ID
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "account.json").write_text(text, encoding="utf-8")


@pytest.mark.parametrize(
    "text",
    [
        "not json",
        "[]",
        '{"registration": "x"}',
        '{"registration": {"accountURL": 5}}',
        '{"registration": {"accountURL": "http://plain.example.org/acct"}}',
        '{"registration": {"accountURL": "file:///etc/passwd"}}',
        '{"registration": {"accountURL": NaN}}',
        '{"registration": {"accountURL": "https://acme.exam',
        "",
    ],
)
@pytest.mark.parametrize("staging", [False, True])
def test_an_account_file_that_cannot_be_used_stops_before_the_caa_records(
    monkeypatch, caplog, text, staging
):
    """Without its account the name's CAA records would no longer allow the next renewal."""
    assert RemotePublicCertificate.account_url(staging) is None, "absent: never registered"
    _write_account(json.dumps({"registration": {"accountURL": ACCOUNT}}), staging=not staging)
    _write_account(text, staging=staging)
    monkeypatch.setattr(RemotePublicCertificate, "token", classmethod(lambda cls: "t"))
    monkeypatch.setattr(RemotePublicCertificate, "lego", classmethod(lambda cls: Path("/lego")))
    monkeypatch.setattr(
        RemotePublicCertificate,
        "ensure_caa",
        classmethod(lambda cls, name, urls: pytest.fail(f"CAA records for {urls}")),
    )
    calls = _commands(monkeypatch)
    assert RemotePublicCertificate.obtain("box.example.org") is False
    assert calls == [], "nothing is registered in its place"
    host = "acme-staging-v02" if staging else "acme-v02"
    assert "account.json" in caplog.text and host in caplog.text


def test_an_existing_account_is_not_registered_again(monkeypatch):
    _write_account(json.dumps({"registration": {"accountURL": ACCOUNT}}))
    calls = _commands(monkeypatch)
    assert RemotePublicCertificate.register(RemoteSettings.path("lego"), False) == ACCOUNT
    assert calls == []


def test_a_failed_registration_is_none_and_its_log_hides_token_lines(monkeypatch, caplog):
    result = _done([], err="line one\nusing token cf-secret-token\nthe real error", code=1)
    _commands(monkeypatch, {"register": result})
    with caplog.at_level("ERROR"):
        assert RemotePublicCertificate.register(RemoteSettings.path("lego"), False) is None
    assert "the real error" in caplog.text and "cf-secret-token" not in caplog.text


def test_a_registration_that_leaves_no_account_file_is_none(monkeypatch):
    _commands(monkeypatch)
    assert RemotePublicCertificate.register(RemoteSettings.path("lego"), False) is None


def test_the_tail_of_a_failure_is_the_last_three_lines_cut_to_600_characters():
    result = _done([], err="\n".join(f"line {i}" for i in range(10)))
    assert RemotePublicCertificate._tail(result) == "line 7 | line 8 | line 9"
    assert len(RemotePublicCertificate._tail(_done([], out="x" * 2000))) == 600
    assert RemotePublicCertificate._tail(_done([])) == ""


# -- obtaining


def _obtain_ready(monkeypatch):
    _token()
    binary = RemoteSettings.path("lego")
    monkeypatch.setattr(RemotePublicCertificate, "lego", classmethod(lambda cls: binary))
    monkeypatch.setattr(
        RemotePublicCertificate, "register", classmethod(lambda cls, b, s, a=None: ACCOUNT)
    )
    monkeypatch.setattr(RemotePublicCertificate, "ensure_caa", classmethod(lambda cls, n, a: True))


def test_obtaining_stops_at_each_missing_step_and_runs_lego_only_at_the_end(monkeypatch):
    calls = _commands(monkeypatch)
    assert RemotePublicCertificate.obtain(BOX) is False, "no token"
    _obtain_ready(monkeypatch)
    monkeypatch.setattr(RemotePublicCertificate, "lego", classmethod(lambda cls: None))
    assert RemotePublicCertificate.obtain(BOX) is False, "no lego"
    _obtain_ready(monkeypatch)
    monkeypatch.setattr(
        RemotePublicCertificate, "register", classmethod(lambda cls, b, s, a=None: None)
    )
    assert RemotePublicCertificate.obtain(BOX) is False, "no account"
    _obtain_ready(monkeypatch)
    monkeypatch.setattr(RemotePublicCertificate, "ensure_caa", classmethod(lambda cls, n, a: False))
    assert RemotePublicCertificate.obtain(BOX) is False, "no CAA record"
    assert calls == [], "lego never ran before every check passed"


def test_a_lego_run_that_fails_or_leaves_no_certificate_is_false(monkeypatch):
    _obtain_ready(monkeypatch)
    _commands(monkeypatch, {"run": _done([], err="boom", code=1)})
    assert RemotePublicCertificate.obtain(BOX) is False
    _commands(monkeypatch)
    assert RemotePublicCertificate.obtain(BOX) is False, "exit 0 but no file"
    RemotePublicCertificate.files(BOX)[0].parent.mkdir(parents=True)
    RemotePublicCertificate.files(BOX)[0].write_text("crt", encoding="utf-8")
    assert RemotePublicCertificate.obtain(BOX) is True


# -- a refused renewal hint (dreamference/ragon-tracker#5708)

ARI_REFUSAL = (
    "acme: error: 403 :: POST :: https://ca.example/acme/new-order :: "
    "urn:ietf:params:acme:error:unauthorized :: Could not validate ARI replaces field: requester "
    "account did not request the certificate being replaced by this order"
)


def _refusing_lego(monkeypatch, dns_name, first=ARI_REFUSAL, second=None):
    """A lego that refuses the order while the hint is sent, and (by default) accepts it without.

    Like lego with more than `--renew-days` left, a second try that is not forced exits 0 and
    places no order.
    """
    _obtain_ready(monkeypatch)
    certificate = RemotePublicCertificate.files(dns_name)[0]
    certificate.parent.mkdir(parents=True, exist_ok=True)
    certificate.write_text("crt", encoding="utf-8")
    monkeypatch.setattr(
        RemotePublicCertificate,
        "describe",
        classmethod(lambda cls, path: {"issuer": "x", "days": 27}),
    )
    calls = []

    def fake(cls, argv, env=None, timeout=0):
        calls.append(argv)
        error = second if "--ari-disable" in argv else first
        if not error and "--renew-force" in argv:
            Path(argv[argv.index("--path") + 1], "certificates").mkdir(parents=True, exist_ok=True)
            name = argv[argv.index("--domains") + 1]
            RemotePublicCertificate.files(name)[0].write_text("new crt", encoding="utf-8")
        return _done(argv, err=error, code=1) if error else _done(argv)

    monkeypatch.setattr(RemotePublicCertificate, "_run", classmethod(fake))
    return calls


@pytest.mark.parametrize(
    "dns_name, account",
    [(BOX, module.ACCOUNT_ID), ("relay.example.org", "ragon-relay")],
    ids=["public", "relay"],
)
@pytest.mark.parametrize(
    "error",
    [
        pytest.param(ARI_REFUSAL, id="legacy"),
        pytest.param(
            "retry: acme: error: 403 :: urn:ietf:params:acme:error:unauthorized :: "
            "Could not validate ARI 'replaces' field :: requester account did not request the "
            "certificate being replaced by this order",
            id="live",
        ),
    ],
)
def test_a_refused_renewal_hint_is_tried_once_more_without_it(
    monkeypatch, caplog, dns_name, account, error
):
    calls = _refusing_lego(monkeypatch, dns_name, first=error)
    with caplog.at_level("WARNING"):
        if account == module.ACCOUNT_ID:
            assert RemotePublicCertificate.obtain(dns_name) is True
        else:
            assert RemoteRelayCertificate.obtain(dns_name) is True
    assert ["--ari-disable" in argv for argv in calls] == [False, True]
    assert all(argv[argv.index("--account-id") + 1] == account for argv in calls)
    added = ("--ari-disable", "--renew-force")
    assert [argv for argv in calls[1] if argv not in added] == calls[0]
    assert "--renew-force" in calls[1] and "--renew-force" not in calls[0]
    assert RemotePublicCertificate.files(dns_name)[0].read_text(encoding="utf-8") == "new crt"
    assert "without the hint" in caplog.text


@pytest.mark.parametrize(
    "error",
    [
        "acme: error: 403 :: urn:ietf:params:acme:error:unauthorized :: account is deactivated",
        "acme: error: 403 :: urn:ietf:params:acme:error:caa :: CAA record forbids issuance",
    ],
)
def test_any_other_refusal_gets_no_second_try(monkeypatch, caplog, error):
    calls = _refusing_lego(monkeypatch, BOX, first=error)
    with caplog.at_level("ERROR"):
        assert RemotePublicCertificate.obtain(BOX) is False
    assert len(calls) == 1
    assert error in caplog.text


def test_a_second_try_that_fails_says_why_and_how_long_is_left(monkeypatch, caplog):
    calls = _refusing_lego(monkeypatch, BOX, second="the CA is down")
    with caplog.at_level("ERROR"):
        assert RemotePublicCertificate.obtain(BOX) is False
    assert len(calls) == 2
    assert "the CA is down" in caplog.text and "27 days left" in caplog.text


def test_a_second_try_that_leaves_the_old_certificate_is_not_a_success(monkeypatch, caplog):
    _refusing_lego(monkeypatch, BOX)
    refusing = RemotePublicCertificate._run

    def no_order(cls, argv, env=None, timeout=0):
        if "--ari-disable" in argv:
            return _done(argv)
        return refusing(argv, env=env, timeout=timeout)

    monkeypatch.setattr(RemotePublicCertificate, "_run", classmethod(no_order))
    with caplog.at_level("ERROR"):
        assert RemotePublicCertificate.obtain(BOX) is False
    assert "27 days left" in caplog.text


def test_a_normal_renewal_keeps_the_hint(monkeypatch):
    calls = _refusing_lego(monkeypatch, BOX, first=None)
    assert RemotePublicCertificate.obtain(BOX) is True
    assert len(calls) == 1
    assert "--ari-disable" not in calls[0] and "--renew-force" not in calls[0]


@pytest.mark.parametrize("fault", ["read-only unit", "daemon-reload"])
def test_a_notice_that_cannot_be_updated_stops_no_renewal(monkeypatch, caplog, fault):
    RemoteSettings.write(
        {"dns_name": BOX, "public_certificate": True, "relay_name": "relay.example.org"}
    )
    _commands(monkeypatch)
    assert RemotePublicCertificate.install_timer() is True
    calls = _refusing_lego(monkeypatch, BOX, first=None)
    lego = RemotePublicCertificate._run
    # What follows an order (the control plane's copy, the push to the box) is not the subject.
    monkeypatch.setattr(RemotePublicCertificate, "due", classmethod(lambda cls, name: False))
    monkeypatch.setattr(RemoteRelayCertificate, "pushed", classmethod(lambda cls, r, n: True))

    def run(cls, argv, env=None, timeout=0):
        if fault == "daemon-reload" and "daemon-reload" in argv:
            return _done(argv, err="Failed to connect to bus", code=1)
        return lego(argv, env=env, timeout=timeout)

    monkeypatch.setattr(RemotePublicCertificate, "_run", classmethod(run))
    relay = RemotePublicCertificate.files("relay.example.org")[0]
    relay.write_text("crt", encoding="utf-8")
    alert = RemoteControlPlane.unit_dir() / module.CERTIFICATE_ALERT_UNIT
    if fault == "read-only unit":
        alert.chmod(0o400)
    with caplog.at_level("WARNING"):
        RemoteAccess.certificate_renew()
    ordered = [argv[argv.index("--domains") + 1] for argv in calls if "--domains" in argv]
    assert ordered == [BOX, "relay.example.org"]
    said = [r.getMessage() for r in caplog.records if "failure notice" in r.getMessage()]
    assert len(said) == 1 and "\n" not in said[0]


def test_the_notice_of_a_failed_renewal_names_the_days_left(monkeypatch):
    RemoteSettings.write(
        {"dns_name": BOX, "public_certificate": True, "relay_name": "relay.example.org"}
    )
    _commands(monkeypatch)
    assert RemotePublicCertificate.install_timer() is True
    _refusing_lego(monkeypatch, BOX, second="the CA is down")
    relay = RemotePublicCertificate.files("relay.example.org")[0]
    relay.write_text("crt", encoding="utf-8")
    assert RemoteAccess.certificate_renew() == 1
    alert = (RemoteControlPlane.unit_dir() / module.CERTIFICATE_ALERT_UNIT).read_text()
    assert "public certificate: 27 days left" in alert
    assert "relay certificate: 27 days left" in alert


# -- CAA


def test_the_caa_records_allow_the_given_accounts_by_dns_01_and_forbid_wildcards():
    records = RemotePublicCertificate.caa_records([ACCOUNT + "2", ACCOUNT, ACCOUNT])
    assert [r["tag"] for r in records] == ["issue", "issue", "issuewild"]
    assert records[0]["value"].endswith(f"accounturi={ACCOUNT}")
    assert "validationmethods=dns-01" in records[0]["value"]
    assert records[-1]["value"] == ";"


def test_the_zone_is_looked_up_from_the_full_name_up_and_never_for_a_bare_tld(monkeypatch):
    asked = []

    def reply(cls, method, path, body=None):
        asked.append(path)
        if path.endswith("name=example.org"):
            return 200, {"result": [{"id": "z1"}]}
        return 200, {"result": []}

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(reply))
    assert RemotePublicCertificate.zone_id("A.Remote.Example.org.") == "z1"
    assert asked == [
        "/zones?name=a.remote.example.org",
        "/zones?name=remote.example.org",
        "/zones?name=example.org",
    ]
    asked.clear()
    assert RemotePublicCertificate.zone_id("host.invalid.test") is None
    assert "/zones?name=test" not in asked


def _listing(records):
    """Cloudflare's answer when the page holds every record of the query."""
    count = len(records)
    info = {"page": 1, "per_page": 100, "count": count, "total_count": count, "total_pages": 1}
    return {"success": True, "result": records, "result_info": info}


def _cloudflare(monkeypatch, zone, existing, post_status=200, listing=None):
    calls = []

    def fake(cls, method, path, body=None):
        calls.append((method, path, body))
        if path.startswith("/zones?"):
            return 200, {"result": [{"id": "z1"}] if zone else []}
        if method == "GET":
            if listing is not None:
                return 200, listing
            return (200, _listing(existing)) if existing is not None else (500, {})
        if method == "POST":
            return post_status, {"errors": [{"message": "no"}, "junk"]}
        return 200, {}

    monkeypatch.setattr(RemotePublicCertificate, "_cloudflare", classmethod(fake))
    return calls


def test_no_zone_means_no_caa_record_is_written(monkeypatch):
    calls = _cloudflare(monkeypatch, zone=False, existing=[])
    assert RemotePublicCertificate.ensure_caa(BOX, [ACCOUNT]) is False
    assert all(method == "GET" for method, *_ in calls)


def test_a_caa_listing_that_fails_changes_nothing(monkeypatch):
    calls = _cloudflare(monkeypatch, zone=True, existing=None)
    assert RemotePublicCertificate.ensure_caa(BOX, [ACCOUNT]) is False
    assert [m for m, *_ in calls] == ["GET", "GET"]


STALE = {"id": "old1", "data": {"flags": 0, "tag": "issue", "value": "evil-ca.example"}}


@pytest.mark.parametrize(
    "said",
    [
        {},
        {"result_info": None},
        {"result_info": "1 of 1"},
        {"result_info": {}},
        {"result_info": {"page": 1, "per_page": 1, "total_pages": 2}},
        {"result_info": {"count": 1, "per_page": 1, "cursor": "next"}},
        {"result_info": {"page": 1, "per_page": 1, "count": 1, "total_count": 2}},
        {"result_info": {"total_count": 0}},
        {"result_info": {"total_count": "1"}},
        {"result_info": {"total_count": True}},
        {"result_info": {"total_count": None}},
        {"result_info": {"total_count": 1, "total_pages": 2}},
        {"result_info": {"total_count": 1, "page": 2}},
        {"result_info": {"total_count": 1, "count": 2}},
        {"result_info": {"total_count": 1}, "success": False},
    ],
)
def test_a_caa_listing_not_known_to_be_whole_stops_the_issue_before_any_change(
    monkeypatch, caplog, said
):
    calls = _cloudflare(monkeypatch, zone=True, existing=[], listing={"result": [STALE], **said})
    ensure_caa = RemotePublicCertificate.ensure_caa
    _obtain_ready(monkeypatch)
    monkeypatch.setattr(RemotePublicCertificate, "ensure_caa", ensure_caa)
    monkeypatch.setattr(RemotePublicCertificate, "account_url", classmethod(lambda *_: ACCOUNT))
    lego = _commands(monkeypatch)
    with caplog.at_level("ERROR"):
        assert RemotePublicCertificate.obtain(BOX) is False
    assert [method for method, *_ in calls] == ["GET", "GET"]
    assert lego == [], "no certificate is asked for"
    assert "nothing was changed" in caplog.text


@pytest.mark.parametrize(
    "odd",
    [
        "junk entry",
        None,
        {"id": "odd"},
        {"id": "odd", "data": None},
        {"id": "odd", "data": "0 issue x"},
        {"id": "odd", "data": {"tag": "issue", "value": "x"}},
        {"id": "odd", "data": {"flags": "0", "tag": "issue", "value": "x"}},
        {"id": "odd", "data": {"flags": True, "tag": "issue", "value": "x"}},
        {"id": "odd", "data": {"flags": 256, "tag": "issue", "value": "x"}},
        {"id": "odd", "data": {"flags": -1, "tag": "issue", "value": "x"}},
        {"id": "odd", "data": {"flags": 0, "value": "x"}},
        {"id": "odd", "data": {"flags": 0, "tag": "is sue", "value": "x"}},
        {"id": "odd", "data": {"flags": 0, "tag": "issue"}},
        {"id": "odd", "data": {"flags": 0, "tag": "issue", "value": 7}},
        {"data": {"flags": 0, "tag": "issue", "value": "x"}},
        {"id": "", "data": {"flags": 0, "tag": "issue", "value": "x"}},
        {"id": 7, "data": {"flags": 0, "tag": "issue", "value": "x"}},
        {**STALE, "type": "A"},
        {**STALE, "name": "other.example.org"},
    ],
)
def test_a_listed_caa_record_that_cannot_be_read_changes_nothing(monkeypatch, caplog, odd):
    calls = _cloudflare(monkeypatch, zone=True, existing=[STALE, odd])
    with caplog.at_level("ERROR"):
        assert RemotePublicCertificate.ensure_caa(BOX, [ACCOUNT]) is False
    assert [method for method, *_ in calls] == ["GET", "GET"]
    assert "nothing was changed" in caplog.text


def test_records_already_right_are_left_alone(monkeypatch):
    existing = [
        {"id": str(i), "data": data}
        for i, data in enumerate(RemotePublicCertificate.caa_records([ACCOUNT]))
    ]
    calls = _cloudflare(monkeypatch, zone=True, existing=existing)
    assert RemotePublicCertificate.ensure_caa(BOX, [ACCOUNT]) is True
    assert [m for m, *_ in calls] == ["GET", "GET"]


def test_wrong_records_are_deleted_and_the_right_ones_posted(monkeypatch):
    stale = [{"id": "old1", "data": {"flags": 0, "tag": "issue", "value": "evil-ca.example"}}]
    calls = _cloudflare(monkeypatch, zone=True, existing=stale)
    assert RemotePublicCertificate.ensure_caa(BOX, [ACCOUNT]) is True
    methods = [(m, p.rsplit("/", 1)[-1]) for m, p, _ in calls[2:]]
    assert [m for m, _ in methods[:2]] == ["POST", "POST"] and methods[2] == ("DELETE", "old1")


def test_a_refused_caa_record_leaves_the_old_ones_in_place(monkeypatch):
    """The old records were deleted first: a refused POST left the box's name without a CAA record."""
    stale = [{"id": "old1", "data": {"flags": 0, "tag": "issue", "value": "letsencrypt.org"}}]
    calls = _cloudflare(monkeypatch, zone=True, existing=stale, post_status=403)
    assert RemotePublicCertificate.ensure_caa(BOX, [ACCOUNT]) is False
    assert "DELETE" not in [m for m, *_ in calls]


def test_a_refused_caa_record_is_false_and_the_log_names_the_messages(monkeypatch, caplog):
    _cloudflare(monkeypatch, zone=True, existing=[], post_status=403)
    with caplog.at_level("ERROR"):
        assert RemotePublicCertificate.ensure_caa(BOX, [ACCOUNT]) is False
    assert "refused a CAA record" in caplog.text and "['no']" in caplog.text


# -- the served certificate


def _serving(monkeypatch, running=True, restarted=True):
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: running))
    monkeypatch.setattr(RemoteControlPlane, "restart", classmethod(lambda cls: restarted))


def test_the_served_key_is_written_private_and_nothing_restarts_when_the_container_is_down(
    monkeypatch,
):
    _serving(monkeypatch, running=False)
    monkeypatch.setattr(
        RemoteControlPlane, "restart", classmethod(lambda cls: pytest.fail("restarted"))
    )
    assert RemotePublicCertificate.serve(BOX, "crt", "key") is True
    crt, key = RemotePublicCertificate.served_files()
    assert (crt.read_text(), key.read_text()) == ("crt", "key")
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(key)
    else:
        assert stat.S_IMODE(key.stat().st_mode) == 0o600


def test_a_restart_docker_refuses_is_a_failed_serve(monkeypatch):
    _serving(monkeypatch, restarted=False)
    assert RemotePublicCertificate.serve(BOX, "crt", "key") is False


def test_a_serve_succeeds_only_when_the_new_leaf_is_what_loopback_presents(monkeypatch):
    _serving(monkeypatch)
    pem = ssl.DER_cert_to_PEM_cert(b"new-leaf")
    monkeypatch.setattr(module.time, "sleep", lambda s: None)
    answers = iter([None, b"old-leaf", b"new-leaf"])
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: next(answers))
    )
    assert RemotePublicCertificate.serve(BOX, pem, "key") is True


def test_a_serve_that_never_shows_the_new_leaf_is_false_after_the_wait(monkeypatch, caplog):
    _serving(monkeypatch)
    clock = iter(range(0, 100000, 40))
    monkeypatch.setattr(module.time, "monotonic", lambda: next(clock))
    monkeypatch.setattr(module.time, "sleep", lambda s: None)
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: b"old-leaf")
    )
    with caplog.at_level("ERROR"):
        assert (
            RemotePublicCertificate.serve(BOX, ssl.DER_cert_to_PEM_cert(b"new-leaf"), "k") is False
        )
    assert "did not come back" in caplog.text


def test_the_served_certificate_is_due_when_it_differs_from_legos(monkeypatch):
    crt = RemotePublicCertificate.files(BOX)[0]
    crt.parent.mkdir(parents=True)
    crt.write_text(ssl.DER_cert_to_PEM_cert(b"one"), encoding="utf-8")
    assert RemotePublicCertificate.due(BOX) is True, "nothing served yet"
    RemoteSettings.write_private("server/tls.crt", ssl.DER_cert_to_PEM_cert(b"one"))
    assert RemotePublicCertificate.due(BOX) is False
    RemoteSettings.write_private("server/tls.crt", ssl.DER_cert_to_PEM_cert(b"two"))
    assert RemotePublicCertificate.due(BOX) is True


@pytest.mark.parametrize("fault", ["docker refuses the restart", "the old leaf stays"])
def test_a_reload_that_was_not_seen_is_due_until_the_control_plane_shows_the_leaf(
    monkeypatch, fault
):
    crt, key = RemotePublicCertificate.files(BOX)
    crt.parent.mkdir(parents=True)
    crt.write_text(ssl.DER_cert_to_PEM_cert(b"new-leaf"), encoding="utf-8")
    key.write_text("key", encoding="utf-8")
    restarted, presented = [fault != "docker refuses the restart"], [b"old-leaf"]
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: True))
    monkeypatch.setattr(RemoteControlPlane, "restart", classmethod(lambda cls: restarted[0]))
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: presented[0])
    )
    clock = iter(range(0, 100000, 40))
    monkeypatch.setattr(module.time, "monotonic", lambda: next(clock))
    monkeypatch.setattr(module.time, "sleep", lambda s: None)
    assert RemotePublicCertificate.install(BOX) is False
    assert RemotePublicCertificate.due(BOX) is True, "the next daily run tries again"
    restarted[0], presented[0] = True, b"new-leaf"
    assert RemotePublicCertificate.install(BOX) is True
    assert RemotePublicCertificate.due(BOX) is False, "seen: nothing is left to do"


def _installed_before_the_marker(monkeypatch, *, running=True, presented=b"new-leaf"):
    """An older version's failed reload: lego's pair is on disk already, and no marker is."""
    crt, key = RemotePublicCertificate.files(BOX)
    crt.parent.mkdir(parents=True)
    crt.write_text(ssl.DER_cert_to_PEM_cert(b"new-leaf"), encoding="utf-8")
    key.write_text("key", encoding="utf-8")
    RemoteSettings.write_private("server/tls.crt", crt.read_text(encoding="utf-8"))
    RemoteSettings.write_private("server/tls.key", "key")
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: running))
    monkeypatch.setattr(
        RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: presented)
    )


@pytest.mark.parametrize("presented", [b"old-leaf", None])
def test_a_live_leaf_that_is_not_the_one_on_disk_is_due_without_a_marker(monkeypatch, presented):
    _installed_before_the_marker(monkeypatch, presented=presented)
    assert RemotePublicCertificate.due(BOX) is True


@pytest.mark.parametrize("state", [{}, {"running": False, "presented": None}])
def test_a_pair_that_is_presented_or_waits_for_the_next_start_is_not_due(monkeypatch, state):
    _installed_before_the_marker(monkeypatch, **state)
    assert RemotePublicCertificate.due(BOX) is False


@pytest.mark.parametrize("key", ["an older key", None])
def test_a_served_key_that_is_not_legos_is_due_beside_the_right_certificate(monkeypatch, key):
    _installed_before_the_marker(monkeypatch)
    RemoteSettings.path("server/tls.key").unlink()
    if key is not None:
        RemoteSettings.write_private("server/tls.key", key)
    assert RemotePublicCertificate.due(BOX) is True


def test_the_daily_renewal_reloads_what_an_older_version_left_unloaded(monkeypatch, capsys):
    """The command's own path: it must not say that nothing is due."""
    from dreamference.remote import RemoteAccess

    _installed_before_the_marker(monkeypatch, presented=b"old-leaf")
    restarts = []

    def restart(cls):
        restarts.append(True)
        monkeypatch.setattr(
            RemotePublicCertificate, "_served_der", classmethod(lambda cls, h, p, n: b"new-leaf")
        )
        return True

    monkeypatch.setattr(RemoteControlPlane, "restart", classmethod(restart))
    monkeypatch.setattr(RemotePublicCertificate, "obtain", classmethod(lambda cls, name: True))
    assert RemoteAccess._renew_control_plane(BOX) is True and restarts == [True]
    assert "Not due" not in capsys.readouterr().out
    assert RemoteAccess._renew_control_plane(BOX) is True and restarts == [True]
    assert "Not due" in capsys.readouterr().out


# -- the renewal timer


def test_the_renewal_units_alert_the_owner_on_failure_and_run_in_the_batch_slice():
    units = RemotePublicCertificate.timer_units()
    service = units[module.CERTIFICATE_SERVICE_UNIT]
    assert f"OnFailure={module.CERTIFICATE_ALERT_UNIT}" in service
    assert "remote certificate renew" in service and "ragon-batch.slice" in service
    assert "Persistent=true" in units[module.CERTIFICATE_TIMER_UNIT]
    assert "owner-notify" in units[module.CERTIFICATE_ALERT_UNIT]


def test_the_timer_is_not_up_when_systemd_refuses_it(monkeypatch):
    calls = _commands(monkeypatch, {"enable": _done([], code=1)})
    assert RemotePublicCertificate.install_timer() is False
    assert len(calls) == 2
    for name in RemotePublicCertificate.timer_units():
        assert (RemoteControlPlane.unit_dir() / name).is_file()


def test_removing_the_timer_deletes_the_units_and_a_second_removal_is_harmless(monkeypatch):
    _commands(monkeypatch)
    RemotePublicCertificate.install_timer()
    calls = _commands(monkeypatch)
    RemotePublicCertificate.remove_timer()
    for name in RemotePublicCertificate.timer_units():
        assert not (RemoteControlPlane.unit_dir() / name).exists()
    assert calls[0][-1] == module.CERTIFICATE_TIMER_UNIT and calls[-1][-1] == "daemon-reload"
    RemotePublicCertificate.remove_timer()


def test_the_timers_state_is_systemds_word_or_unknown(monkeypatch):
    _commands(monkeypatch, {"is-active": _done([], "inactive\n", 3)})
    assert RemotePublicCertificate.timer_state() == "inactive"
    _commands(monkeypatch, {"is-active": _done([], "", 127)})
    assert RemotePublicCertificate.timer_state() == "unknown"


def test_remote_public_certificate_install_serves_what_lego_left_on_disk(monkeypatch, tmp_path):
    certificate = tmp_path / "box.crt"
    key = tmp_path / "box.key"
    certificate.write_text("CERT-PEM", encoding="utf-8")
    key.write_text("KEY-PEM", encoding="utf-8")
    served = []
    monkeypatch.setattr(
        RemotePublicCertificate, "files", classmethod(lambda cls, name: (certificate, key))
    )
    monkeypatch.setattr(
        RemotePublicCertificate,
        "serve",
        classmethod(lambda cls, name, crt, k: served.append((name, crt, k)) or True),
    )
    assert RemotePublicCertificate.install(BOX) is True
    assert served == [(BOX, "CERT-PEM", "KEY-PEM")]


@pytest.fixture
def pebble_lego(monkeypatch, tmp_path):
    fixture = os.environ.get("RAGON_PEBBLE_FIXTURE")
    if fixture is None:
        pytest.skip("run scripts/remote_acceptance/public-certificate-pebble.sh")
    fixtures = Path(fixture)
    acme_port = int(os.environ["RAGON_PEBBLE_ACME_PORT"])
    dns_resolver = os.environ["RAGON_PEBBLE_DNS_RESOLVER"]
    dns_api_port = int(os.environ["RAGON_PEBBLE_DNS_API_PORT"])

    # lego computes the real DNS-01 TXT value. Its exec provider places that
    # value in challtestsrv in place of using the live Cloudflare API.
    dns_hook = tmp_path / "pebble-dns"
    dns_hook.write_text(
        f"""#!{sys.executable}
import json
import sys
import urllib.request

action, fqdn, value = sys.argv[1:]
if action == "present":
    route = "set-txt"
    data = {{"host": fqdn, "value": value}}
else:
    assert action == "cleanup"
    route = "clear-txt"
    data = {{"host": fqdn}}
opener = urllib.request.build_opener(urllib.request.ProxyHandler({{}}))
with opener.open("http://localhost:{dns_api_port}/" + route, json.dumps(data).encode(), timeout=5):
    pass
"""
    )
    dns_hook.chmod(0o700)

    real_argv = RemotePublicCertificate.lego_argv

    def lego_argv(cls, binary, command, staging, account_id):
        argv = real_argv(binary, command, staging, account_id)
        if "--dns" in argv:
            provider = argv.index("--dns") + 1
            assert argv[provider] == "cloudflare"
            argv[provider] = "exec"
            # challtestsrv is the configured recursive resolver. Pebble
            # independently checks its DNS answer before issuing.
            argv += ["--dns.resolvers", dns_resolver, "--dns.propagation.disable-ans"]
        return argv

    monkeypatch.setattr(module, "ACME_PRODUCTION", f"https://localhost:{acme_port}/dir")
    monkeypatch.setattr(module, "ACME_STAGING", module.ACME_PRODUCTION)

    # lego appends an explicit port to its account directory. The production
    # lookup uses the CA hostname since its directory has no explicit port.
    accounts = RemotePublicCertificate.folder() / "accounts"
    accounts.mkdir(parents=True)
    (accounts / "localhost").symlink_to(f"localhost_{acme_port}", target_is_directory=True)
    monkeypatch.setenv("SSL_CERT_FILE", str(fixtures / "api-ca.pem"))
    monkeypatch.setenv("EXEC_PATH", str(dns_hook))
    monkeypatch.delenv("EXEC_MODE", raising=False)
    monkeypatch.setattr(RemotePublicCertificate, "lego_argv", classmethod(lego_argv))
    monkeypatch.setattr(RemotePublicCertificate, "lego", classmethod(lambda cls: fixtures / "lego"))
    monkeypatch.setattr(
        RemotePublicCertificate, "ensure_caa", classmethod(lambda cls, name, urls: True)
    )
    monkeypatch.setattr(RemotePublicCertificate, "install_timer", classmethod(lambda cls: True))
    _token("synthetic-dns-fixture")
    return ssl.create_default_context(cafile=str(fixtures / "issued-ca.pem"))


@pytest.fixture
def pebble_tls_listener(monkeypatch):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)

    def restart(cls):
        certificate, key = RemotePublicCertificate.served_files()
        context.load_cert_chain(certificate, key)
        return True

    # Simulate the control-plane restart by loading the installed files into
    # a real TLS listener. The test verifies its peer independently of serve().
    with HTTPServer(("localhost", 0), BaseHTTPRequestHandler) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        port = server.server_port
        monkeypatch.setattr(module, "CONTROL_PLANE_PORT", port)
        monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: True))
        monkeypatch.setattr(RemoteControlPlane, "restart", classmethod(restart))
        worker = Thread(target=server.serve_forever)
        worker.start()
        try:
            yield port
        finally:
            server.shutdown()
            worker.join()


def _verified_leaf(context, port, dns_name):
    with (
        socket.create_connection(("localhost", port), timeout=5) as raw,
        context.wrap_socket(raw, server_hostname=dns_name) as peer,
    ):
        return peer.getpeercert(binary_form=True)


def test_pebble_certificate_issue_and_renew_serve_the_verified_chain(
    monkeypatch, pebble_lego, pebble_tls_listener
):
    dns_name = "phone.example.test"
    RemoteSettings.write({"dns_name": dns_name})
    assert RemoteAccess.certificate_issue() == 0
    certificate, _ = RemotePublicCertificate.files(dns_name)
    issued = RemotePublicCertificate.fingerprint(certificate)
    served = _verified_leaf(pebble_lego, pebble_tls_listener, dns_name)
    assert RemotePublicCertificate.fingerprint(served) == issued

    # Bring the 90-day Pebble certificate into the renewal window without
    # changing system time or replacing lego's renewal decision.
    monkeypatch.setattr(module, "PUBLIC_RENEW_DAYS", 100)
    assert RemoteAccess.certificate_renew() == 0
    renewed = RemotePublicCertificate.fingerprint(certificate)
    assert renewed is not None and renewed != issued, "Pebble must issue a new leaf"
    served = _verified_leaf(pebble_lego, pebble_tls_listener, dns_name)
    assert RemotePublicCertificate.fingerprint(served) == renewed, "TLS must serve the renewed leaf"


def test_ci_runs_the_pebble_script():
    workflow = (
        Path(__file__).resolve().parents[1] / ".github/workflows/public-certificate-pebble.yml"
    )
    job = yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]["pebble"]
    commands = [step.get("run") for step in job["steps"]]
    assert "bash scripts/remote_acceptance/public-certificate-pebble.sh python" in commands
    assert "if" not in job and "continue-on-error" not in workflow.read_text(encoding="utf-8")


@pytest.mark.parametrize("event", ["push", "pull_request"])
def test_ci_limits_pebble_to_certificate_changes_on_the_release_lines(event):
    workflow = (
        Path(__file__).resolve().parents[1] / ".github/workflows/public-certificate-pebble.yml"
    )
    # PyYAML's SafeLoader reads the YAML 1.1 key `on` as True.
    trigger = yaml.safe_load(workflow.read_text(encoding="utf-8"))[True][event]
    assert trigger["branches"] == ["main", "next/0.9.12"]
    assert set(trigger["paths"]) == {
        "dreamference/remote/**",
        "scripts/remote_acceptance/public-certificate-pebble.sh",
        "tests/test_remote_public_certificate.py",
        "tests/conftest.py",
        "setup.py",
        ".github/workflows/public-certificate-pebble.yml",
    }
