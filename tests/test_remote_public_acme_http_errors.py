"""The real ACME transport turns a broken HTTP reply into `AcmeError`, never a bare http.client error."""

import http.client
import urllib.request
from typing import Any

import pytest

from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_acme_http import UrllibTransport


class _Opener:
    def __init__(self, error: Exception) -> None:
        self.error = error

    def open(self, request: Any, timeout: float) -> Any:  # noqa: ANN401, ARG002
        raise self.error


@pytest.mark.parametrize(
    "error",
    [http.client.IncompleteRead(b"par", 10), http.client.BadStatusLine("garbage")],
)
def test_a_broken_reply_is_an_acme_error(
    monkeypatch: pytest.MonkeyPatch, error: Exception
) -> None:
    monkeypatch.setattr(urllib.request, "build_opener", lambda *_: _Opener(error))
    with pytest.raises(AcmeError):
        UrllibTransport().request("GET", "https://ca.example/dir", None, {})
