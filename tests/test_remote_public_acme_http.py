"""UrllibTransport: https only, no redirects, lower-cased headers, errors as AcmeError."""

import urllib.error
import urllib.request
from email.message import Message

import pytest

from dreamference.remote import remote_public_acme_http as http
from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_acme_no_redirect import _NoRedirect


def _headers(**items):
    message = Message()
    for key, value in items.items():
        message[key] = value
    return message


class _Reply:
    status = 200

    def __init__(self):
        self.headers = _headers(**{"Replay-Nonce": "n1"})

    def read(self, limit):
        self.limit = limit
        return b"body"

    def __enter__(self):
        return self

    def __exit__(self, *_a):
        return False


def _opener(monkeypatch, result):
    class Opener:
        def open(self, request, timeout):
            if isinstance(result, Exception):
                raise result
            self.request, self.timeout = request, timeout
            return result

    opener = Opener()
    monkeypatch.setattr(urllib.request, "build_opener", lambda *_h: opener)
    return opener


def test_plain_http_is_refused_before_any_connection(monkeypatch):
    opener = _opener(monkeypatch, _Reply())
    with pytest.raises(AcmeError, match="https only"):
        http.UrllibTransport().request("GET", "http://ca.example/dir", None, {})
    assert not hasattr(opener, "request")


def test_reply_headers_are_lower_cased_and_body_bounded(monkeypatch):
    reply = _Reply()
    opener = _opener(monkeypatch, reply)
    got = http.UrllibTransport().request("POST", "https://ca.example/x", b"{}", {"X-A": "1"})
    assert (got.status, got.headers, got.body) == (200, {"replay-nonce": "n1"}, b"body")
    assert reply.limit == http.MAX_BODY + 1
    assert opener.timeout == http.HTTP_TIMEOUT_S
    assert opener.request.get_header("User-agent") == http.USER_AGENT
    assert opener.request.get_method() == "POST"


def test_http_error_is_an_answer_not_an_exception(monkeypatch):
    import io

    error = urllib.error.HTTPError(
        "https://ca.example/x", 429, "slow", _headers(**{"Retry-After": "5"}), io.BytesIO(b"no")
    )
    _opener(monkeypatch, error)
    got = http.UrllibTransport().request("GET", "https://ca.example/x", None, {})
    assert (got.status, got.headers, got.body) == (429, {"retry-after": "5"}, b"no")


def test_unreachable_authority_is_an_acme_error(monkeypatch):
    _opener(monkeypatch, urllib.error.URLError("down"))
    with pytest.raises(AcmeError, match="could not be reached"):
        http.UrllibTransport().request("GET", "https://ca.example/x", None, {})


def test_redirects_are_not_followed():
    assert _NoRedirect().redirect_request() is None
