"""gmail_send_file and drive_upload on the Google service side (DESK_WORK §8.1a)."""

import io
import json

from dreamference.chat.gmail_search_service import GMAIL_SCOPE, GmailSearchService
from dreamference.chat.google_workspace_reader import DRIVE_SCOPE, GoogleWorkspaceReader

MAIL = {"to": ["a@b.co"], "subject": "Letter", "body": "Hi", "name": "l.pdf", "type": "application/pdf"}


class Response(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def connect(monkeypatch, scopes):
    account = {"email": "me@x.co", "access_token": "t", "scopes": scopes}
    monkeypatch.setattr(GmailSearchService, "credentials", classmethod(lambda cls, d=None: [account]))
    sent = []

    def fake_open(request, timeout):
        sent.append(request)
        return Response(b'{"id": "9", "name": "l.pdf"}')

    monkeypatch.setattr(GoogleWorkspaceReader, "opener", staticmethod(fake_open))
    return sent


def test_a_mail_is_sent_with_the_file_from_the_connected_account(monkeypatch):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    got = GmailSearchService.send_file(MAIL, b"%PDF")
    assert got["sent"] is True and got["from"] == "me@x.co"
    assert json.loads(sent[0].data)["raw"]
    assert sent[0].headers["Authorization"] == "Bearer t"


def test_a_send_is_refused_without_a_connection_or_with_a_bad_request(monkeypatch):
    sent = connect(monkeypatch, [DRIVE_SCOPE])
    assert "not connected" in GmailSearchService.send_file(MAIL, b"x")["error"]
    sent_after = connect(monkeypatch, [GMAIL_SCOPE])
    for bad in (
        {**MAIL, "to": []},
        {**MAIL, "to": ["a@b.co\r\nBcc: x@y.co"]},
        {**MAIL, "to": ["a@b.co"] * 11},
        {**MAIL, "subject": "a\nBcc: x@y.co"},
        {**MAIL, "name": ""},
    ):
        assert "error" in GmailSearchService.send_file(bad, b"x")
    assert "error" in GmailSearchService.send_file(MAIL, b"x" * (25 * 1024 * 1024 + 1))
    assert not sent and not sent_after


def test_an_upload_goes_to_the_first_drive_account_and_refuses_without_one(monkeypatch):
    sent = connect(monkeypatch, [DRIVE_SCOPE])
    got = GmailSearchService.upload_file({"name": "l.pdf", "type": "application/pdf"}, b"%PDF")
    assert got["id"] == "9" and "multipart" in sent[0].full_url
    assert "error" in GmailSearchService.upload_file({"name": "../l.pdf"}, b"x")
    connect(monkeypatch, [GMAIL_SCOPE])
    assert "error" in GmailSearchService.upload_file({"name": "l.pdf"}, b"x")
