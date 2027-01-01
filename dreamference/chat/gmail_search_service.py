"""The Google service: Gmail, Drive and Calendar for Ragon's apps and `ragon-admin gmail`.

This module provides the GmailSearchService class, an HTTP service that turns a Gmail mailbox into
the two operations an assistant needs (Drive and Calendar are `google_workspace_reader.py`). The
agent reaches it through `/apps`' MCP tools (`ragon-rs/apps`), on loopback with the shared secret.

It mirrors how web search already works rather than inventing a new shape. Web search gives the
model `web_search` to find things and `open_url` to read one; this gives it `gmail_search` to find
messages and `gmail_message` to read one. The split matters for the same reason it does there: a
mailbox search that returned full bodies would fill the context with ten threads to answer a
question about one.

**The transport is IMAP with XOAUTH2, authorised through GNOME's Google OAuth client.** That client
is verified by Google for `https://mail.google.com/`, so the consent screen is the normal one, with no
unverified-app warning and no Cloud project of the user's own. GNOME itself is not involved at run
time: the service performs the OAuth flow (PKCE, offline access) itself, with the client id and
secret compiled in as defaults and overridable through `GOA_GOOGLE_CLIENT_ID` /
`GOA_GOOGLE_CLIENT_SECRET`. Two earlier routes were built and removed -- an app password (unavailable
under Advanced Protection or to many Workspace users) and a Google client of the user's own (a Cloud
project, a consent screen, a publishing decision) -- as was an intermediate design in which GNOME
Online Accounts on the host held the refresh token.

What shapes the rest:

* **One sealed credential per Google address.** The refresh token is stored sealed with a key kept
  beside it (obfuscation with a stated threat model, not secret management), with the current access
  token, refreshed when under a minute remains. Several accounts can be connected; a search reports
  failures per account instead of dropping them.
* **Connecting is a small POST surface.** `POST /api/google/oauth/start` returns the consent URL,
  Google redirects back to this service, or the user pastes the final URL into
  `POST /api/google/oauth/complete`; `POST /disconnect` removes an account.
* **Read-only, and Gmail's search syntax is preserved exactly.** Messages are read with `BODY.PEEK`
  so nothing is marked read, and `X-GM-RAW` hands the query to the same engine the web UI uses --
  `from:alice invoice`, `newer_than:7d`, `has:attachment`.

The module is deliberately **standard library only and self-contained**. It runs inside a stock
`python:3-slim` container with nothing installed into it, and it is copied next to the credentials
rather than mounted from the source tree, so the container has no idea where Dreamference lives.

**The shared secret is the security boundary.** The service sits on a Docker network holding a
credential for a real mailbox, published on loopback, where a sandboxed command can reach it while
the network is on. The header check is what stops anything without the secret reading the user's
mail.
"""

import base64
import contextlib
import datetime
import email
import email.errors
import email.header
import email.utils
import errno
import hashlib
import hmac
import html
import http.client
import imaplib
import json
import os
import pathlib
import re
import secrets
import threading
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
from email.message import EmailMessage, Message
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Final

# Drive and Calendar for Ragon's apps. In the container this file runs as /config/service.py with
# the reader and the upload staged beside it, so the plain import is the one that works there.
try:
    from dreamference.chat.google_drive_upload import GoogleDriveUpload
    from dreamference.chat.google_workspace_reader import (
        CALENDAR_SCOPE,
        DRIVE_SCOPE,
        GoogleWorkspaceReader,
    )
except ImportError:  # pragma: no cover - the container's layout
    from google_drive_upload import GoogleDriveUpload  # type: ignore
    from google_workspace_reader import CALENDAR_SCOPE, DRIVE_SCOPE, GoogleWorkspaceReader  # type: ignore

try:
    from dreamference.chat.embedding.unread_body import UnreadBodyHandler
except ImportError:  # pragma: no cover - the container's layout
    from unread_body import UnreadBodyHandler  # type: ignore

# How long a caller may be silent in the middle of its request.
READ_SECONDS: Final[float] = 30.0
# Inside the container the credentials directory is mounted here.
DESK_WORK_FLAG: Final[str] = "desk-work.flag"
DESK_WORK_ON: Final[bytes] = b"on\n"
CONFIG_DIR: Final[str] = os.environ.get("RAGON_GMAIL_CONFIG", "/config")
CREDENTIALS_NAME: Final[str] = "credentials.json"
# Requests run on threads of their own and any of them may refresh a token: every rewrite of the
# credentials file is a read-modify-write, one at a time.
CREDENTIALS_LOCK: Final[threading.Lock] = threading.Lock()

# The key the stored token is sealed with. See `_seal`: this is obfuscation with a clear threat
# model, not a secret-management system.
KEY_NAME: Final[str] = "credentials.key"
KEY_BYTES: Final[int] = 32

GOOGLE_OAUTH_CLIENT_ID: Final[str] = os.environ.get(
    "GOA_GOOGLE_CLIENT_ID",
    "44438659992-7kgjeitenc16ssihbtdjbgguch7ju55s.apps.googleusercontent.com",
)
GOOGLE_OAUTH_CLIENT_SECRET: Final[str] = os.environ.get(
    "GOA_GOOGLE_CLIENT_SECRET", "-gMLuQyDiI0XrQS_vx_mhuYF"
)
GMAIL_SCOPE: Final[str] = "https://mail.google.com/"
EMAIL_SCOPE: Final[str] = "https://www.googleapis.com/auth/userinfo.email"
GOOGLE_OAUTH_SCOPES: Final[str] = EMAIL_SCOPE + " " + GMAIL_SCOPE

# What each of Ragon's apps asks Google for (specs/DREAMFERENCE_RAGON_APPS.md §5.2). The full Drive
# and Calendar scopes: GNOME's client is refused the read-only ones ("This app is blocked"),
# so read-only is enforced here, where no write request exists but the two send verbs (a mail with
# one file attached, a Drive upload), which need the user's approval card (DESK_WORK §8.1a).
APP_SCOPES: Final[dict[str, str]] = {
    "gmail": GMAIL_SCOPE,
    "drive": DRIVE_SCOPE,
    "calendar": CALENDAR_SCOPE,
}
APP_NAMES: Final[dict[str, str]] = {
    "gmail": "Gmail",
    "drive": "Google Drive",
    "calendar": "Google Calendar",
}

# Google's consent screen lets each permission be unticked. A grant without Gmail access still
# signs in and still names the address, but IMAP refuses it as "Invalid credentials" -- so such a
# grant used to be saved, listed as connected, and fail on every search.
MISSING_GMAIL_SCOPE: Final[str] = (
    "Google did not grant Gmail access for {email}. Connect it again and leave the box "
    '"Read, compose, send and permanently delete all your email from Gmail" ticked.'
)
# What Google grants an access token for when its reply does not say.
TOKEN_LIFETIME_SECONDS: Final[int] = 3599
MISSING_APP_SCOPE: Final[str] = (
    "Google did not grant {app} access for {email}. Connect it again and leave the {app} box ticked."
)
OAUTH_STATES: dict[str, dict[str, Any]] = {}
# How long a consent started on the setup page may take to come back; a state is used once.
OAUTH_STATE_SECONDS: Final[int] = 1800
OAUTH_STATES_LOCK: Final[threading.Lock] = threading.Lock()


# Written by the host so the setup page can say what GNOME is holding. The service cannot look for
# itself: GOA lives on the session bus, and this runs in a container that has neither a session bus
# nor `gdbus` to ask with. One line the host knows and the container does not.
GNOME_HINT_NAME: Final[str] = "gnome-accounts.json"

# Every client sends this: `/apps`' tools and `ragon-admin gmail`. A private network and a loopback
# port are not an authorisation boundary -- the shared secret is.
AUTH_HEADER: Final[str] = "X-Ragon-Gmail-Token"
# The answer to every authenticated request when the service was started without a secret.
NO_SECRET_ERROR: Final[str] = (
    "No shared secret: recreate it with ragon-admin google stop, then google start"
)

IMAP_HOST: Final[str] = "imap.gmail.com"
IMAP_PORT: Final[int] = 993
# imaplib sends arguments as they are, so one of these would end the command's line.
LINE_BREAK: Final[re.Pattern] = re.compile(r"[\r\n]")

# Gmail allows fifteen simultaneous IMAP connections per account. The service opens one per request
# and closes it, which keeps it far below that without any pooling; the timeout is what stops a
# stalled connection holding a tool call open indefinitely.
IMAP_TIMEOUT_SECONDS: Final[int] = 30

# Gmail's own name for the folder holding every message exactly once. Selecting it rather than
# INBOX means a search covers archived mail, and selecting it rather than each label in turn means
# a message with three labels is found once. The literal name is localised, so it is discovered
# through the `\All` special-use attribute and this constant is only the fallback.
ALL_MAIL_ATTRIBUTE: Final[str] = "\\All"
ALL_MAIL_FALLBACK: Final[str] = "[Gmail]/All Mail"

# Gmail counts a "page" in messages, and each one costs a header fetch. Twenty is enough for the
# model to choose from and still answers in about a second.
DEFAULT_RESULT_LIMIT: Final[int] = 10
MAX_RESULT_LIMIT: Final[int] = 20

# How much of a message body to return. Long threads are quoted repeatedly, and the tail is almost
# always older quoted copies of what is already above it.
MAX_BODY_CHARACTERS: Final[int] = 20_000
MAX_ATTACHMENT_SAVE_BYTES: Final[int] = 25 * 1024 * 1024
ATTACHMENT_INFIX: Final[str] = "/attachment/"
MAX_LENGTH_DIGITS: Final[int] = 9
MAX_POST_BODY_BYTES: Final[int] = 1024 * 1024
DRIVE_SAVE_SEGMENT: Final[str] = "save"

SERVICE_PORT: Final[int] = 8000

# The service is published on this loopback port: `/apps` and `ragon-admin gmail` call it here, and
# the connect pages a browser opens are served from it. The only page origin allowed to post is the
# service's own.
HOST_PORT: Final[int] = 8767
HOST_ORIGIN: Final[str] = f"http://localhost:{HOST_PORT}"

# The setup page. It only ever explains -- there is nothing to submit.
CONNECT_PATH: Final[str] = "/connect"

# What the connect button pointed at under earlier designs; kept as a redirect for an old link.
LEGACY_START_PATH: Final[str] = "/oauth/start"

# Where the user signs into Google. GNOME's Settings panel, opened by URI so the page can link
# straight at it rather than describing a path through a menu.
GNOME_SETTINGS_URI: Final[str] = "gnome-control-center://online-accounts"

