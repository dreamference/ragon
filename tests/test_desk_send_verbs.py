"""gmail_send_file and drive_upload on the Google service side (DESK_WORK §8.1a)."""

import base64
import email
import email.policy
import io
import json
import threading
from email.message import Message
from pathlib import Path
from unittest.mock import Mock

import pytest

from dreamference.chat import gmail_search_service as service_module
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
        GmailSearchService, "credentials", classmethod(lambda cls, d=None, **kwargs: [account])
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
    waits = []
    opener = GoogleWorkspaceReader.opener
    monkeypatch.setattr(
        GoogleWorkspaceReader,
        "opener",
        staticmethod(lambda request, timeout: waits.append(timeout) or opener(request, timeout)),
    )
    got = GmailSearchService.upload_file({"name": "l.pdf", "type": "application/pdf"}, b"%PDF")
    assert got["id"] == "9" and "multipart" in sent[0].full_url
    assert waits == [120], "a large file needs longer than a read"
    assert "error" in GmailSearchService.upload_file({"name": "../l.pdf"}, b"x")
    connect(monkeypatch, [GMAIL_SCOPE])
    assert "error" in GmailSearchService.upload_file({"name": "l.pdf"}, b"x")


@pytest.mark.parametrize("reply", [b'{"id":"ok"}' + b" " * 1_000_000, b"{}", b""])
@pytest.mark.parametrize("send", [GmailSearchService.send_file, GmailSearchService.upload_file])
def test_an_unconfirmed_connector_reply_reports_unknown_delivery(monkeypatch, reply, send):
    connect(monkeypatch, [GMAIL_SCOPE, DRIVE_SCOPE])
    opener = Mock(return_value=Response(reply))
    monkeypatch.setattr(GoogleWorkspaceReader, "opener", opener)
    assert "unknown" in send(MAIL, b"pdf")["error"].lower()
    assert opener.call_count == 1


@pytest.fixture
def service(monkeypatch, tmp_path):
    monkeypatch.setattr(service_module, "CONFIG_DIR", str(tmp_path))
    (tmp_path / service_module.DESK_WORK_FLAG).write_bytes(b"on\n")
    sent = connect(monkeypatch, [GMAIL_SCOPE, DRIVE_SCOPE])
    with GmailSearchService._http_server(("localhost", 0), "s3") as server:
        server.daemon_threads = False
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        thread.start()
        try:
            yield server, sent
        finally:
            server.shutdown()
            thread.join(5)
            assert not thread.is_alive()


@pytest.mark.parametrize("path", ["/gmail/send", "/drive/upload"])
@pytest.mark.parametrize(
    ("lengths", "chunked", "status"),
    [
        ([], False, 400),
        (["-1"], False, 400),
        (["oops"], False, 400),
        (["2", "2"], False, 400),
        (["2"], True, 400),
        (["9" * 100], False, 413),
        (["3"], False, 400),
    ],
)
def test_incomplete_or_ambiguous_file_never_reaches_a_connector(
    service, lengths, chunked, status, path
):
    server, sent = service
    handler = object.__new__(server.RequestHandlerClass)
    handler.headers = Message()
    for length in lengths:
        handler.headers["Content-Length"] = length
    if chunked:
        handler.headers["Transfer-Encoding"] = "chunked"
    handler.headers["X-Ragon-Gmail-Token"] = "s3"
    handler.headers["X-Ragon-Meta"] = json.dumps(MAIL)
    handler.rfile = io.BytesIO(b"ab")
    handler.connection = Mock()
    handler._reply = Mock()
    handler._send(path)
    assert handler._reply.call_args.args[0] == status
    assert not sent


def _post(port, path, headers, body=b"%PDF"):
    import http.client

    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        connection.request(
            "POST", path, body=body, headers={"Host": f"127.0.0.1:{port}", **headers}
        )
        response = connection.getresponse()
        return response.status, json.loads(response.read() or b"{}")
    finally:
        connection.close()


def test_desk_send_routes_are_off_until_the_primary_opts_in(service):
    server, sent = service
    flag = Path(service_module.CONFIG_DIR) / service_module.DESK_WORK_FLAG
    flag.unlink()
    headers = {"X-Ragon-Meta": json.dumps(MAIL), "X-Ragon-Gmail-Token": "s3"}
    assert _post(server.server_port, "/gmail/send", headers)[0] == 404
    assert _post(server.server_port, "/drive/upload", headers)[0] == 404
    assert not sent
    flag.write_bytes(b"on\n")
    assert _post(server.server_port, "/gmail/send", headers)[1]["sent"] is True
    assert len(sent) == 1


