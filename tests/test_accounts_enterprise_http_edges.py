"""The provider transport's error paths that need no server: name, address and URL checks."""

import http.client
import socket
import ssl
import time

import pytest

from dreamference.accounts import accounts_enterprise_http as module
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_http import EnterpriseHttp


def answer(*addresses):
    return lambda *a, **k: [
        (socket.AF_INET, socket.SOCK_STREAM, 6, "", (x, 443)) for x in addresses
    ]


def call(url="https://idp.test/", http=None):
    return (http or EnterpriseHttp())("GET", url, {}, None, "", time.monotonic() + 5)


def test_an_unresolvable_name_is_provider_unreachable(monkeypatch):
    def fail(*args, **kwargs):
        raise socket.gaierror("no such name")

    monkeypatch.setattr(socket, "getaddrinfo", fail)

    with pytest.raises(EnterpriseError) as refused:
        EnterpriseHttp().resolve("idp.test", 443)
    assert refused.value.code == "provider-unreachable"


def test_air_gap_refuses_when_any_one_address_is_public(monkeypatch):
    monkeypatch.setattr(socket, "getaddrinfo", answer("10.0.0.5", "93.184.216.34"))

    with pytest.raises(EnterpriseError) as refused:
        EnterpriseHttp(lambda: True).resolve("idp.test", 443)
    assert refused.value.code == "airgapped"


def test_air_gap_allows_private_and_loopback_addresses(monkeypatch):
    monkeypatch.setattr(socket, "getaddrinfo", answer("10.0.0.5", "127.0.0.1", "192.168.1.2"))

    assert EnterpriseHttp(lambda: True).resolve("idp.test", 443) == [
        "10.0.0.5",
        "127.0.0.1",
        "192.168.1.2",
    ]


def test_a_public_address_is_fine_when_air_gap_is_off(monkeypatch):
    monkeypatch.setattr(socket, "getaddrinfo", answer("93.184.216.34"))

    assert EnterpriseHttp().resolve("idp.test", 443) == ["93.184.216.34"]


@pytest.mark.parametrize("url", ["ftp://idp.test/", "https:///path", "idp.test/x", ""])
def test_a_non_https_or_hostless_url_is_bad_url_before_any_lookup(monkeypatch, url):
    def lookup(*args, **kwargs):
        raise AssertionError("resolved")

    monkeypatch.setattr(socket, "getaddrinfo", lookup)

    with pytest.raises(EnterpriseError) as refused:
        call(url)
    assert refused.value.code == "bad-url"


def test_an_expired_deadline_is_provider_timeout_before_any_lookup(monkeypatch):
    monkeypatch.setattr(socket, "getaddrinfo", lambda *a, **k: pytest.fail("resolved"))

    with pytest.raises(EnterpriseError) as refused:
        EnterpriseHttp()("GET", "https://idp.test/", {}, None, "", time.monotonic() - 0.1)
    assert refused.value.code == "provider-timeout"


class Boom:
    """Stands in for EnterpriseConnection: records close() and fails the request."""

    def __init__(self, error):
        self.error = error
        self.closed = False

    def __call__(self, *args):
        self.args = args
        return self

    def request(self, *args, **kwargs):
        raise self.error

    def close(self):
        self.closed = True


@pytest.mark.parametrize(
    ("error", "code"),
    [
        (ssl.SSLCertVerificationError("bad"), "provider-tls"),
        (ConnectionResetError("reset"), "provider-unreachable"),
        (TimeoutError("slow"), "provider-unreachable"),
        (http.client.BadStatusLine("x"), "provider-unreachable"),
    ],
)
def test_a_failed_exchange_maps_to_a_code_and_always_closes(monkeypatch, error, code):
    boom = Boom(error)
    monkeypatch.setattr(socket, "getaddrinfo", answer("10.0.0.5"))
    monkeypatch.setattr(module, "EnterpriseConnection", boom)

    with pytest.raises(EnterpriseError) as refused:
        call()
    assert refused.value.code == code
    assert boom.closed


def test_the_connection_gets_the_default_port_and_a_timeout_capped_at_five_seconds(monkeypatch):
    boom = Boom(OSError("stop"))
    monkeypatch.setattr(socket, "getaddrinfo", answer("10.0.0.5"))
    monkeypatch.setattr(module, "EnterpriseConnection", boom)
    http_ = EnterpriseHttp()

    with pytest.raises(EnterpriseError):
        http_("GET", "https://idp.test/x", {}, None, "", time.monotonic() + 600)
    host, port, addresses, _context, timeout = boom.args
    assert (host, port, addresses, timeout) == (
        "idp.test",
        443,
        ["10.0.0.5"],
        module.CALL_TIMEOUT_S,
    )


def test_tls_context_verifies_and_rejects_a_garbage_ca():
    context = EnterpriseHttp.tls_context("")
    assert context.verify_mode == ssl.CERT_REQUIRED and context.check_hostname

    with pytest.raises(ssl.SSLError):
        EnterpriseHttp.tls_context("not a certificate")