# What an unconnected search answers with. It names the place the user can act rather than a
# command they would have to leave the app to run -- the model reads this and relays it.
GMAIL_SEND_URL: Final[str] = "https://gmail.googleapis.com/gmail/v1/users/me/messages/send"
SEND_PATH: Final[str] = "/gmail/send"
UPLOAD_PATH: Final[str] = "/drive/upload"
META_HEADER: Final[str] = "X-Ragon-Meta"
MAX_SEND_BYTES: Final[int] = 25 * 1024 * 1024
MAX_UPLOAD_BYTES: Final[int] = 50 * 1024 * 1024
MAX_RECIPIENTS: Final[int] = 10
SEND_TIMEOUT_SECONDS: Final[int] = 120
MAX_SEND_TEXT: Final[int] = 20_000
MAX_SEND_SUBJECT: Final[int] = 500
MAX_MAILBOX_LENGTH: Final[int] = 254
MAX_LOCAL_PART_LENGTH: Final[int] = 64
# Control characters, lone surrogates, and the line and paragraph separators.
REFUSED_HEADER_CATEGORIES: Final[frozenset[str]] = frozenset({"Cc", "Cs", "Zl", "Zp"})
# The bidirectional embeddings, overrides and isolates: they reorder a name such as "fdp.exe".
BIDI_CONTROLS: Final[frozenset[str]] = frozenset(
    "\u202a\u202b\u202c\u202d\u202e\u2066\u2067\u2068\u2069"
)
_MAIL_ATOM: Final[str] = r"[A-Za-z0-9!#$%&'*+/=?^_`{|}~-]+"
_MAIL_LABEL: Final[str] = r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?"
ADDRESS_PATTERN: Final[re.Pattern[str]] = re.compile(
    rf"{_MAIL_ATOM}(?:\.{_MAIL_ATOM})*@{_MAIL_LABEL}(?:\.{_MAIL_LABEL})+"
)
CONTENT_TYPE_PATTERN: Final[re.Pattern[str]] = re.compile(r"^[a-z]+/[a-z0-9][a-z0-9.+-]{0,99}$")
NOT_CONNECTED_MESSAGE: Final[str] = (
    "Gmail is not connected. Connect it with /apps in ragon, which opens this machine's Google sign-in."
)

# Enough styling that the setup page reads as part of Ragon rather than as a server error. It is
# the only page this project serves directly, and the user arrives at it from a polished UI.
SEALED_MIN_LENGTH: Final[int] = 32
TOKEN_REFRESH_MARGIN_SECONDS: Final[int] = 60
DRIVE_FILE_SEGMENT_COUNT: Final[int] = 2
CALENDAR_EVENT_SEGMENT_COUNT: Final[int] = 3
KEY_ACCOUNTS: Final[str] = "accounts"
KEY_EMAIL: Final[str] = "email"
KEY_ACCESS_TOKEN: Final[str] = "access_token"
SERVICE_GMAIL: Final[str] = "gmail"
IMAP_AUTH_FAILED: Final[str] = "AUTHENTICATIONFAILED"
IMAP_OK: Final[str] = "OK"
DRIVE_SEARCH_PATH: Final[str] = "/drive/search"
CALENDAR_EVENTS_PATH: Final[str] = "/calendar/events"
MESSAGE_ID_SEPARATOR: Final[str] = "|"
KEY_ERROR: Final[str] = "error"
MIME_MULTIPART: Final[str] = "multipart"
MIME_PLAIN: Final[str] = "text/plain"
MIME_HTML: Final[str] = "text/html"
OAUTH_START_PATH: Final[str] = "/api/google/oauth/start"
DISCONNECT_PATH: Final[str] = "/disconnect"
OAUTH_COMPLETE_PATH: Final[str] = "/api/google/oauth/complete"
KEY_CODE: Final[str] = "code"
KEY_STATE: Final[str] = "state"
ROOT_PATH: Final[str] = "/"
SEARCH_PATH: Final[str] = "/search"

PAGE_STYLE: Final[str] = (
    # A neutral idiom: near-black text, grey secondary, hairline borders, a black pill for the one primary action.
    "body{margin:0;padding:48px 24px;background:#fff;color:#111827;"
    "font-family:Roboto,system-ui,sans-serif;font-size:14px;line-height:1.55}"
    "main{max-width:520px;margin:0 auto}"
    "h2{margin:0 0 6px;font-size:22px;font-weight:700;letter-spacing:-.01em}"
    "p{margin:0 0 14px}"
    "code{background:#f3f4f6;border-radius:4px;padding:1px 5px;font-family:'Roboto Mono',monospace;"
    "font-size:12.5px}"
    "a{color:#374151;text-decoration:underline}"
    "a:hover{color:#111827}"
    ".muted{color:#6b7280;font-size:13px}"
    "ol{counter-reset:step;list-style:none;padding-left:0;margin:0 0 18px}"
    "ol li{margin-bottom:16px;padding-left:30px;position:relative}"
    "ol li::before{counter-increment:step;content:counter(step);position:absolute;left:0;top:1px;"
    "width:20px;height:20px;border-radius:50%;background:#f3f4f6;color:#374151;"
    "font-size:12px;font-weight:600;display:flex;align-items:center;justify-content:center}"
    ".note{margin:20px 0;padding:14px 16px;border-radius:12px;background:#f9fafb;"
    "border:1px solid #e5e7eb;color:#6b7280;font-size:13px}"
    ".ready{margin:0 0 18px;padding:14px 16px;border-radius:12px;background:#f9fafb;"
    "border:1px solid #e5e7eb;color:#374151}"
    ".btn-primary{display:inline-block;padding:10px 18px;border:none;border-radius:12px;"
    "background:#111827;color:#fff;font-size:14px;font-weight:600;font-family:inherit;cursor:pointer}"
    ".btn-primary:hover{background:#1f2937}"
    ".btn-secondary{display:inline-block;padding:8px 14px;border:1px solid #e5e7eb;border-radius:10px;"
    "background:#fff;color:#374151;font-size:13px;font-weight:500;font-family:inherit;cursor:pointer}"
    ".btn-secondary:hover{background:#f9fafb}"
    "input[type=text]{width:100%;box-sizing:border-box;padding:10px 12px;margin-bottom:10px;"
    "border:1px solid #e5e7eb;border-radius:10px;font-size:14px;font-family:inherit;color:#111827}"
    "input[type=text]:focus{outline:2px solid #d1d5db;outline-offset:0;border-color:#d1d5db}"
    ".divider{margin-top:28px;border-top:1px solid #f3f4f6;padding-top:20px}"
)


# What talking to Google can fail with: no network or an error status (OSError), a reply cut short
# (HTTPException, not an OSError), and a reply that is not JSON or lacks what is read from it.
GOOGLE_CALL_ERRORS: Final[tuple[type[Exception], ...]] = (
    OSError,
    http.client.HTTPException,
    ValueError,
    LookupError,
    TypeError,
    AttributeError,
)
# What reading a mailbox can fail with, beyond the connection: the headers and bodies are written by
# whoever sent the mail, so an unknown charset (LookupError), a broken encoded word (MessageError)
# or MIME nested past the parser's depth (RecursionError, a RuntimeError) must not drop the request.
MAILBOX_ERRORS: Final[tuple[type[Exception], ...]] = (
    imaplib.IMAP4.error,
    OSError,
    email.errors.MessageError,
    ValueError,
    LookupError,
    TypeError,
    AttributeError,
    RuntimeError,
)


