"""gmail_send_file and drive_upload on the Google service side (DESK_WORK §8.1a)."""

import base64
import email
import io
import json

import pytest

from dreamference.chat.gmail_search_service import GMAIL_SCOPE, GmailSearchService
from dreamference.chat.google_workspace_reader import DRIVE_SCOPE, GoogleWorkspaceReader

MAIL = {
    "to": ["a@b.co"],
    "subject": "Letter",
    "body": "Hi",
    "name": "l.pdf",
    "type": "application/pdf",
}


class Response(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def connect(monkeypatch, scopes):
    account = {"email": "me@x.co", "access_token": "t", "scopes": scopes}
    monkeypatch.setattr(
        GmailSearchService, "credentials", classmethod(lambda cls, d=None: [account])
    )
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


def _serve(monkeypatch):
    import socket
    import threading
    import time

    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    threading.Thread(
        target=GmailSearchService.serve, kwargs={"port": port, "secret": "s3"}, daemon=True
    ).start()
    for _ in range(50):
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
            return port
        except OSError:
            time.sleep(0.1)
    raise AssertionError("the service did not start")


def _post(port, path, headers, body=b"%PDF"):
    import http.client

    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    connection.request("POST", path, body=body, headers={"Host": f"127.0.0.1:{port}", **headers})
    response = connection.getresponse()
    return response.status, json.loads(response.read() or b"{}")


def test_the_http_routes_need_the_secret_and_refuse_a_browser_and_a_big_file(monkeypatch):
    sent = connect(monkeypatch, [GMAIL_SCOPE, DRIVE_SCOPE])
    port = _serve(monkeypatch)
    meta = {"X-Ragon-Meta": json.dumps(MAIL)}
    assert _post(port, "/gmail/send", meta)[0] == 401
    assert _post(port, "/gmail/send", {**meta, "X-Ragon-Gmail-Token": "wrong"})[0] == 401
    browser = {**meta, "X-Ragon-Gmail-Token": "s3", "Origin": f"http://127.0.0.1:{port}"}
    assert _post(port, "/gmail/send", browser)[0] == 403
    assert _post(port, "/drive/upload", browser)[0] == 403
    assert "error" in _post(port, "/gmail/send", {"X-Ragon-Gmail-Token": "s3"})[1]
    assert (
        _post(
            port,
            "/gmail/send",
            {**meta, "X-Ragon-Gmail-Token": "s3", "Content-Length": str(26 * 1024 * 1024)},
            b"",
        )[0]
        == 413
    )
    assert not sent
    status, answer = _post(port, "/gmail/send", {**meta, "X-Ragon-Gmail-Token": "s3"})
    assert status == 200 and answer["sent"] is True and len(sent) == 1


def _message(sent):
    raw = json.loads(sent[0].data)["raw"]
    return email.message_from_bytes(base64.urlsafe_b64decode(raw + "=" * (-len(raw) % 4)))


@pytest.mark.parametrize(
    "to", ["a@b.co\x00", "a@b.co\n", "a@b@c.co", "a@b.co\x85Bcc: x@y.co", "a@b.co\x0bBcc: x@y.co"]
)
def test_a_recipient_entry_is_one_plain_address(monkeypatch, to):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    assert "error" in GmailSearchService.send_file({**MAIL, "to": [to]}, b"%PDF")
    assert not sent


@pytest.mark.parametrize(
    "field,value",
    [
        ("subject", "Hi\u2028Bcc: x@y.co"),
        ("subject", "Hi\x0bthere"),
        ("subject", "Hi\x85there"),
        ("name", "l\u2029.pdf"),
    ],
)
def test_a_subject_or_name_with_a_separator_is_refused_not_a_crash(monkeypatch, field, value):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    assert "error" in GmailSearchService.send_file({**MAIL, field: value}, b"%PDF")
    assert not sent


def test_an_attachment_name_loses_its_directories_and_a_type_must_be_a_plain_one(monkeypatch):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    assert GmailSearchService.send_file({**MAIL, "name": "../../x.pdf"}, b"%PDF")["sent"] is True
    assert _message(sent).get_payload()[1].get_filename() == "x.pdf"
    for kind in (
        "multipart/mixed; boundary=zz",
        "multipart/mixed",
        "message/rfc822",
        "text/html; boundary=x",
        "application/pdf\r\nBcc: x@y.co",
        "",
    ):
        sent.clear()
        assert GmailSearchService.send_file({**MAIL, "type": kind}, b"%PDF")["sent"] is True
        msg = _message(sent)
        assert msg.get("Bcc") is None
        assert [p.get_content_type() for p in msg.walk()][2] == "application/octet-stream", kind


def test_a_trailing_line_break_is_refused_in_the_type_and_the_address(monkeypatch):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    assert "error" in GmailSearchService.send_file({**MAIL, "to": ["a@b.co\n"]}, b"%PDF")
    assert not sent
    assert GmailSearchService.send_file({**MAIL, "type": "application/pdf\n"}, b"%PDF")["sent"]
    assert [p.get_content_type() for p in _message(sent).walk()][2] == "application/octet-stream"


@pytest.mark.parametrize(
    "kind",
    [
        "application/pdf\r\nX-Evil: 1",
        "application/pdf\n",
        "multipart/mixed; boundary=zz",
        "message/rfc822",
        "text/html; charset=x",
        "",
        None,
        7,
    ],
)
def test_a_drive_upload_sends_only_a_plain_type_in_the_multipart_header(monkeypatch, kind):
    sent = connect(monkeypatch, [DRIVE_SCOPE])
    meta = {"name": "l.pdf", "type": kind}
    assert GmailSearchService.upload_file(meta, b"%PDF")["id"] == "9"
    body = sent[0].data
    assert b"X-Evil" not in body and body.count(b"Content-Type:") == 2
    assert b"Content-Type: application/octet-stream\r\n\r\n%PDF" in body


def test_a_drive_upload_keeps_a_plain_type(monkeypatch):
    sent = connect(monkeypatch, [DRIVE_SCOPE])
    GmailSearchService.upload_file({"name": "l.pdf", "type": "application/pdf"}, b"%PDF")
    assert b"Content-Type: application/pdf\r\n\r\n%PDF" in sent[0].data
