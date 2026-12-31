"""The Google service's refusals: the grants it does not store and the tokens it does not hand out.

A message read names its account; one that does not is read from the first account holding it.
"""

import html
import http.client
import imaplib
import io
import json
import threading
import time
import urllib.error
import urllib.request

import pytest

from dreamference.chat import gmail_search_service as svc_mod
from dreamference.chat.gmail_search_service import (
    CREDENTIALS_NAME,
    DRIVE_SCOPE,
    OAUTH_STATES,
    GmailSearchService,
)

# How long the fixture waits for the service's thread to bind: only a thread that never runs or
# died without a word (one that died says so first) uses it.
SERVICE_START_S = 30


class _Response(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


@pytest.fixture
def service_port(monkeypatch):
    """The port of a service that bound it itself, so no one could take it in between.

    The service binds to port 0 (`GmailSearchService.serve(port=0)`), which the kernel assigns
    and holds in one step, and the server it made is what names the port here. A port chosen
    for it beforehand and released would be anyone's until its thread binds it.
    """
    started = threading.Event()
    made: list[object] = []  # the server, or the error that killed the thread

    class Server(svc_mod.ThreadingHTTPServer):
        """The service's server class; it hands the server it made to the fixture."""

        def __init__(self, *args, **kwargs) -> None:
            super().__init__(*args, **kwargs)  # bound and listening: from here the port is held
            made.append(self)
            started.set()

    def serve() -> None:
        try:
            GmailSearchService.serve(port=0, secret="s3cret")
        except OSError as error:  # a thread that dies must reach the test, not leave it waiting
            made.append(error)
            started.set()

    monkeypatch.setattr(svc_mod, "ThreadingHTTPServer", Server)
    threading.Thread(target=serve, daemon=True).start()
    if not started.wait(SERVICE_START_S):
        pytest.fail("the service did not start")
    if isinstance(made[0], OSError):
        pytest.fail(f"the service did not start: {made[0]!r}")
    return made[0].server_address[1]


@pytest.fixture
def saved(monkeypatch):
    """Records every token the service would store, and stores none."""
    calls: list = []
    monkeypatch.setattr(
        GmailSearchService, "save_token", classmethod(lambda cls, *a, **k: calls.append(a) or True)
    )
    return calls


# Built before any test patches urllib.request.urlopen, so the test's own requests stay real.
_CLIENT = urllib.request.build_opener()


def _call(port: int, path: str, body: dict | None = None):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        method="POST" if body is not None else "GET",
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Content-Type": "application/json"},
    )
    try:
        with _CLIENT.open(request, timeout=5) as response:
            return response.status, response.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def _google(monkeypatch, token: dict, user: dict) -> None:
    def urlopen(request, timeout=10):
        if "oauth2.googleapis.com/token" in request.full_url:
            return _Response(json.dumps(token).encode())
        if "userinfo" in request.full_url:
            return _Response(json.dumps(user).encode())
        raise AssertionError(f"unexpected request to {request.full_url}")

    monkeypatch.setattr(svc_mod.urllib.request, "urlopen", urlopen)


def _state(name: str, app: str) -> str:
    OAUTH_STATES[name] = {"code_verifier": "v", "time": time.time(), "app": app}
    return f"/?code=c1&state={name}"


# -- completing a consent from a pasted URL ----------------------------------------------------