def test_the_http_routes_need_the_secret_and_refuse_a_browser_and_a_big_file(service):
    server, sent = service
    port = server.server_port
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


@pytest.mark.parametrize(
    "address",
    [
        "ordinary@site.example\n",
        "first@second@site.example",
        "first.last@site.example\r\nBcc: other@site.example",
        "first..last@site.example",
        "first\x00name@site.example",
        "name@-bad.example",
        "a" * 65 + "@site.example",
        "name@" + "a" * 64 + ".example",
        "a@" + ".".join(["b" * 63] * 4),
    ],
)
def test_malformed_mailbox_refuses_the_whole_send_before_construction(monkeypatch, address):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    message = Mock(side_effect=AssertionError("constructed a message for invalid recipients"))
    monkeypatch.setattr("dreamference.chat.gmail_search_service.EmailMessage", message)
    result = GmailSearchService.send_file({**MAIL, "to": ["valid@site.example", address]}, b"%PDF")
    assert "plain email addresses" in result["error"]
    message.assert_not_called()
    assert not sent


def _message(sent):
    raw = json.loads(sent[0].data)["raw"]
    return email.message_from_bytes(base64.urlsafe_b64decode(raw + "=" * (-len(raw) % 4)))


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("subject", "Hi\u2028Bcc: x@y.co"),
        ("subject", "Hi\x0bthere"),
        ("subject", "Hi\x85there"),
        ("name", "l\u2029.pdf"),
        ("subject", "Hi\r\nBcc: x@y.co"),
        ("subject", "Hi\nBcc: x@y.co"),
        ("subject", "Hi\rthere"),
        ("subject", "Hi\x00there"),
        ("subject", "Hi\u202ethere"),
        ("subject", "Hi \ud800"),
        ("name", "l\r\nBcc: x@y.co.pdf"),
        ("name", "l\t.pdf"),
        ("name", "l\u202efdp.exe"),
        ("name", "l\u2066.pdf"),
    ],
)
def test_a_subject_or_name_with_a_separator_is_refused_not_a_crash(monkeypatch, field, value):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    assert "error" in GmailSearchService.send_file({**MAIL, field: value}, b"%PDF")
    assert not sent


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("name", "Screenshot 2026-12-24 at 3.04.05\u202fPM.png"),
        ("name", "relev\u00e9\u00a0mai.pdf"),
        ("subject", "Bonjour\u00a0!"),
        ("subject", "\u8acb\u6c42\u66f8\u3000\u5341\u4e8c\u6708"),
        ("subject", "Team \U0001f469\u200d\U0001f4bb"),
    ],
)
def test_a_subject_or_name_with_ordinary_unicode_is_sent_unchanged(monkeypatch, field, value):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    assert GmailSearchService.send_file({**MAIL, field: value}, b"%PDF")["sent"] is True
    raw = json.loads(sent[0].data)["raw"]
    message = email.message_from_bytes(
        base64.urlsafe_b64decode(raw + "=" * (-len(raw) % 4)), policy=email.policy.default
    )
    got = {
        "subject": str(message["Subject"]),
        "name": next(message.iter_attachments()).get_filename(),
    }
    assert got[field] == value
    assert message.get("Bcc") is None


def test_an_attachment_name_loses_its_directories(monkeypatch):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    got = GmailSearchService.send_file({**MAIL, "name": "../../x.pdf"}, b"%PDF")
    assert got["sent"] is True and got["file"] == "x.pdf"
    assert _message(sent).get_payload()[1].get_filename() == "x.pdf"
    sent.clear()
    assert "error" in GmailSearchService.send_file({**MAIL, "name": "dir/"}, b"%PDF")
    assert not sent


@pytest.mark.parametrize(
    "kind",
    [
        "multipart/mixed; boundary=zz",
        "multipart/mixed",
        "message/rfc822",
        "text/html; boundary=x",
        "application/pdf\r\nBcc: x@y.co",
        "application/pdf\n",
        "",
        None,
        7,
    ],
)
def test_an_attachment_type_must_be_a_plain_one(monkeypatch, kind):
    sent = connect(monkeypatch, [GMAIL_SCOPE])
    assert GmailSearchService.send_file({**MAIL, "type": kind}, b"%PDF")["sent"] is True
    msg = _message(sent)
    assert msg.get("Bcc") is None
    assert [p.get_content_type() for p in msg.walk()][2] == "application/octet-stream", kind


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
