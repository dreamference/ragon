"""Unit tests for WebSession adapter mounting, .netrc suppression, and cross-host auth stripping."""

import base64
from pathlib import Path

import pytest
import requests
import requests.utils

from dreamference.mcp_server.deadline_adapter import DeadlineAdapter
from dreamference.mcp_server.web_session import AUTHORIZATION, WebSession


def _write_netrc(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Create a populated temporary netrc file and point NETRC at it."""
    netrc = tmp_path / "netrc"
    netrc.write_text(
        "machine example.invalid login netrc-user password netrc-secret\n"
        "machine other.invalid login other-user password other-secret\n",
        encoding="utf-8",
    )
    netrc.chmod(0o600)
    monkeypatch.setenv("NETRC", str(netrc))
    assert requests.utils.get_netrc_auth("https://example.invalid/") == (
        "netrc-user",
        "netrc-secret",
    )
    assert requests.utils.get_netrc_auth("https://other.invalid/") == (
        "other-user",
        "other-secret",
    )
    return netrc


def _basic(user: str, password: str) -> str:
    """Encode Basic HTTP authentication credentials."""
    token = base64.b64encode(f"{user}:{password}".encode()).decode("ascii")
    return f"Basic {token}"


def _prepared(url: str, auth: tuple[str, str] | None = None) -> requests.PreparedRequest:
    """Build an in-memory PreparedRequest without opening sockets."""
    prepared = requests.PreparedRequest()
    prepared.prepare(method="GET", url=url)
    if auth is not None:
        prepared.prepare_auth(auth)
    return prepared


def _response(request: requests.PreparedRequest) -> requests.Response:
    """Build an in-memory Response associated with a prior PreparedRequest."""
    response = requests.Response()
    response.request = request
    return response


def test_http_and_https_mount_deadline_adapter() -> None:
    """Mount DeadlineAdapter on both http:// and https:// while preserving trust_env."""
    session = WebSession()
    http_adapter = session.get_adapter("http://example.invalid/")
    https_adapter = session.get_adapter("https://example.invalid/")
    assert isinstance(http_adapter, DeadlineAdapter)
    assert isinstance(https_adapter, DeadlineAdapter)
    assert http_adapter is https_adapter
    assert session.trust_env is True


def test_prepare_request_ignores_netrc_when_url_has_no_credentials(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Skip NETRC credentials when preparing a URL without embedded credentials."""
    _write_netrc(tmp_path, monkeypatch)
    session = WebSession()
    prepared = session.prepare_request(requests.Request("GET", "https://example.invalid/resource"))
    assert AUTHORIZATION not in prepared.headers


def test_prepare_request_preserves_explicit_url_credentials(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Send explicit URL credentials instead of dropping them or substituting NETRC."""
    _write_netrc(tmp_path, monkeypatch)
    session = WebSession()
    prepared = session.prepare_request(
        requests.Request("GET", "https://url-user:url-pass@example.invalid/resource")
    )
    assert prepared.headers[AUTHORIZATION] == _basic("url-user", "url-pass")


def test_prepare_request_keeps_caller_supplied_auth(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Keep caller-supplied request.auth ahead of URL credentials and NETRC."""
    _write_netrc(tmp_path, monkeypatch)
    session = WebSession()
    prepared = session.prepare_request(
        requests.Request(
            "GET",
            "https://url-user:url-pass@example.invalid/resource",
            auth=("caller-user", "caller-pass"),
        )
    )
    assert prepared.headers[AUTHORIZATION] == _basic("caller-user", "caller-pass")


def test_rebuild_auth_strips_authorization_across_hosts_and_skips_netrc(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Strip Authorization on cross-host redirect without attaching target host NETRC auth."""
    _write_netrc(tmp_path, monkeypatch)
    session = WebSession()
    origin_request = _prepared("https://example.invalid/start", ("caller-user", "caller-pass"))

    redirected = _prepared("https://other.invalid/next", ("caller-user", "caller-pass"))
    session.rebuild_auth(redirected, _response(origin_request))
    assert AUTHORIZATION not in redirected.headers

    bare_redirect = _prepared("https://other.invalid/next")
    session.rebuild_auth(bare_redirect, _response(origin_request))
    assert AUTHORIZATION not in bare_redirect.headers


def test_rebuild_auth_keeps_authorization_on_same_host_without_netrc_fallback(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Keep caller Authorization on same-host redirect without consulting NETRC."""
    _write_netrc(tmp_path, monkeypatch)
    session = WebSession()
    origin_request = _prepared("https://example.invalid/start", ("caller-user", "caller-pass"))

    same_host = _prepared("https://example.invalid/next", ("caller-user", "caller-pass"))
    session.rebuild_auth(same_host, _response(origin_request))
    assert same_host.headers[AUTHORIZATION] == _basic("caller-user", "caller-pass")

    bare_same_host = _prepared("https://example.invalid/next")
    session.rebuild_auth(bare_same_host, _response(origin_request))
    assert AUTHORIZATION not in bare_same_host.headers