def test_a_pasted_grant_without_the_apps_scope_is_refused_and_not_stored(
    service_port, saved, monkeypatch
):
    # Drive was granted where Gmail was asked for: the account must not be stored as connected.
    _google(monkeypatch, {"access_token": "tok", "scope": DRIVE_SCOPE}, {"email": "u@x.com"})
    status, body = _call(
        service_port,
        "/api/google/oauth/complete",
        {"url": "http://localhost:8767" + _state("st-scope", "gmail")},
    )
    assert status == 400
    assert json.loads(body)["error"] == GmailSearchService.missing_scope_message("gmail", "u@x.com")
    assert saved == []


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6349: grant write failure ignored")
@pytest.mark.parametrize("completion", ["pasted", "redirect"])
def test_failed_grant_storage_refuses_oauth_completion(
    service_port, monkeypatch, tmp_path, completion
):
    monkeypatch.setattr(svc_mod, "CONFIG_DIR", str(tmp_path))
    grant = {"access_token": "fixture", "scope": svc_mod.GMAIL_SCOPE}
    _google(monkeypatch, grant, {"email": "account@example.com"})
    original_replace = svc_mod.pathlib.Path.replace

    def replace(path, target):
        if target == tmp_path / CREDENTIALS_NAME:
            raise OSError("fixture: credentials cannot be written")
        return original_replace(path, target)

    monkeypatch.setattr(svc_mod.pathlib.Path, "replace", replace)
    callback = _state(f"st-storage-{completion}", "gmail")
    if completion == "pasted":
        status, body = _call(
            service_port, "/api/google/oauth/complete", {"url": "http://localhost:8767" + callback}
        )
        assert status == 400
        assert "could not be saved" in json.loads(body)["error"]
    else:
        _, body = _call(service_port, callback)
        assert "could not be saved" in html.unescape(body)
    assert not (tmp_path / CREDENTIALS_NAME).exists()


def test_a_pasted_grant_with_no_account_address_is_refused_and_not_stored(
    service_port, saved, monkeypatch
):
    _google(monkeypatch, {"access_token": "tok", "scope": svc_mod.GMAIL_SCOPE}, {})
    status, body = _call(
        service_port,
        "/api/google/oauth/complete",
        {"url": "http://localhost:8767" + _state("st-noemail", "gmail")},
    )
    assert status == 400 and json.loads(body)["error"] == "Invalid URL or exchange failed"
    assert saved == []


def test_a_pasted_url_without_a_code_or_a_known_state_exchanges_nothing(
    service_port, saved, monkeypatch
):
    _google(monkeypatch, {}, {})  # any request to Google fails the test
    for url in ("http://localhost:8767/?state=x", "http://localhost:8767/?code=c&state=unknown"):
        status, body = _call(service_port, "/api/google/oauth/complete", {"url": url})
        assert status == 400 and json.loads(body)["error"] == "Invalid URL or exchange failed"
    assert saved == []


def test_a_failed_exchange_or_a_broken_body_answers_400_with_the_reason(
    service_port, saved, monkeypatch
):
    def urlopen(request, timeout=10):
        raise OSError("token exchange down")

    monkeypatch.setattr(svc_mod.urllib.request, "urlopen", urlopen)
    status, body = _call(
        service_port,
        "/api/google/oauth/complete",
        {"url": "http://localhost:8767" + _state("st-down2", "gmail")},
    )
    assert status == 400 and "token exchange down" in json.loads(body)["error"]

    request = urllib.request.Request(
        f"http://127.0.0.1:{service_port}/api/google/oauth/complete",
        method="POST",
        data=b"{not json",
        headers={"Content-Type": "application/json"},
    )
    with pytest.raises(urllib.error.HTTPError) as refused:
        _CLIENT.open(request, timeout=5)
    assert refused.value.code == 400
    assert saved == []


# -- the browser's own callback ----------------------------------------------------------------


def test_the_callback_shows_a_scope_refusal_and_stores_nothing(service_port, saved, monkeypatch):
    _google(monkeypatch, {"access_token": "tok", "scope": DRIVE_SCOPE}, {"email": "u@x.com"})
    status, page = _call(service_port, _state("st-cb-scope", "calendar"))
    assert status == 200
    refusal = GmailSearchService.missing_scope_message("calendar", "u@x.com")
    assert "access was not granted" in page and html.escape(refusal) in page
    assert saved == []


def test_the_callback_without_an_account_address_shows_an_error_and_stores_nothing(
    service_port, saved, monkeypatch
):
    _google(monkeypatch, {"access_token": "tok", "scope": svc_mod.GMAIL_SCOPE}, {"email": ""})
    status, page = _call(service_port, _state("st-cb-noemail", "gmail"))
    assert status == 200 and "Invalid state or token exchange failed" in page
    assert "connected" not in page
    assert saved == []


# -- the tokens handed to the tools ------------------------------------------------------------


def _store(directory, accounts: dict) -> None:
    (directory / CREDENTIALS_NAME).write_text(json.dumps({"accounts": accounts}), encoding="utf-8")


