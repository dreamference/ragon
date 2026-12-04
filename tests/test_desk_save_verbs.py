"""drive_save and gmail_save_attachment on the Google service side (specs/DREAMFERENCE_RAGON_DESK_WORK.md §8.1)."""

import io
from email.message import EmailMessage

from dreamference.chat.gmail_search_service import MAX_ATTACHMENT_SAVE_BYTES, GmailSearchService
from dreamference.chat.google_workspace_reader import (
    DRIVE_SCOPE,
    MAX_DRIVE_SAVE_BYTES,
    GoogleWorkspaceReader,
)

DOC = "application/vnd.google-apps.document"
ACCOUNT = {"email": "a@x", "access_token": "t", "scopes": [DRIVE_SCOPE]}


class Response(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def drive(monkeypatch, meta, payload=b"BYTES"):
    urls = []

    def fake_get(cls, url, token, raw=False):
        return 200, meta

    def fake_open(request, timeout):
        urls.append(request.full_url)
        return Response(payload)

    monkeypatch.setattr(GoogleWorkspaceReader, "_get", classmethod(fake_get))
    monkeypatch.setattr(GoogleWorkspaceReader, "opener", staticmethod(fake_open))
    return urls


def test_a_google_doc_is_exported_as_docx_by_default(monkeypatch):
    urls = drive(monkeypatch, {"name": "Plan", "mimeType": DOC})
    got = GoogleWorkspaceReader.drive_save([ACCOUNT], "a@x|f1")
    assert (got["name"], got["data"]) == ("Plan.docx", b"BYTES")
    assert "/export?" in urls[0] and "wordprocessingml" in urls[0]


def test_pdf_can_be_asked_for_and_a_binary_file_is_downloaded_as_is(monkeypatch):
    urls = drive(monkeypatch, {"name": "Plan", "mimeType": DOC})
    assert GoogleWorkspaceReader.drive_save([ACCOUNT], "a@x|f1", "pdf")["name"] == "Plan.pdf"
    assert "application%2Fpdf" in urls[0]
    drive(monkeypatch, {"name": "pic.png", "mimeType": "image/png", "size": "10"})
    got = GoogleWorkspaceReader.drive_save([ACCOUNT], "a@x|f1")
    assert (got["name"], got["type"]) == ("pic.png", "image/png")
    assert "error" in GoogleWorkspaceReader.drive_save([ACCOUNT], "a@x|f1", "pdf")


def test_the_size_cap_refuses_a_large_file_and_an_unknown_format(monkeypatch):
    drive(
        monkeypatch,
        {"name": "big", "mimeType": "application/zip", "size": str(MAX_DRIVE_SAVE_BYTES + 1)},
    )
    assert "50 MiB" in GoogleWorkspaceReader.drive_save([ACCOUNT], "a@x|f1")["error"]
    drive(monkeypatch, {"name": "d", "mimeType": DOC})
    assert "format" in GoogleWorkspaceReader.drive_save([ACCOUNT], "a@x|f1", "exe")["error"]
    assert "error" in GoogleWorkspaceReader.drive_save([], "a@x|f1")


def mail(attachment_bytes=b"%PDF"):
    message = EmailMessage()
    message["Subject"] = "s"
    message.set_content("hello")
    message.add_attachment(
        attachment_bytes, maintype="application", subtype="pdf", filename="inv.pdf"
    )
    return message.as_bytes()


class Imap:
    def __init__(self, raw):
        self.raw = raw

    def uid(self, *args):
        return "OK", [(b"1 (X-GM-MSGID 77 BODY[] {1}", self.raw), b")"]


def test_a_message_lists_its_attachments_and_one_can_be_fetched():
    listing = GmailSearchService._fetch_body(Imap(mail()), "1")
    assert listing["attachments"] == [{"number": 1, "name": "inv.pdf", "type": "application/pdf"}]
    got = GmailSearchService._fetch_body(Imap(mail()), "1", 1)
    assert (got["name"], got["type"], got["data"]) == ("inv.pdf", "application/pdf", b"%PDF")
    assert "no attachment" in GmailSearchService._fetch_body(Imap(mail()), "1", 2)["error"]


def test_an_attachment_over_the_cap_is_refused():
    big = mail(b"0" * (MAX_ATTACHMENT_SAVE_BYTES + 1))
    assert "25 MiB" in GmailSearchService._fetch_body(Imap(big), "1", 1)["error"]
