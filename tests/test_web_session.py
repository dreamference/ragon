"""A web tool's session: deadline adapters, .netrc ignored, host-aware auth."""

import base64
from pathlib import Path

import requests

from dreamference.mcp_server.deadline_adapter import DeadlineAdapter
from dreamference.mcp_server.web_session import AUTHORIZATION, WebSession


def test_http_and_https_go_through_the_deadline_adapter():
    session = WebSession()
    assert isinstance(session.get_adapter("http://example.invalid/"), DeadlineAdapter)
    assert isinstance(session.get_adapter("https://example.invalid/"), DeadlineAdapter)


def test_prepare_request_ignores_netrc_when_the_url_has_no_credentials(monkeypatch):
    netrc = Path(__file__).parent / "data" / "no_such_netrc_file"
    monkeypatch.setenv("NETRC", str(netrc))
    session = WebSession()
    prepared = session.prepare_request(requests.Request("GET", "http://example.invalid/"))
    assert AUTHORIZATION not in prepared.headers


def test_prepare_request_preserves_explicit_url_credentials(monkeypatch):
    netrc = Path(__file__).parent / "data" / "no_such_netrc_file"
    monkeypatch.setenv("NETRC", str(netrc))
    session = WebSession()
    prepared = session.prepare_request(
        requests.Request("GET", "http://url-user:url-pass@example.invalid/")
    )
    expected = "Basic " + base64.b64encode(b"url-user:url-pass").decode()
    assert prepared.headers[AUTHORIZATION] == expected


def test_prepare_request_keeps_caller_supplied_auth(monkeypatch):
    netrc = Path(__file__).parent / "data" / "no_such_netrc_file"
    monkeypatch.setenv("NETRC", str(netrc))
    session = WebSession()
    prepared = session.prepare_request(
        requests.Request("GET", "http://url-user:url-pass@example.invalid/", auth=("caller", "pw"))
    )
    expected = "Basic " + base64.b64encode(b"caller:pw").decode()
    assert prepared.headers[AUTHORIZATION] == expected


def _prepared(url: str, user: str, password: str) -> requests.PreparedRequest:
    prepared = requests.PreparedRequest()
    prepared.prepare(method="GET", url=url)
    prepared.prepare_auth((user, password))
    return prepared


def _response(prepared: requests.PreparedRequest) -> requests.Response:
    response = requests.Response()
    response.request = prepared
    return response


def _basic(user: str, password: str) -> str:
    return "Basic " + base64.b64encode(f"{user}:{password}".encode()).decode()


def test_rebuild_auth_strips_the_login_across_hosts_and_keeps_it_on_the_same_host():
    session = WebSession()
    original = _prepared("http://from.example.invalid/", "u", "p")

    cross_host = _prepared("http://other.invalid/", "u", "p")
    session.rebuild_auth(cross_host, _response(original))
    assert AUTHORIZATION not in cross_host.headers

    same_host = _prepared("http://from.example.invalid/", "u", "p")
    session.rebuild_auth(same_host, _response(original))
    assert same_host.headers[AUTHORIZATION] == _basic("u", "p")