def test_a_refresh_that_returns_no_access_token_drops_the_account(tmp_path, monkeypatch):
    directory = str(tmp_path)
    expired = {
        "email": "a@x.com",
        "access_token": GmailSearchService._seal("old", directory),
        "expires_at": 0,
        "refresh_token": GmailSearchService._seal("ref", directory),
    }
    _store(tmp_path, {"a@x.com": expired})
    before = (tmp_path / CREDENTIALS_NAME).read_text(encoding="utf-8")
    monkeypatch.setattr(
        svc_mod.urllib.request,
        "urlopen",
        lambda req, timeout=10: _Response(json.dumps({"error": "invalid_grant"}).encode()),
    )
    assert GmailSearchService.credentials(directory) == []
    # The expired token is neither handed out nor overwritten.
    assert (tmp_path / CREDENTIALS_NAME).read_text(encoding="utf-8") == before


@pytest.fixture
def failed_primary(monkeypatch, tmp_path):
    monkeypatch.setattr(svc_mod, "CONFIG_DIR", str(tmp_path))
    primary = "primary@example.com"
    scopes = [svc_mod.GMAIL_SCOPE, DRIVE_SCOPE, svc_mod.CALENDAR_SCOPE]
    assert GmailSearchService.save_token(primary, "old", 0, refresh_token="refresh", scopes=scopes)

    def refresh(cls, grant):
        raise urllib.error.URLError("timed out")

    monkeypatch.setattr(GmailSearchService, "_token_reply", classmethod(refresh))
    return primary


@pytest.mark.parametrize(
    "operation", [GmailSearchService.send_file, GmailSearchService.upload_file]
)
def test_writes_refuse_an_unavailable_first_account(monkeypatch, failed_primary, operation):
    assert GmailSearchService.save_token(
        "secondary@example.com", "current", 3600, scopes=[svc_mod.GMAIL_SCOPE, DRIVE_SCOPE]
    )
    attempted = []

    def provider(request, timeout):
        attempted.append(request)
        return _Response(b'{"id":"fixture","name":"report.txt"}')

    monkeypatch.setattr(svc_mod.GoogleWorkspaceReader, "opener", staticmethod(provider))
    answer = operation({"to": ["recipient@example.com"], "name": "report.txt"}, b"fixture")
    assert not attempted
    assert failed_primary in answer["error"]
    assert "refresh" in answer["error"].lower()


class _EmptyMailbox:
    literal = None

    def __init__(self, *args, **kwargs):
        pass

    def authenticate(self, *args):
        pass

    def list(self):
        return "OK", []

    def select(self, *args, **kwargs):
        return "OK", []

    def uid(self, *args):
        return "OK", [b""]

    def logout(self):
        pass


@pytest.mark.parametrize("app", ["gmail", "drive", "calendar"])
@pytest.mark.parametrize("with_secondary", [True, False], ids=["partial", "none-available"])
def test_search_reports_account_with_failed_refresh(
    monkeypatch, failed_primary, app, with_secondary
):
    scopes = [svc_mod.GMAIL_SCOPE, DRIVE_SCOPE, svc_mod.CALENDAR_SCOPE]
    if with_secondary:
        assert GmailSearchService.save_token(
            "secondary@example.com", "current", 3600, scopes=scopes
        )

    class EmptyReply(_Response):
        status = 200

    monkeypatch.setattr(svc_mod.imaplib, "IMAP4_SSL", _EmptyMailbox)
    monkeypatch.setattr(
        svc_mod.GoogleWorkspaceReader,
        "opener",
        staticmethod(lambda request, timeout: EmptyReply(b"{}")),
    )

    if app == "gmail":
        answer = GmailSearchService.search("invoice", 5)
    elif app == "drive":
        answer = GmailSearchService.workspace("/drive/search", {"q": ["invoice"]})
    else:
        answer = GmailSearchService.workspace("/calendar/events", {})

    assert [failure["account"] for failure in answer.get("errors", [])] == [failed_primary]
    assert "refresh" in answer["errors"][0]["error"].lower()
    if with_secondary:
        assert set(answer) == {
            {"gmail": "messages", "drive": "files", "calendar": "events"}[app],
            "errors",
        }
    else:
        assert failed_primary in answer["error"]
        assert "refresh" in answer["error"].lower()