class GmailSearchService:
    """Serves Gmail search and message retrieval over HTTP for Ragon's apps."""

    # ------------------------------------------------------------------ storage

    @classmethod
    def _key(cls, directory: str | None = None) -> bytes:
        """Returns the sealing key, creating it on first use.

        Args:
            directory (Optional[str]): Credentials directory; the mounted one by default.

        Returns:
            bytes: A 32-byte key.
        """
        path = pathlib.Path(directory or CONFIG_DIR, KEY_NAME)
        with contextlib.suppress(OSError):
            key = path.read_bytes()
            if len(key) == KEY_BYTES:
                return key
        key = secrets.token_bytes(KEY_BYTES)
        temporary = path.with_name(f"{path.name}.{os.getpid()}.{threading.get_ident()}.tmp")
        try:
            with open(
                temporary, "wb", opener=lambda name, flags: os.open(name, flags, 0o600)
            ) as handle:
                handle.write(key)
            try:
                # Appears whole or not at all, and never over a key another request made first:
                # tokens it sealed with that key would no longer open.
                path.hardlink_to(temporary)
            except FileExistsError:
                existing = path.read_bytes()
                if len(existing) == KEY_BYTES:
                    return existing
                temporary.replace(path)
            except OSError:
                # A file system without hard links: still whole, if not first-come.
                temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)
        return key

    @classmethod
    def _keystream(cls, key: bytes, nonce: bytes, length: int) -> bytes:
        """Expands the key into `length` bytes, HMAC-SHA256 in counter mode.

        Args:
            key (bytes): The sealing key.
            nonce (bytes): Per-message nonce.
            length (int): How many bytes are needed.

        Returns:
            bytes: The keystream.
        """
        out = b""
        counter = 0
        while len(out) < length:
            out += hmac.new(key, nonce + counter.to_bytes(4, "big"), hashlib.sha256).digest()
            counter += 1
        return out[:length]

    @classmethod
    def _seal(cls, plaintext: str, directory: str | None = None) -> str:
        """Encrypts the access token for storage, encrypt-then-MAC.

        **This is obfuscation with a clear threat model, and it is worth being precise about what
        it buys.** The key sits in the same directory as the ciphertext, because the service is
        headless: anything it can read at startup, an attacker holding that directory can read too.
        What sealing does prevent is a live token being legible in a file that travels -- a backup,
        a `cat` over someone's shoulder, a grep through a copied config tree. It is not a defence
        against local root, and nothing here pretends otherwise. It matters less than it did when
        this file held an app password: the token inside expires within the hour.

        Args:
            plaintext (str): The access token.
            directory (Optional[str]): Credentials directory; the mounted one by default.

        Returns:
            str: Base64 of nonce + tag + ciphertext.
        """
        key = cls._key(directory)
        nonce = secrets.token_bytes(16)
        data = plaintext.encode("utf-8")
        cipher = bytes(
            a ^ b for a, b in zip(data, cls._keystream(key, nonce, len(data)), strict=False)
        )
        tag = hmac.new(key, nonce + cipher, hashlib.sha256).digest()[:16]
        return base64.b64encode(nonce + tag + cipher).decode("ascii")

    @classmethod
    def _unseal(cls, blob: str, directory: str | None = None) -> str | None:
        """Recovers a sealed token, or None if it does not authenticate.

        Args:
            blob (str): The value `_seal` produced.
            directory (Optional[str]): Credentials directory; the mounted one by default.

        Returns:
            Optional[str]: The token, or None.
        """
        try:
            raw = base64.b64decode(blob.encode("ascii"))
        except (ValueError, AttributeError):
            return None
        if len(raw) < SEALED_MIN_LENGTH:
            return None
        nonce, tag, cipher = raw[:16], raw[16:32], raw[32:]
        key = cls._key(directory)
        expected = hmac.new(key, nonce + cipher, hashlib.sha256).digest()[:16]
        if not hmac.compare_digest(tag, expected):
            return None
        try:
            return bytes(
                a ^ b for a, b in zip(cipher, cls._keystream(key, nonce, len(cipher)), strict=False)
            ).decode("utf-8")
        except UnicodeDecodeError:
            return None

    @classmethod
    def _raw(cls, directory: str | None = None) -> dict[str, Any]:
        """Reads credentials file. Migrates old single-account format if needed."""
        try:
            with (pathlib.Path(directory or CONFIG_DIR) / CREDENTIALS_NAME).open() as handle:
                stored = json.load(handle)
        except (OSError, ValueError):
            return {"accounts": {}}
        if not isinstance(stored, dict):
            return {"accounts": {}}
        if KEY_ACCOUNTS not in stored:
            # migrate legacy
            if KEY_EMAIL in stored and KEY_ACCESS_TOKEN in stored:
                return {"accounts": {stored["email"]: stored}}
            return {"accounts": {}}
        return stored

    @classmethod
    def credentials(
        cls, directory: str | None = None, *, include_unavailable: bool = False
    ) -> list[dict[str, Any]]:
        """Returns valid accounts and, on request, unavailable accounts in their original order."""
        stored = cls._raw(directory)
        accounts = []
        for address, acc in stored.get("accounts", {}).items():
            sealed = acc.get("access_token")
            if not sealed:
                continue
            expired = float(acc.get("expires_at", 0)) - time.time() < TOKEN_REFRESH_MARGIN_SECONDS
            token = (
                cls._refreshed_token(address, acc, directory)
                if expired
                else cls._unseal(sealed, directory)
            )
            account = {"email": address, "scopes": cls.account_scopes(acc)}
            if token:
                accounts.append({**account, "access_token": token})
            elif include_unavailable:
                error = (
                    "Could not refresh the Google connection."
                    if expired
                    else ("Could not read the Google credential.")
                )
                accounts.append({**account, "error": error})
        return accounts

    @classmethod
    def _refresh_errors(cls, accounts: list[dict[str, Any]], scope: str) -> list[dict[str, str]]:
        """Returns credential errors for accounts granted the requested scope."""
        return [
            {"account": account["email"], "error": account["error"]}
            for account in GoogleWorkspaceReader.holding(accounts, scope)
            if KEY_ERROR in account
        ]

    @staticmethod
    def _account_error_text(failures: list[dict[str, str]]) -> str:
        """Names each unavailable account when there are no results to accompany the errors."""
        return " ".join(f"{failure['account']}: {failure['error']}" for failure in failures)

    @classmethod
    def _refreshed_token(
        cls, address: str, account: dict[str, Any], directory: str | None
    ) -> str | None:
        """Gets a new access token for an account whose token has expired, and stores it.

        Args:
            address (str): The account.
            account (dict[str, Any]): What is stored for it.
            directory (str | None): Credentials directory; the mounted one by default.

        Returns:
            str | None: The new token; None when there is nothing to refresh with or Google refused.
        """
        sealed_refresh = account.get("refresh_token")
        refresh = cls._unseal(sealed_refresh, directory) if sealed_refresh else None
        if not refresh:
            return None
        try:
            data = cls._token_reply({"refresh_token": refresh, "grant_type": "refresh_token"})
            if KEY_ACCESS_TOKEN not in data:
                return None
            # Google may rotate the refresh token; the old one then stops working.
            cls.save_token(
                address,
                data["access_token"],
                data.get("expires_in", 3599),
                directory,
                refresh_token=data.get("refresh_token") or refresh,
            )
        except GOOGLE_CALL_ERRORS:
            return None
        return data["access_token"]

    @classmethod
    def _token_reply(cls, grant: dict[str, str]) -> dict[str, Any]:
        """Asks Google's token endpoint for a token.

        Args:
            grant (dict[str, str]): The fields naming the grant, beside the client's own.

        Returns:
            dict[str, Any]: The parsed reply.
        """
        request = urllib.request.Request(
            "https://oauth2.googleapis.com/token",
            data=urllib.parse.urlencode(
                {
                    "client_id": GOOGLE_OAUTH_CLIENT_ID,
                    "client_secret": GOOGLE_OAUTH_CLIENT_SECRET,
                    **grant,
                }
            ).encode("utf-8"),
            headers={"Content-Type": "application/x-www-form-urlencoded"},
        )
        with urllib.request.urlopen(request, timeout=10) as reply:
            return json.load(reply)

    @classmethod
    def finish_consent(cls, code: str, state: str) -> tuple[str, dict[str, Any], str] | None:
        """Turns the code a finished consent returned into a token and the account it is for.

        Args:
            code (str): The authorization code Google returned.
            state (str): The state Google returned.

        Returns:
            tuple[str, dict[str, Any], str] | None: The app, Google's token reply and the address;
                None when the state is unknown or Google's replies name no token or no address.
        """
        started = cls.take_state(state)
        if not started:
            return None
        tokens = cls._token_reply(
            {
                "code": code,
                "code_verifier": started["code_verifier"],
                "redirect_uri": HOST_ORIGIN + "/",
                "grant_type": "authorization_code",
            }
        )
        request = urllib.request.Request(
            "https://www.googleapis.com/oauth2/v3/userinfo",
            headers={"Authorization": f"Bearer {tokens['access_token']}"},
        )
        with urllib.request.urlopen(request, timeout=10) as reply:
            address = json.load(reply).get("email", "")
        if not address or KEY_ACCESS_TOKEN not in tokens:
            return None
        return started.get("app", "gmail"), tokens, address

    @classmethod
    def delete_token(cls, address: str, directory: str | None = None) -> bool:
        """Forgets one account's tokens.

        Args:
            address (str): The account to disconnect.
            directory (Optional[str]): Credentials directory; the mounted one by default.

        Returns:
            bool: Whether the account was stored and is now gone.
        """
        with CREDENTIALS_LOCK:
            accounts = cls._raw(directory).get("accounts", {})
            if address not in accounts:
                return False
            del accounts[address]
            return cls._write_accounts(accounts, directory)

    @classmethod
    def save_token(
        cls,
        address: str,
        token: str,
        lifetime: int,
        directory: str | None = None,
        refresh_token: str | None = None,
        scopes: list[str] | None = None,
    ) -> bool:
        """Stores one account's sealed tokens, with their expiry and what Google granted.

        Args:
            address (str): The account to store under.
            token (str): The access token to seal.
            lifetime (int): Its life in seconds, as Google reported it.
            directory (Optional[str]): Credentials directory; the mounted one by default.
            refresh_token (Optional[str]): The refresh token to seal, when Google gave one.
            scopes (Optional[List[str]]): What Google granted; Gmail's scope when not named.

        Returns:
            bool: Whether the account was written back.
        """
        with CREDENTIALS_LOCK:
            accounts = cls._raw(directory).get("accounts", {})
            acc = accounts.get(address, {"email": address})
            # What the account held before: a stored token without recorded scopes was a Gmail grant.
            previous = cls.account_scopes(acc) if acc.get("access_token") else []
            acc["access_token"] = cls._seal(token, directory)
            acc["expires_at"] = time.time() + max(0, lifetime - 60)
            if refresh_token:
                acc["refresh_token"] = cls._seal(refresh_token, directory)
            if scopes:
                acc["scopes"] = sorted(set(previous) | set(scopes))
            accounts[address] = acc
            return cls._write_accounts(accounts, directory)

    @classmethod
    def _write_accounts(cls, accounts: dict[str, Any], directory: str | None = None) -> bool:
        """Replaces the credentials file in one step, readable by this user only.

        A reader on another request's thread, or the host's `GmailCredentials`, finds the old file
        or the new one, never an empty one it would take for "no accounts" and write back.

        Args:
            accounts (dict[str, Any]): Every account, by address.
            directory (str | None): Credentials directory; the mounted one by default.

        Returns:
            bool: True if the file was written.
        """
        path = pathlib.Path(directory or CONFIG_DIR) / CREDENTIALS_NAME
        temporary = path.with_name(f"{CREDENTIALS_NAME}.{os.getpid()}.{threading.get_ident()}.tmp")
        try:
            with open(
                temporary, "w", opener=lambda name, flags: os.open(name, flags, 0o600)
            ) as handle:
                json.dump({"accounts": accounts}, handle, indent=2)
                handle.flush()
                os.fsync(handle.fileno())
            temporary.replace(path)
        except OSError:
            with contextlib.suppress(OSError):
                temporary.unlink()
            return False
        return True

    @classmethod
    def forget(cls, directory: str | None = None) -> bool:
        """Removes the stored token, which is what disconnecting means here.

        Args:
            directory (Optional[str]): Credentials directory; the mounted one by default.

        Returns:
            bool: True if nothing is stored afterwards.
        """
        try:
            (pathlib.Path(directory or CONFIG_DIR) / CREDENTIALS_NAME).unlink()
        except FileNotFoundError:
            return True
        except OSError:
            return False
        return True

    @classmethod
    def gnome_accounts(cls, directory: str | None = None) -> list[str]:
        """Reads the Google addresses the host found in GNOME Online Accounts.

        Args:
            directory (Optional[str]): Credentials directory; the mounted one by default.

        Returns:
            List[str]: Addresses, empty if GNOME has none or the host never looked.
        """
        try:
            with (pathlib.Path(directory or CONFIG_DIR) / GNOME_HINT_NAME).open() as handle:
                found = json.load(handle)
        except (OSError, ValueError):
            return []
        return [str(entry) for entry in found] if isinstance(found, list) else []

    @classmethod
    def save_gnome_accounts(cls, addresses: list[str], directory: str | None = None) -> bool:
        """Records what the host saw in GNOME, for the setup page to report.

        Args:
            addresses (List[str]): Google addresses GOA is holding.
            directory (Optional[str]): Credentials directory; the mounted one by default.

        Returns:
            bool: True if the file was written.
        """
        try:
            with (pathlib.Path(directory or CONFIG_DIR) / GNOME_HINT_NAME).open("w") as handle:
                json.dump(addresses, handle)
        except OSError:
            return False
        return True

    @classmethod
    def account_scopes(cls, account: dict[str, Any]) -> list[str]:
        """Tells which scopes a stored account was granted.

        Args:
            account (dict[str, Any]): One entry of the credentials file.

        Returns:
            list[str]: The recorded scopes; an account saved before scopes were recorded was a
                Gmail grant, the only kind there was.
        """
        return list(account.get("scopes") or [GMAIL_SCOPE])

    @classmethod
    def status(cls) -> dict[str, Any]:
        """Says which accounts are connected and what each was granted.

        Unauthenticated: addresses and scope names only, never mail or files.

        Returns:
            dict[str, Any]: `connected` and `email` (comma-separated, as the web UI reads them) and
                `accounts`, each with its `scopes`, which `/apps` reads.
        """
        creds = cls.credentials()
        connected = len(creds) > 0
        email = ", ".join(c["email"] for c in creds) if connected else None
        accounts = [
            {"email": c["email"], "scopes": c.get("scopes") or [GMAIL_SCOPE]} for c in creds
        ]
        return {
            "configured": connected,
            "connected": connected,
            "email": email,
            "accounts": accounts,
        }

    # ------------------------------------------------------------------ IMAP

    @classmethod
    def _xoauth2(cls, address: str, token: str):
        """Builds the responder imaplib's AUTHENTICATE calls for the XOAUTH2 exchange.

        Two details are the difference between working and hanging, and neither is guessable:

        * **Return raw bytes, not base64.** imaplib encodes whatever the responder returns; a
          pre-encoded string is encoded twice and Gmail rejects it with an error that reads like a
          bad password.
        * **Answer the second challenge with nothing.** On a token Google will not accept, the
          server does not fail the command -- it sends a continuation challenge carrying a
          base64 JSON error, and imaplib calls the responder again. The protocol's way to draw out
          the real `NO` response is an empty reply; returning the credential again instead leaves
          the exchange going nowhere until the socket timeout, so an expired token would surface
          as a stall rather than as an error.

        Args:
            address (str): The account the token authenticates as.
            token (str): A Google access token.

        Returns:
            A callable suitable for `IMAP4.authenticate`.
        """
        payload = f"user={address}\x01auth=Bearer {token}\x01\x01".encode()
        answered: list[bool] = []

        def respond(_challenge: bytes) -> bytes:
            if answered:
                return b""
            answered.append(True)
            return payload

        return respond

    @classmethod
    def _open_mailboxes(
        cls,
    ) -> tuple[dict[str, imaplib.IMAP4_SSL], str | None, list[dict[str, str]]]:
        """Opens every connected account's All Mail folder read-only.

        An account that fails to open is reported rather than skipped: with several accounts, a
        silent skip makes "that account is broken" look exactly like "nothing matched there".

        Returns:
            The open connections by address, an error when none could be opened, and one
            `{"account", "error"}` entry per account that failed.
        """
        accounts = cls.credentials(include_unavailable=True)
        failures = cls._refresh_errors(accounts, GMAIL_SCOPE)
        stored = [
            cred
            for cred in GoogleWorkspaceReader.holding(accounts, GMAIL_SCOPE)
            if KEY_ACCESS_TOKEN in cred
        ]
        if not stored:
            if failures:
                return {}, cls._account_error_text(failures), failures
            return {}, NOT_CONNECTED_MESSAGE, []
        connections = {}
        for cred in stored:
            conn = None
            try:
                conn = imaplib.IMAP4_SSL(IMAP_HOST, IMAP_PORT, timeout=IMAP_TIMEOUT_SECONDS)
                conn.authenticate("XOAUTH2", cls._xoauth2(cred["email"], cred["access_token"]))
                conn.select(f'"{cls._all_mail_folder(conn)}"', readonly=True)
                connections[cred["email"]] = conn
            except MAILBOX_ERRORS as error:
                failures.append({"account": cred["email"], "error": cls._describe(error)})
                # Connected but refused: the socket is not left open until garbage collection.
                cls._logout(conn)
        if not connections:
            return {}, "Could not connect to any Gmail accounts.", failures
        return connections, None, failures

    @classmethod
    def grants_scope(cls, token_response: dict[str, Any], scope: str) -> bool:
        """Tells whether a token response carries a scope.

        Args:
            token_response (dict[str, Any]): Google's token endpoint reply.
            scope (str): The scope the app needs.

        Returns:
            bool: True unless the reply lists its scopes and this one is not among them.
        """
        granted = token_response.get("scope")
        return granted is None or scope in str(granted).split()

    @classmethod
    def granted_scopes(cls, token_response: dict[str, Any]) -> list[str]:
        """Lists the scopes a token response names.

        Args:
            token_response (dict[str, Any]): Google's token endpoint reply.

        Returns:
            list[str]: Its scopes; Gmail's alone when the reply names none (the old behaviour).
        """
        return str(token_response.get("scope") or GMAIL_SCOPE).split()

    @classmethod
    def auth_url(cls, app: str, state: str, challenge: str) -> str:
        """Builds Google's consent URL for one app.

        Args:
            app (str): `gmail`, `drive` or `calendar`; anything else means Gmail.
            state (str): The OAuth state.
            challenge (str): The PKCE challenge.

        Returns:
            str: The URL. `include_granted_scopes` keeps an account's earlier grants, so connecting
                Drive to an account that has Gmail keeps Gmail.
        """
        scopes = EMAIL_SCOPE + " " + APP_SCOPES.get(app, GMAIL_SCOPE)
        return "https://accounts.google.com/o/oauth2/v2/auth?" + urllib.parse.urlencode(
            {
                "client_id": GOOGLE_OAUTH_CLIENT_ID,
                "redirect_uri": HOST_ORIGIN + "/",
                "response_type": "code",
                "scope": scopes,
                "access_type": "offline",
                "prompt": "consent",
                "include_granted_scopes": "true",
                "code_challenge": challenge,
                "code_challenge_method": "S256",
                "state": state,
            }
        )

    @classmethod
    def new_state(cls, app: str, verifier: str) -> str:
        """Records a consent being started, dropping those that never came back.

        Args:
            app (str): The app being connected.
            verifier (str): The PKCE verifier for the token exchange.

        Returns:
            str: The OAuth state to send to Google.
        """
        state = secrets.token_urlsafe(32)
        now = time.time()
        with OAUTH_STATES_LOCK:
            for stale in [
                key
                for key, entry in OAUTH_STATES.items()
                if now - entry["time"] > OAUTH_STATE_SECONDS
            ]:
                del OAUTH_STATES[stale]
            OAUTH_STATES[state] = {"code_verifier": verifier, "time": now, "app": app}
        return state

    @classmethod
    def take_state(cls, state: str) -> dict[str, Any] | None:
        """Takes a consent's record back, once, unless it has expired.

        Args:
            state (str): The state Google returned.

        Returns:
            dict[str, Any] | None: `code_verifier`, `time` and `app`, or None.
        """
        with OAUTH_STATES_LOCK:
            entry = OAUTH_STATES.pop(state, None)
        if entry is None or time.time() - entry["time"] > OAUTH_STATE_SECONDS:
            return None
        return entry

    @classmethod
    def missing_scope_message(cls, app: str, address: str) -> str:
        """Says which box to tick when Google returned a grant without the app's scope.

        Args:
            app (str): The app being connected.
            address (str): The account.

        Returns:
            str: The message; Gmail's keeps its own wording.
        """
        if app == SERVICE_GMAIL or app not in APP_SCOPES:
            return MISSING_GMAIL_SCOPE.format(email=address)
        return MISSING_APP_SCOPE.format(app=APP_NAMES[app], email=address)

    @classmethod
    def accept_grant(cls, app: str, token_response: dict[str, Any], address: str) -> str | None:
        """Checks a grant against the app it was asked for, and stores it if it fits.

        Args:
            app (str): `gmail`, `drive` or `calendar`.
            token_response (dict[str, Any]): Google's token endpoint reply.
            address (str): The account it is for.

        Returns:
            str | None: None when stored; otherwise the reason the connection failed.
        """
        if not cls.grants_scope(token_response, APP_SCOPES.get(app, GMAIL_SCOPE)):
            return cls.missing_scope_message(app, address)
        if not cls.save_token(
            address,
            token_response["access_token"],
            token_response.get("expires_in", TOKEN_LIFETIME_SECONDS),
            refresh_token=token_response.get("refresh_token"),
            scopes=cls.granted_scopes(token_response),
        ):
            return "The connection could not be saved. Check disk space and folder permissions."
        return None

    @classmethod
    def grant_page(cls, app: str, refused: str | None) -> str:
        """Says, on the page Google redirects to, how connecting went.

        Args:
            app (str): The app connected.
            refused (str | None): Why the grant was refused, or None when it was stored.

        Returns:
            str: The page's HTML body.
        """
        name = html.escape(APP_NAMES.get(app, "Gmail"))
        if refused:
            return f"<h2>{name} access was not granted</h2><p>{html.escape(refused)}</p>"
        return (
            f"<h2>{name} connected</h2><p>You can close this tab. In <code>ragon</code>, choose "
            "<b>I've connected it</b> in <code>/apps</code>; the tools arrive when you restart it "
            "or run <code>ragon resume</code>.</p>"
        )

    @classmethod
    def grants_gmail(cls, token_response: dict[str, Any]) -> bool:
        """Tells whether a token response carries Gmail access.

        Args:
            token_response (Dict[str, Any]): Google's token endpoint reply.

        Returns:
            bool: True unless the reply lists its scopes and Gmail's is not among them.
        """
        scope = token_response.get("scope")
        return scope is None or GMAIL_SCOPE in str(scope).split()

    @classmethod
    def _describe(cls, error: Exception) -> str:
        """Turns an IMAP failure into one readable line.

        imaplib raises with the server's response as bytes, which prints as `b'...'`.

        Args:
            error (Exception): The failure.

        Returns:
            str: A short description.
        """
        detail = error.args[0] if error.args else error
        if isinstance(detail, bytes):
            detail = detail.decode("utf-8", "replace")
        detail = str(detail) or type(error).__name__
        if IMAP_AUTH_FAILED in detail:
            # Most often a grant made with Gmail access unticked, or one revoked since.
            detail += " -- reconnect this account and allow Gmail access"
        return detail

    @classmethod
    def _all_mail_folder(cls, connection: imaplib.IMAP4_SSL) -> str:
        r"""Finds the folder holding every message once, by its special-use attribute.

        The English name `[Gmail]/All Mail` is what most examples hard-code, and it is wrong for
        every account whose interface language is not English. The `\\All` attribute in the LIST
        response is the same folder under any language.

        Args:
            connection (imaplib.IMAP4_SSL): A logged-in connection.

        Returns:
            str: The folder name.
        """
        try:
            status, rows = connection.list()
        except (imaplib.IMAP4.error, OSError):
            return ALL_MAIL_FALLBACK
        if status != IMAP_OK:
            return ALL_MAIL_FALLBACK
        for row in rows or []:
            line = row.decode("utf-8", "replace") if isinstance(row, bytes) else str(row)
            if ALL_MAIL_ATTRIBUTE not in line:
                continue
            # `(\HasNoChildren \All) "/" "[Gmail]/All Mail"` -- the name is the last quoted field.
            quoted = re.findall(r'"([^"]*)"', line)
            if quoted:
                return quoted[-1]
        return ALL_MAIL_FALLBACK

    @classmethod
    def _search_uids(cls, connection: imaplib.IMAP4_SSL, query: str) -> list[bytes]:
        """Runs a Gmail search and returns the matching UIDs, newest last.

        `X-GM-RAW` hands the string to the same engine the Gmail web UI uses, which is why the
        tool's documented syntax survived every change of transport unchanged.

        **The query is always sent as a literal with `CHARSET UTF-8`.** imaplib encodes ordinary
        arguments as ASCII, so a Cyrillic or accented search would raise before it ever reached
        Google -- and this mailbox is partly Russian. A literal also needs no quoting, which
        removes the other half of the problem: a query containing a quote or a backslash.

        Args:
            connection (imaplib.IMAP4_SSL): A connection with a folder selected.
            query (str): Gmail search syntax.

        Returns:
            List[bytes]: Matching UIDs.
        """
        connection.literal = query.encode("utf-8")  # type: ignore[assignment]  # imaplib sends bytes literals as given
        status, data = connection.uid("SEARCH", "CHARSET", "UTF-8", "X-GM-RAW")
        if status in ("NO", "BAD") and query.isascii() and not LINE_BREAK.search(query):
            # Some servers reject CHARSET on a non-standard search key. An ASCII query can be sent
            # the ordinary quoted way, so it is worth one retry before giving up; not one with a
            # line break, which would end the quoted string's line and start a command of its own.
            escaped = query.replace("\\", "\\\\").replace('"', '\\"')
            status, data = connection.uid("SEARCH", "X-GM-RAW", f'"{escaped}"')
        if status != IMAP_OK:
            raise imaplib.IMAP4.error(f"IMAP search failed ({status}).")
        if not data or not data[0]:
            return []
        return data[0].split()

    @classmethod
    def search(cls, query: str, limit: int) -> dict[str, Any]:
        """Finds messages matching a Gmail search query.

        Returns:
            Dict[str, Any]: `messages`, newest first, plus `errors` naming each account that could
                not be searched -- present only when one failed, so a clean answer keeps the shape
                the web UI's tool has always read. `error` alone when no account could be opened.
        """
        connections, error, failures = cls._open_mailboxes()
        if not connections:
            return {"error": error, "errors": failures} if failures else {"error": error}

        limit = max(1, min(limit, MAX_RESULT_LIMIT))
        all_messages = []
        for address, connection in connections.items():
            try:
                all_messages.extend(cls._search_account(connection, address, query, limit))
            except MAILBOX_ERRORS as failure:
                failures.append({"account": address, "error": cls._describe(failure)})
            finally:
                with contextlib.suppress(Exception):
                    connection.logout()

        if len(connections) > 1:
            # Each account gave its own newest; across accounts only the Date header orders them.
            all_messages.sort(key=cls._sent_at, reverse=True)
        answer: dict[str, Any] = {"messages": all_messages[:limit]}
        if failures:
            answer["errors"] = failures
        return answer

    @classmethod
    def _search_account(
        cls, connection: imaplib.IMAP4_SSL, address: str, query: str, limit: int
    ) -> list[dict[str, str]]:
        """Searches one mailbox, with each result's id naming the account it came from.

        Args:
            connection (imaplib.IMAP4_SSL): A connection with a folder selected.
            address (str): The account.
            query (str): Gmail search syntax.
            limit (int): How many results to keep.

        Returns:
            list[dict[str, str]]: The account's newest matches, newest first.
        """
        uids = cls._search_uids(connection, query)
        # Newest first: IMAP returns UIDs ascending, and recency is what a mailbox question almost
        # always means.
        messages = cls._fetch_headers(connection, uids[-limit:][::-1])
        for message in messages:
            message["id"] = f"{address}|{message['id']}"
        return messages

    @classmethod
    def _sent_at(cls, message: dict[str, str]) -> float:
        """Reads when a result was sent, for ordering results from several accounts.

        Args:
            message (dict[str, str]): One summary from `_fetch_headers`.

        Returns:
            float: Seconds since the epoch; 0 for a missing or unreadable Date, which sorts last.
        """
        try:
            sent = email.utils.parsedate_to_datetime(message.get("date", ""))
        except (TypeError, ValueError, IndexError):
            return 0.0
        if sent.tzinfo is None:
            # `-0000` means "zone unknown"; UTC is the closest reading.
            sent = sent.replace(tzinfo=datetime.UTC)
        return sent.timestamp()

    @classmethod
    def _fetch_headers(
        cls, connection: imaplib.IMAP4_SSL, uids: list[bytes]
    ) -> list[dict[str, str]]:
        """Fetches just the headers a result list needs.

        `BODY.PEEK` rather than `BODY` throughout: a search tool that silently marked twenty
        messages as read would be doing real damage to a mailbox.

        Args:
            connection (imaplib.IMAP4_SSL): A connection with a folder selected.
            uids (List[bytes]): UIDs to describe.

        Returns:
            List[Dict[str, str]]: One summary per message.
        """
        results: list[dict[str, str]] = []
        for uid in uids:
            status, data = connection.uid(
                "FETCH",
                uid.decode("ascii"),
                "(X-GM-MSGID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])",
            )
            if status != IMAP_OK:
                raise imaplib.IMAP4.error(f"IMAP header fetch failed ({status}).")
            if not data:
                continue
            prefix, headers = b"", b""
            for item in data:
                if isinstance(item, tuple):
                    prefix, headers = item[0], item[1]
                    break
            message = email.message_from_bytes(headers)
            results.append(
                {
                    "id": cls._message_id(prefix),
                    "from": cls._decode_header(message.get("From", "")),
                    "subject": cls._decode_header(message.get("Subject", "")),
                    "date": cls._decode_header(message.get("Date", "")),
                }
            )
        return results

    @classmethod
    def _message_id(cls, prefix: bytes) -> str:
        """Pulls Gmail's stable message id out of a FETCH response prefix.

        `X-GM-MSGID` is the right id to hand the model rather than the UID: a UID is only
        meaningful inside one folder of one session, while the Gmail id is stable and searchable.

        Args:
            prefix (bytes): The untagged FETCH line, e.g. `1 (X-GM-MSGID 1234 BODY[...] {n}`.

        Returns:
            str: The id, or an empty string.
        """
        found = re.search(rb"X-GM-MSGID\s+(\d+)", prefix or b"")
        return found.group(1).decode("ascii") if found else ""

    @classmethod
    def _fetch_body(
        cls, connection: imaplib.IMAP4_SSL, uid: str, attachment: int | None = None
    ) -> dict[str, Any]:
        """Reads one message in full, without marking it read.

        Args:
            connection (imaplib.IMAP4_SSL): A connection with a folder selected.
            uid (str): The message's UID in that folder.
            attachment (int | None): The number of one attachment (from the `attachments` list),
                to return its bytes instead of the text.

        Returns:
            Dict[str, Any]: The headers, the plain-text body and the attachment list; or `name`,
                `type` and `data` of the attachment asked for; or an `error`.
        """
        try:
            status, fetched = connection.uid("FETCH", uid, "(X-GM-MSGID BODY.PEEK[])")
        except (imaplib.IMAP4.error, OSError):
            return {"error": "Message could not be read."}
        prefix, raw = b"", b""
        for item in fetched or []:
            if isinstance(item, tuple):
                prefix, raw = item[0], item[1]
                break
        if status != IMAP_OK or not raw:
            return {"error": "Message could not be read."}
        parsed = email.message_from_bytes(raw)
        attachments = cls._attachments(parsed)
        if attachment is not None:
            return cls._attachment_bytes(attachments, attachment)
        return {
            "attachments": [
                {
                    "number": number,
                    "name": cls._decode_header(part.get_filename() or ""),
                    "type": part.get_content_type(),
                }
                for number, part in enumerate(attachments, 1)
            ],
            "id": cls._message_id(prefix),
            "from": cls._decode_header(parsed.get("From", "")),
            "to": cls._decode_header(parsed.get("To", "")),
            "subject": cls._decode_header(parsed.get("Subject", "")),
            "date": cls._decode_header(parsed.get("Date", "")),
            "body": cls._extract_text(parsed)[:MAX_BODY_CHARACTERS],
        }

    @classmethod
    def _attachment_bytes(cls, attachments: list[Message], number: int) -> dict[str, Any]:
        """Returns one attachment's name, type and bytes, within the cap.

        Args:
            attachments (list[Message]): The message's attachment parts.
            number (int): The 1-based number asked for.

        Returns:
            dict[str, Any]: `name`, `type`, `data`; or `error`.
        """
        if not 1 <= number <= len(attachments):
            return {"error": "That message has no attachment with that number."}
        part = attachments[number - 1]
        data = part.get_payload(decode=True) or b""
        if len(data) > MAX_ATTACHMENT_SAVE_BYTES:
            return {"error": "The attachment is larger than 25 MiB."}
        return {
            "name": cls._decode_header(part.get_filename() or "") or "attachment",
            "type": part.get_content_type(),
            "data": data,
        }

    @classmethod
    def _attachments(cls, message: Message) -> list[Message]:
        """Lists a message's attachment parts in document order, numbered from 1 by position.

        Args:
            message (Message): The parsed message.

        Returns:
            list[Message]: The parts that carry a file name.
        """
        return [part for part in message.walk() if not part.is_multipart() and part.get_filename()]

    @classmethod
    def send_file(cls, meta: dict[str, Any], data: bytes) -> dict[str, Any]:
        """Sends one mail with one file attached, from the first connected account with Gmail access.

        Only the launcher's MCP server calls this, after Codex's per-call approval of the send; the
        service never sends on its own, and it refuses a browser (see `do_POST`).

        Args:
            meta (Dict[str, Any]): `to` (list of addresses), `subject`, `body`, `name` (file name)
                and `type` (content type).
            data (bytes): The attachment.

        Returns:
            Dict[str, Any]: `sent`, `to`, `from`, or `error`.
        """
        recipients = meta.get("to")
        if (
            not isinstance(recipients, list)
            or not 0 < len(recipients) <= MAX_RECIPIENTS
            or not all(
                isinstance(a, str)
                and len(a) <= MAX_MAILBOX_LENGTH
                and a.find("@") <= MAX_LOCAL_PART_LENGTH
                and ADDRESS_PATTERN.fullmatch(a)
                for a in recipients
            )
        ):
            return {"error": f"to must list 1 to {MAX_RECIPIENTS} plain email addresses."}
        subject, body, name = (str(meta.get(k) or "") for k in ("subject", "body", "name"))
        # A name is the last component only. A subject or name that could break a header line or
        # reorder the text shown is refused; other unprintable characters (the no-break spaces of
        # macOS screenshot names, the joiner of emoji) are ordinary text.
        name = name.replace("\\", "/").rsplit("/", 1)[-1]
        if not name or any(
            unicodedata.category(c) in REFUSED_HEADER_CATEGORIES or c in BIDI_CONTROLS
            for c in subject + name
        ):
            return {
                "error": "The subject and the file name must be one line, and the file needs a name."
            }
        too_big = None
        if len(subject) > MAX_SEND_SUBJECT or len(body) > MAX_SEND_TEXT:
            too_big = "The subject or the text is too long."
        elif len(data) > MAX_SEND_BYTES:
            too_big = "The file is larger than 25 MiB."
        if too_big:
            return {"error": too_big}
        holders = GoogleWorkspaceReader.holding(
            cls.credentials(include_unavailable=True), GMAIL_SCOPE
        )
        account = holders[0] if holders else {KEY_ERROR: NOT_CONNECTED_MESSAGE}
        if KEY_ERROR in account:
            error = account[KEY_ERROR]
            address = account.get("email")
            return {"error": f"{address}: {error}" if address else error}
        message = EmailMessage()
        message["To"] = ", ".join(recipients)
        message["From"] = account["email"]
        message["Subject"] = subject
        message.set_content(body)
        content_type = cls.safe_content_type(meta.get("type"))
        kind, _, sub = content_type.partition("/")
        message.add_attachment(
            data, maintype=kind or "application", subtype=sub or "octet-stream", filename=name
        )
        raw = base64.urlsafe_b64encode(message.as_bytes()).decode()
        request = urllib.request.Request(
            GMAIL_SEND_URL,
            data=json.dumps({"raw": raw}).encode(),
            method="POST",
            headers={
                "Authorization": f"Bearer {account['access_token']}",
                "Content-Type": "application/json",
            },
        )
        try:
            with GoogleWorkspaceReader.opener(request, timeout=SEND_TIMEOUT_SECONDS) as response:
                GoogleDriveUpload.send_receipt(response)
        except (urllib.error.URLError, OSError, ValueError) as error:
            code = getattr(error, "code", None)
            return {
                "error": f"Gmail refused the mail (HTTP {code})."
                if code
                else "Delivery is unknown. Check sent mail before retrying."
            }
        return {"sent": True, "to": recipients, "from": account["email"], "file": name}

    @staticmethod
    def safe_content_type(value: object) -> str:
        """Return the caller's content type if it is one plain type, else plain bytes.

        Used by both sends, so a type never reaches a mail or a Drive multipart header unchecked.

        Args:
            value: The caller's `type`.

        Returns:
            The type, or `application/octet-stream`.
        """
        content_type = value if isinstance(value, str) else ""
        if not CONTENT_TYPE_PATTERN.fullmatch(content_type) or content_type.startswith(
            ("multipart/", "message/")
        ):
            return "application/octet-stream"
        return content_type

    @classmethod
    def upload_file(cls, meta: dict[str, Any], data: bytes) -> dict[str, Any]:
        """Uploads one new file to Drive (see `send_file` for who may call it).

        Args:
            meta (Dict[str, Any]): `name` and `type`.
            data (bytes): The file.

        Returns:
            Dict[str, Any]: `id`, `name`, `account`, or `error`.
        """
        name = str(meta.get("name") or "")
        if not name or any(c in name for c in "\r\n/\\"):
            return {"error": "The file needs a plain one-line name."}
        if len(data) > MAX_UPLOAD_BYTES:
            return {"error": "The file is larger than 50 MiB."}
        accounts = cls.credentials(include_unavailable=True)
        holders = GoogleWorkspaceReader.holding(accounts, DRIVE_SCOPE)
        if holders and KEY_ERROR in holders[0]:
            return {"error": f"{holders[0]['email']}: {holders[0]['error']}"}
        if not any(KEY_ACCESS_TOKEN in account for account in accounts):
            return {"error": NOT_CONNECTED_MESSAGE}
        return GoogleDriveUpload.upload(
            holders[:1], name, cls.safe_content_type(meta.get("type")), data
        )

    @classmethod
    def workspace(cls, path: str, query: dict[str, list[str]]) -> dict[str, Any]:
        """Answers the read-only Drive and Calendar endpoints (specs/DREAMFERENCE_RAGON_APPS.md §9, §9a).

        Serves `/drive/search`, `/drive/file/<id>`, `/calendar/events` and
        `/calendar/event/<calendar>/<id>`.

        Args:
            path (str): The request path.
            query (Dict[str, List[str]]): Its parsed query string.

        Returns:
            Dict[str, Any]: The reader's answer, or `error`.
        """
        if path in (DRIVE_SEARCH_PATH, CALENDAR_EVENTS_PATH):
            return cls._workspace_search(path, query)

        accounts = cls.credentials()
        if not accounts:
            return {"error": NOT_CONNECTED_MESSAGE}
        segments = [urllib.parse.unquote(part) for part in path.split("/")[2:]]
        if (
            path.startswith(("/drive/file/", "/drive/save/"))
            and len(segments) == DRIVE_FILE_SEGMENT_COUNT
        ):
            if segments[0] == DRIVE_SAVE_SEGMENT:
                export_format = (query.get("format") or [""])[0]
                return GoogleWorkspaceReader.drive_save(accounts, segments[1], export_format)
            return GoogleWorkspaceReader.drive_read(accounts, segments[1])
        if path.startswith("/calendar/event/") and len(segments) == CALENDAR_EVENT_SEGMENT_COUNT:
            return GoogleWorkspaceReader.calendar_event(accounts, segments[1], segments[2])
        return {"error": "not found"}

    @classmethod
    def _workspace_search(cls, path: str, query: dict[str, list[str]]) -> dict[str, Any]:
        """Lists Drive files or Calendar events and reports unavailable scoped accounts."""
        accounts = cls.credentials(include_unavailable=True)
        scope = DRIVE_SCOPE if path == DRIVE_SEARCH_PATH else CALENDAR_SCOPE
        failures = cls._refresh_errors(accounts, scope)
        accounts = [account for account in accounts if KEY_ACCESS_TOKEN in account]
        if failures and not GoogleWorkspaceReader.holding(accounts, scope):
            return {"error": cls._account_error_text(failures), "errors": failures}
        if not accounts:
            return {"error": NOT_CONNECTED_MESSAGE}

        def arg(name: str, default: str = "") -> str:
            return (query.get(name) or [default])[0]

        def number(name: str, default: int) -> int:
            try:
                return int(arg(name, str(default)))
            except ValueError:
                return default

        if path == DRIVE_SEARCH_PATH:
            terms = arg("q")
            if not terms:
                return {"error": "q is required"}
            answer = GoogleWorkspaceReader.drive_search(accounts, terms, number("limit", 10))
        else:
            now = time.time()
            start = arg("from") or time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now))
            end = arg("to") or time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now + 7 * 86400))
            answer = GoogleWorkspaceReader.calendar_events(
                accounts,
                start,
                end,
                arg("calendar"),
                arg("q"),
                number("limit", 25),
            )
        if failures:
            answer.setdefault("errors", []).extend(failures)
        return answer

    @classmethod
    def message(cls, message_id: str, attachment: int | None = None) -> dict[str, Any]:
        """Reads one message body, or one of its attachments (`gmail_save_attachment`).

        Args:
            message_id (str): `"<account>|<id>"` or the bare id.
            attachment (int | None): The attachment number, to get its bytes instead.

        Returns:
            dict[str, Any]: The message, the attachment, or an `error`.
        """
        if MESSAGE_ID_SEPARATOR in message_id:
            email, real_id = message_id.split("|", 1)
        else:
            email, real_id = None, message_id
        # imaplib sends arguments as they are: anything but digits could end the line and start
        # a command of its own, behind a tool that promises to only read.
        if not re.fullmatch(r"[0-9]+", real_id):
            return {"error": "Message not found"}

        connections, error, _failures = cls._open_mailboxes()
        if not connections:
            return {"error": error}

        # Every account was logged in to find the one holding the message; all are logged out.
        try:
            return cls._find_message(connections, email, real_id, attachment)
        finally:
            for conn in connections.values():
                cls._logout(conn)

    @classmethod
    def _logout(cls, connection: imaplib.IMAP4_SSL | None) -> None:
        """Logs out without letting a failure surface as the request's failure.

        Args:
            connection (imaplib.IMAP4_SSL | None): The connection; None has nothing to log out of.
        """
        if connection is not None:
            with contextlib.suppress(Exception):
                connection.logout()

    @classmethod
    def _find_message(
        cls,
        connections: dict[str, imaplib.IMAP4_SSL],
        email: str | None,
        real_id: str,
        attachment: int | None = None,
    ) -> dict[str, Any]:
        """Reads a message from the account named, or from the first account that holds it.

        Args:
            connections (dict[str, imaplib.IMAP4_SSL]): Open mailboxes by address.
            email (str | None): The account the message id came from, when it says.
            real_id (str): Gmail's message id, digits only.
            attachment (int | None): The attachment number, to read its bytes instead.

        Returns:
            dict[str, Any]: Headers and `body`, or an error.
        """
        if email and email in connections:
            try:
                found = cls._read_by_gmail_id(connections[email], real_id, attachment)
            except MAILBOX_ERRORS as e:
                return {"error": str(e)}
            return found if found is not None else {"error": "Message not found"}

        held_error: dict[str, Any] | None = None
        for conn in connections.values():
            with contextlib.suppress(*MAILBOX_ERRORS):
                found = cls._read_by_gmail_id(conn, real_id, attachment)
                if found and KEY_ERROR not in found:
                    return found
                if found and attachment is not None and held_error is None:
                    # The account that holds the message said why it cannot give the attachment.
                    held_error = found
        return held_error or {"error": "Message not found"}

    @classmethod
    def _read_by_gmail_id(
        cls, connection: imaplib.IMAP4_SSL, real_id: str, attachment: int | None = None
    ) -> dict[str, Any] | None:
        """Reads the message with a Gmail id from one mailbox.

        Args:
            connection (imaplib.IMAP4_SSL): A connection with a folder selected.
            real_id (str): Gmail's message id, digits only.
            attachment (int | None): The attachment number, to read its bytes instead.

        Returns:
            dict[str, Any] | None: What `_fetch_body` read, or None when the mailbox does not hold it.
        """
        status, data = connection.uid("SEARCH", None, "X-GM-MSGID", real_id)  # type: ignore[arg-type]  # None means no charset
        if status != IMAP_OK or not data[0]:
            return None
        return cls._fetch_body(connection, data[0].split()[0].decode("ascii"), attachment)

    @classmethod
    def _close(cls, connection: imaplib.IMAP4_SSL) -> None:
        """Ends a connection without letting its failure surface as the request's failure.

        Args:
            connection (imaplib.IMAP4_SSL): The connection to close.
        """
        for step in (connection.close, connection.logout):
            with contextlib.suppress(imaplib.IMAP4.error, OSError):
                step()

    @classmethod
    def _decode_header(cls, value: str) -> str:
        """Turns an RFC 2047 encoded header into plain text.

        Args:
            value (str): The raw header value.

        Returns:
            str: The decoded value.
        """
        if not value:
            return ""
        parts = []
        for chunk, charset in email.header.decode_header(value):
            if isinstance(chunk, bytes):
                parts.append(chunk.decode(charset or "utf-8", "replace"))
            else:
                parts.append(chunk)
        return "".join(parts).strip()

    @classmethod
    def _decode_part(cls, part: Message) -> str:
        """Decodes one MIME part's payload to text, falling back to UTF-8 for an unknown charset.

        Args:
            part (Message): The part.

        Returns:
            str: The text, empty if the part has no payload.
        """
        payload = part.get_payload(decode=True)
        if not isinstance(payload, bytes):
            return ""
        charset = part.get_content_charset() or "utf-8"
        try:
            return payload.decode(charset, "replace")
        except (LookupError, UnicodeDecodeError):
            return payload.decode("utf-8", "replace")

    @classmethod
    def _extract_text(cls, message: Message) -> str:
        """Returns the readable body: the plain-text part, or HTML stripped down to text.

        Args:
            message (Message): The parsed message.

        Returns:
            str: The body text, empty if there is none.
        """
        plain, markup = "", ""
        for part in message.walk():
            if part.get_content_maintype() == MIME_MULTIPART:
                continue
            # Attachments are skipped: a search tool answering from a PDF would need a parser this
            # container does not have, and the filename is already in the body's context.
            if (part.get("Content-Disposition") or "").lower().startswith("attachment"):
                continue
            if part.get_content_type() == MIME_PLAIN and not plain:
                plain = cls._decode_part(part)
            elif part.get_content_type() == MIME_HTML and not markup:
                markup = cls._decode_part(part)

        if plain:
            return plain
        if not markup:
            return ""
        without_scripts = re.sub(r"(?is)<(script|style)[^>]*>.*?</\1>", " ", markup)
        return re.sub(r"\s+", " ", re.sub(r"<[^>]+>", " ", without_scripts)).strip()

    # ------------------------------------------------------------------ HTTP

    @classmethod
    def post_refusal(cls, origin: str | None) -> str | None:
        """Decides whether a POST may change the service's state, judged by the page that sent it.

        `/disconnect` and the two OAuth steps take no shared secret, because the pages that call
        them (the web chat's Connect card and this service's own setup page) cannot hold one; so the
        browser's `Origin` header is what keeps another website, or a DNS-rebinding page that
        resolves to 127.0.0.1, from disconnecting an account or connecting its own. A request with
        no `Origin` comes from a program (the launcher, `ragon-admin`), which a browser never sends a
        cross-site POST as.

        Args:
            origin (Optional[str]): The request's `Origin` header.

        Returns:
            Optional[str]: The reason to refuse, or None when the request may proceed.
        """
        if origin is None:
            return None
        allowed = {HOST_ORIGIN, f"http://127.0.0.1:{HOST_PORT}"}
        if origin.rstrip("/") in allowed:
            return None
        return f"requests from {origin} are not accepted"

    @classmethod
    def host_refusal(cls, host: str | None) -> str | None:
        """Decides whether a request may be answered, judged by the name it was sent to.

        Every client reaches the service on loopback (`127.0.0.1:8767`, `localhost:8767`); a
        DNS-rebinding page reaches it under its own site's name, which the `Origin` check does not
        see on a GET. Its `/status` and connect pages take no shared secret, so without this check
        such a page could read which Google accounts are connected.

        Args:
            host (str | None): The request's `Host` header.

        Returns:
            str | None: The reason to refuse, or None when the request may proceed.
        """
        if host is None:
            return None
        try:
            name = urllib.parse.urlsplit("//" + host).hostname
        except ValueError:
            name = None
        if name in {"localhost", "127.0.0.1", "::1"}:
            return None
        return f"requests for {host} are not accepted"

    @classmethod
    def _make_handler(cls, expected: str) -> type[BaseHTTPRequestHandler]:
        """Builds a request-handler subclass bound to this service class and secret.

        Args:
            expected (str): Required value of the shared-secret header.

        Returns:
            type[BaseHTTPRequestHandler]: Handler class for ``ThreadingHTTPServer``.
        """

        class Handler(_RequestHandler):
            pass

        Handler.service = cls
        Handler.expected = expected
        return Handler

    @classmethod
    def serve(cls, port: int = SERVICE_PORT, secret: str | None = None) -> None:
        """Runs the HTTP service until killed.

        Args:
            port (int): Port to listen on.
            secret (Optional[str]): Required value of the shared-secret header. Taken from the
                environment when not given.
        """
        with cls._http_server(("0.0.0.0", port), secret) as server:
            server.serve_forever()

    @classmethod
    def _http_server(cls, address: tuple[str, int], secret: str | None) -> ThreadingHTTPServer:
        """Binds the HTTP service and returns it to its owner for shutdown."""
        expected = secret or os.environ.get("RAGON_GMAIL_SECRET", "")
        try:
            return ThreadingHTTPServer(address, cls._make_handler(expected))
        except OSError as error:
            if error.errno == errno.EADDRINUSE:
                target = (
                    f"port {address[1]} is already in use" if address[1] else "no free port is left"
                )
                raise OSError(
                    error.errno, f"{target}. Stop the program that holds a port, then start again."
                ) from error
            # The standalone Linux container script does not have the package.
            if __package__:
                from dreamference.config.port_claim import PortClaim

                with PortClaim.named(address[1]):
                    raise
            raise