def test_a_current_token_that_does_not_unseal_is_not_handed_out(tmp_path, monkeypatch):
    directory = str(tmp_path)
    good = GmailSearchService._seal("tok-good", directory)
    _store(
        tmp_path,
        {
            "bad@x.com": {"email": "bad@x.com", "access_token": "!!!", "expires_at": 9999999999},
            "good@x.com": {"email": "good@x.com", "access_token": good, "expires_at": 9999999999},
        },
    )
    monkeypatch.setattr(
        svc_mod.urllib.request,
        "urlopen",
        lambda *a, **k: pytest.fail("a current token needs no refresh"),
    )
    creds = GmailSearchService.credentials(directory)
    assert [(c["email"], c["access_token"]) for c in creds] == [("good@x.com", "tok-good")]


# -- reading one message -----------------------------------------------------------------------


class _Mailbox:
    def __init__(self, uid: bytes = b"", failure: Exception | None = None):
        self.uid_found, self.failure, self.searched = uid, failure, 0

    def uid(self, *args):
        self.searched += 1
        if self.failure:
            raise self.failure
        return "OK", [self.uid_found]


def test_a_message_of_a_named_account_is_read_only_from_that_account(monkeypatch):
    named = _Mailbox(failure=imaplib.IMAP4.error("connection reset"))
    other = _Mailbox(uid=b"7")
    monkeypatch.setattr(
        GmailSearchService,
        "_fetch_body",
        classmethod(lambda cls, conn, uid, attachment=None: {"body": "other"}),
    )
    found = GmailSearchService._find_message({"a@x.com": named, "b@x.com": other}, "a@x.com", "42")
    assert found == {"error": "connection reset"}
    assert other.searched == 0


def test_a_message_without_an_account_is_read_from_the_first_account_that_holds_it(monkeypatch):
    failing = _Mailbox(failure=OSError("timed out"))
    unreadable = _Mailbox(uid=b"5")
    holding = _Mailbox(uid=b"9")
    bodies = {id(unreadable): {"error": "Message could not be read."}, id(holding): {"body": "hi"}}
    monkeypatch.setattr(
        GmailSearchService,
        "_fetch_body",
        classmethod(lambda cls, conn, uid, attachment=None: bodies[id(conn)]),
    )
    connections = {"a@x.com": failing, "b@x.com": unreadable, "c@x.com": holding}
    assert GmailSearchService._find_message(connections, None, "42") == {"body": "hi"}
    assert [m.searched for m in (failing, unreadable, holding)] == [1, 1, 1]


def test_a_message_no_account_can_read_is_not_found(monkeypatch):
    monkeypatch.setattr(
        GmailSearchService,
        "_fetch_body",
        classmethod(
            lambda cls, conn, uid, attachment=None: {"error": "Message could not be read."}
        ),
    )
    connections = {"a@x.com": _Mailbox(failure=OSError("down")), "b@x.com": _Mailbox(uid=b"5")}
    assert GmailSearchService._find_message(connections, None, "42") == {
        "error": "Message not found"
    }


# -- what outside mail and a reply cut short can raise --------------------------------------------


class _OneMail:
    """A mailbox holding one message, as imaplib hands it back."""

    def __init__(self, raw: bytes):
        self.raw, self.literal = raw, None

    def uid(self, command, *args):
        if command == "SEARCH":
            return "OK", [b"1"]
        return "OK", [(b"1 (X-GM-MSGID 42 BODY[] {1}", self.raw), b")"]

    def logout(self):
        pass


@pytest.mark.parametrize("failure", ["search-timeout", "search-no", "fetch-timeout", "fetch-no"])
def test_search_reports_imap_failure_alongside_other_accounts(monkeypatch, failure):
    class BrokenMail(_OneMail):
        def uid(self, command, *args):
            if command.lower() != failure.split("-")[0]:
                return super().uid(command, *args)
            if failure.endswith("-timeout"):
                raise TimeoutError("mailbox timed out")
            return "NO", [b"mailbox unavailable"]

    connections = {
        "failed@example.com": BrokenMail(b"Subject: failed\r\n\r\n"),
        "available@example.com": _OneMail(b"Subject: available\r\n\r\n"),
    }
    monkeypatch.setattr(
        GmailSearchService, "_open_mailboxes", classmethod(lambda cls: (connections, None, []))
    )
    answer = GmailSearchService.search("invoice", 5)
    assert [message["subject"] for message in answer["messages"]] == ["available"]
    assert [failure["account"] for failure in answer.get("errors", [])] == ["failed@example.com"]


@pytest.mark.parametrize("subject", ["=?no-such-charset?Q?x?=", "=?utf-8?B?a?="])
def test_a_header_that_does_not_decode_costs_that_account_not_the_search(monkeypatch, subject):
    connections = {
        "a@x.com": _OneMail(f"Subject: {subject}\r\n\r\n".encode()),
        "b@x.com": _OneMail(b"Subject: hello\r\n\r\n"),
    }
    monkeypatch.setattr(
        GmailSearchService, "_open_mailboxes", classmethod(lambda cls: (connections, None, []))
    )
    answer = GmailSearchService.search("q", 5)
    assert [found["subject"] for found in answer["messages"]] == ["hello"]
    assert [failed["account"] for failed in answer["errors"]] == ["a@x.com"]


def test_mime_nested_past_the_parser_costs_that_message_not_the_request():
    deep = b"".join(
        b'Content-Type: multipart/mixed; boundary="b%d"\n\n--b%d\n' % (level, level)
        for level in range(3000)
    )
    connections = {"a@x.com": _OneMail(deep), "b@x.com": _OneMail(b"Subject: hello\r\n\r\nhi")}
    assert GmailSearchService._find_message(connections, None, "42")["subject"] == "hello"
    assert "error" in GmailSearchService._find_message(connections, "a@x.com", "42")


def _expired_account(tmp_path) -> str:
    directory = str(tmp_path)
    _store(
        tmp_path,
        {
            "a@x.com": {
                "email": "a@x.com",
                "access_token": GmailSearchService._seal("old", directory),
                "expires_at": 0,
                "refresh_token": GmailSearchService._seal("ref", directory),
            }
        },
    )
    return directory


def test_a_refresh_reply_cut_short_drops_the_account(tmp_path, monkeypatch):
    directory = _expired_account(tmp_path)

    def urlopen(request, timeout=10):
        raise http.client.IncompleteRead(b"{")

    monkeypatch.setattr(svc_mod.urllib.request, "urlopen", urlopen)
    assert GmailSearchService.credentials(directory) == []


def test_a_bug_in_a_refresh_is_not_taken_for_a_refused_account(tmp_path, monkeypatch):
    directory = _expired_account(tmp_path)

    def urlopen(request, timeout=10):
        raise ZeroDivisionError

    monkeypatch.setattr(svc_mod.urllib.request, "urlopen", urlopen)
    with pytest.raises(ZeroDivisionError):
        GmailSearchService.credentials(directory)


def test_an_exchange_reply_cut_short_answers_400_with_the_reason(service_port, saved, monkeypatch):
    def urlopen(request, timeout=10):
        raise http.client.IncompleteRead(b"{")

    monkeypatch.setattr(svc_mod.urllib.request, "urlopen", urlopen)
    status, body = _call(
        service_port,
        "/api/google/oauth/complete",
        {"url": "http://localhost:8767" + _state("st-short", "gmail")},
    )
    assert status == 400 and "IncompleteRead" in json.loads(body)["error"]
    assert saved == []


def test_an_attachment_error_from_the_account_holding_the_message_is_not_hidden(monkeypatch):
    """Without an account prefix, "no attachment with that number" is not answered "not found"."""
    first = _Mailbox()
    second = _Mailbox()
    answers = {
        id(first): None,
        id(second): {"error": "That message has no attachment with that number."},
    }
    monkeypatch.setattr(
        GmailSearchService,
        "_read_by_gmail_id",
        classmethod(lambda cls, conn, uid, attachment=None: answers[id(conn)]),
    )
    found = GmailSearchService._find_message({"a@x": first, "b@x": second}, None, "1", 5)
    assert found == {"error": "That message has no attachment with that number."}