class _RequestHandler(UnreadBodyHandler):
    """The HTTP request handler; ``GmailSearchService.serve`` binds the service and secret."""

    service: type[GmailSearchService] = GmailSearchService
    expected: str = ""
    timeout = READ_SECONDS

    def parse_request(self) -> bool:
        """Judges every request by its ``Host`` header before any route runs.

        Returns:
            bool: True when the request is well-formed and its ``Host`` is local.
        """
        # Every method is judged by its Host first (`host_refusal`).
        if not super().parse_request():
            return False
        refused = self.service.host_refusal(self.headers.get("Host"))
        if refused:
            # The body stays unread, so the connection must not carry another request.
            self.close_connection = True
            self._reply(403, {"error": refused})
            return False
        return True

    def _reply(self, status: int, body: dict[str, Any]) -> None:
        encoded = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def _reply_file(self, answer: dict[str, Any]) -> None:
        """Answers with a file's bytes, or with the JSON error."""
        data = answer.get("data")
        if not isinstance(data, bytes):
            self._reply(200, answer if KEY_ERROR in answer else {"error": "No file."})
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(data)))
        self.send_header(
            "X-Ragon-File-Name", urllib.parse.quote(str(answer.get("name", "")), safe="")
        )
        file_type = str(answer.get("type", "")).replace("\r", "").replace("\n", "")
        if not (file_type and file_type.isascii() and file_type.isprintable()):
            file_type = "application/octet-stream"
        self.send_header("X-Ragon-File-Type", file_type)
        self.end_headers()
        self.wfile.write(data)

    def _redirect(self, location: str) -> None:
        self.send_response(302)
        self.send_header("Location", location)
        self.end_headers()

    def _html(self, inner: str) -> None:
        # A page of its own, opened in the browser by `/apps`; it closes like any tab.
        body = (
            '<!doctype html><html><head><meta charset="utf-8">'
            '<title>Ragon</title><meta name="viewport" '
            'content="width=device-width,initial-scale=1">'
            f"<style>{PAGE_STYLE}</style></head><body><main>"
            f"{inner}"
            "</main></body></html>"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _page(self, message: str) -> None:
        self._html(f"<h2>Ragon</h2><p>{message}</p>")

    def _setup_page(self, app: str = "gmail") -> None:
        """Serves the HTML for Ragon's own Google OAuth flow, for one app.

        Args:
            app (str): `gmail`, `drive` or `calendar`: which scope the consent asks for.
        """
        name = APP_NAMES[app]
        full_access = (
            ""
            if app == SERVICE_GMAIL
            else (
                f'<p class="note">ⓘ Google will describe {name} access as full access ("see, edit, create and '
                "delete\"): GNOME's client may ask for nothing narrower. Ragon only reads; it has no way to "
                "change or delete anything.</p>"
            )
        )
        self._html(
            f"""
            <h2>Connect {name}</h2>
            <p>Ragon authenticates directly with Google. What it reads stays on this machine.</p>
            <p class="note">ⓘ The consent screen will say <b style="display:inline">GNOME</b> —
            Ragon authenticates through the GNOME desktop's Google integration.
            No Ragon credentials are sent to Google.</p>
            {full_access}
            <button id="start-btn" class="btn-primary">Authorize with Google</button>
            <div class="divider">
              <p class="muted">If Google's page ends at an address that does not load (a browser on
              another machine), paste that address here:</p>
              <input type="text" id="pasted" placeholder="http://localhost:8767/?state=…&amp;code=…">
              <button id="paste-btn" class="btn-secondary">Finish connecting</button>
              <p id="paste-result" class="muted"></p>
            </div>
            <p class="muted">Then return to <code>ragon</code> and choose <b>I've connected it</b>.</p>
            <script>
                document.getElementById('start-btn').onclick = async () => {{
                    const res = await fetch('/api/google/oauth/start?app={app}', {{ method: 'POST' }});
                    const data = await res.json();
                    if (data.auth_url) window.open(data.auth_url, '_blank');
                }};
                document.getElementById('paste-btn').onclick = async () => {{
                    const url = document.getElementById('pasted').value;
                    const res = await fetch('/api/google/oauth/complete', {{
                        method: 'POST', body: JSON.stringify({{ url }}) }});
                    const data = await res.json();
                    document.getElementById('paste-result').textContent =
                        data.email ? 'Connected ' + data.email + '.' : (data.error || 'That did not work.');
                }};
            </script>
            """
        )

    def _body(self) -> str:
        """Reads the request's body as text."""
        raw = (self.headers.get("Content-Length") or "0").strip()
        # A sign or a non-ASCII digit is no length (`read(-1)` would wait for the peer to close).
        content_length = (
            int(raw) if raw.isascii() and raw.isdigit() and len(raw) <= MAX_LENGTH_DIGITS else 0
        )
        if content_length > MAX_POST_BODY_BYTES:
            return ""  # these bodies are a small JSON object: never hold the thread for more
        # Undecodable bytes become U+FFFD, so the JSON parse refuses them with a 400.
        raw_body = self.rfile.read(content_length)
        self.body_read = content_length > 0
        return raw_body.decode("utf-8", errors="replace")

    def _app_asked(self, query: dict[str, list[str]]) -> str:
        """Names the app a request is for, Gmail unless it names another known one."""
        app = (query.get("app") or ["gmail"])[0]
        return app if app in APP_SCOPES else "gmail"

    def _start_oauth(self, query: dict[str, list[str]]) -> None:
        """Answers with the consent address for the app asked for."""
        verifier = secrets.token_urlsafe(32)
        challenge = (
            base64.urlsafe_b64encode(hashlib.sha256(verifier.encode("ascii")).digest())
            .decode("ascii")
            .rstrip("=")
        )
        app = self._app_asked(query)
        state = self.service.new_state(app, verifier)
        self._reply(200, {"auth_url": self.service.auth_url(app, state, challenge)})

    def _disconnect(self) -> None:
        """Forgets the account the body names."""
        post_data = self._body()
        try:
            address = json.loads(post_data).get("email")
            if address:
                success = self.service.delete_token(address)
                self._reply(200, {"status": "ok", "deleted": success})
                return
        # A body that is not JSON, not an object, or names something that is no address.
        except (OSError, ValueError, TypeError, AttributeError) as e:
            self._reply(400, {"error": str(e)})
            return
        self._reply(400, {"error": "Invalid request"})

    def _complete_oauth(self) -> None:
        """Finishes a consent from the address its page ended at, pasted into the setup page."""
        post_data = self._body()
        try:
            url = json.loads(post_data).get("url", "")
            q = urllib.parse.parse_qs(urllib.parse.urlparse(url).query)
            finished = None
            if KEY_CODE in q and KEY_STATE in q:
                finished = self.service.finish_consent(q["code"][0], q["state"][0])
            if finished:
                app, tokens, address = finished
                refused = self.service.accept_grant(app, tokens, address)
                if refused:
                    self._reply(400, {"error": refused})
                else:
                    self._reply(200, {"status": "ok", "email": address})
                return
        except GOOGLE_CALL_ERRORS as e:
            self._reply(400, {"error": str(e)})
            return
        self._reply(400, {"error": "Invalid URL or exchange failed"})

    @staticmethod
    def _desk_work_enabled() -> bool:
        """Read the flag staged from the primary configuration into the service mount."""
        try:
            return (pathlib.Path(CONFIG_DIR) / DESK_WORK_FLAG).read_bytes() == DESK_WORK_ON
        except OSError:
            return False

    def _send(self, path: str) -> None:
        """Answers `/gmail/send` and `/drive/upload`: behind the secret, never from a browser."""
        if self.headers.get("Origin") is not None:
            self._reply(403, {"error": "sending is only accepted from the launcher"})
            return
        if self._authorised():
            self._send_authorised(path)

    def _send_authorised(self, path: str) -> None:
        """Read a bounded file and transfer it through the selected connector."""
        if not self._desk_work_enabled():
            self._reply(404, {"error": "desk work is off"})
            return
        lengths = self.headers.get_all("Content-Length", [])
        if (
            self.headers.get("Transfer-Encoding") is not None
            or len(lengths) != 1
            or re.fullmatch(r"[0-9]+", lengths[0]) is None
        ):
            self._reply(400, {"error": "A single decimal Content-Length is required."})
            return
        digits = lengths[0].lstrip("0") or "0"
        cap = MAX_SEND_BYTES if path == SEND_PATH else MAX_UPLOAD_BYTES
        if len(digits) > len(str(cap)) or int(digits) > cap:
            self._reply(413, {"error": "The file is too large."})
            return
        try:
            meta = json.loads(urllib.parse.unquote(self.headers.get(META_HEADER) or "{}"))
        except ValueError:
            meta = None
        if not isinstance(meta, dict):
            self._reply(400, {"error": "The request carries no description."})
            return
        length = int(digits)
        try:
            self.connection.settimeout(30)
            data = self.rfile.read(length)
            if len(data) != length:
                raise ValueError("incomplete body")
            self.body_read = True
        except (OSError, ValueError):
            self._reply(400, {"error": "The file did not arrive in full."})
            return
        self._reply(
            200,
            self.service.send_file(meta, data)
            if path == SEND_PATH
            else self.service.upload_file(meta, data),
        )

    def do_POST(self) -> None:  # noqa: N802 - base name
        """Serves OAuth start, OAuth complete and account disconnect."""
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path in (SEND_PATH, UPLOAD_PATH):
            self._send(parsed.path)
            return
        refused = self.service.post_refusal(self.headers.get("Origin"))
        if refused:
            self._reply(403, {"error": refused})
        elif parsed.path == OAUTH_START_PATH:
            self._start_oauth(urllib.parse.parse_qs(parsed.query))
        elif parsed.path == DISCONNECT_PATH:
            self._disconnect()
        elif parsed.path == OAUTH_COMPLETE_PATH:
            self._complete_oauth()
        else:
            self._reply(404, {"error": "not found"})

    def _oauth_redirect(self, code: str, state: str) -> None:
        """Finishes a consent Google redirected the browser back from."""
        try:
            finished = self.service.finish_consent(code, state)
            if finished:
                app, tokens, address = finished
                self._html(
                    self.service.grant_page(app, self.service.accept_grant(app, tokens, address))
                )
                return
        except GOOGLE_CALL_ERRORS as e:
            self._html(f"<h2>Error</h2><p>{html.escape(str(e))}</p>")
            return
        self._html("<h2>Error</h2><p>Invalid state or token exchange failed.</p>")

    def _authorised(self) -> bool:
        """Checks the shared secret, answering the request when it does not match."""
        # Fails closed: started without a secret, it would otherwise serve mail to anyone.
        if not self.expected:
            self._reply(401, {"error": NO_SECRET_ERROR})
            return False
        if not hmac.compare_digest(
            (self.headers.get(AUTH_HEADER) or "").encode(), self.expected.encode()
        ):
            self._reply(401, {"error": "unauthorised"})
            return False
        return True

    def _search(self, query: dict[str, list[str]]) -> None:
        """Answers a mailbox search."""
        terms = (query.get("query") or [""])[0]
        if not terms:
            self._reply(400, {"error": "query is required"})
            return
        try:
            limit = int((query.get("limit") or [str(DEFAULT_RESULT_LIMIT)])[0])
        except ValueError:
            limit = DEFAULT_RESULT_LIMIT
        self._reply(200, self.service.search(terms, limit))

    def _read_for_a_client(self, path: str, query: dict[str, list[str]]) -> None:
        """Answers the routes that read the user's data, behind the shared secret."""
        if path == SEARCH_PATH:
            self._search(query)
        elif path.startswith("/drive/save/"):
            self._reply_file(self.service.workspace(path, query))
        elif path.startswith(("/drive/", "/calendar/")):
            self._reply(200, self.service.workspace(path, query))
        elif path.startswith("/message/") and ATTACHMENT_INFIX in path:
            # `/message/<id>/attachment/<n>`: the file's bytes, for the launcher to save.
            ident, _, number = path[len("/message/") :].partition(ATTACHMENT_INFIX)
            self._reply_file(
                self.service.message(urllib.parse.unquote(ident), int(number))
                if number.isascii() and number.isdigit()
                else {"error": "The attachment number must be a number."}
            )
        elif path.startswith("/message/"):
            # Decoded: a client may percent-encode the `@` and `|` in "<account>|<id>".
            message_id = urllib.parse.unquote(path.rsplit("/", 1)[-1])
            self._reply(200, self.service.message(message_id))
        else:
            self._reply(404, {"error": "not found"})

    def do_GET(self) -> None:  # noqa: N802 - base name
        """Serves OAuth redirect, status, setup page and authenticated read routes."""
        parsed = urllib.parse.urlparse(self.path)
        query = urllib.parse.parse_qs(parsed.query)

        if parsed.path == ROOT_PATH and KEY_CODE in query and KEY_STATE in query:
            self._oauth_redirect(query["code"][0], query["state"][0])
        # Read by `/apps` and `ragon-admin google status` to show what is connected. It
        # exposes no mail and needs no secret.
        elif parsed.path in ("/health", "/status"):
            self._reply(200, self.service.status())
        elif parsed.path == LEGACY_START_PATH:
            self._redirect(CONNECT_PATH)
        elif parsed.path == CONNECT_PATH:
            self._setup_page(self._app_asked(query))
        elif self._authorised():
            self._read_for_a_client(parsed.path, query)

    def log_message(self, *args: object) -> None:
        """Silenced: request logs would record the user's search terms."""


if __name__ == "__main__":
    GmailSearchService.serve()
