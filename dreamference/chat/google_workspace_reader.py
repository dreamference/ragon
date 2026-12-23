"""Read-only Google Drive and Google Calendar for Ragon's apps.

Specified in specs/DREAMFERENCE_RAGON_APPS.md §9 and §9a.

The Google service (`gmail_search_service.py`, container `dreamference-gmail`) calls this with
the accounts it holds tokens for; `ragon apps serve drive|calendar` reaches it through the
service's `/drive/…` and `/calendar/…` endpoints. It is staged into the container beside the
service, so it imports nothing but the standard library.

**Read-only by construction.** GNOME's OAuth client is refused the read-only scopes, so the tokens
carry the full `drive` and `calendar` scopes (§11.1 item 5). The only requests made here are
`files.list`, `files.get`, `files.export`, `calendarList.list`, `events.list` and `events.get`:
there is no method that writes except the two send verbs (`drive_upload` here and the Gmail send in
`gmail_search_service`), each for a call the user approved (DESK_WORK §8.1a); no other is to be added.
"""

import datetime
import hashlib
import json
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from http.client import HTTPException, HTTPResponse
from typing import Any, Final

DRIVE_SCOPE: Final[str] = "https://www.googleapis.com/auth/drive"
CALENDAR_SCOPE: Final[str] = "https://www.googleapis.com/auth/calendar"

DRIVE_API: Final[str] = "https://www.googleapis.com/drive/v3"
DRIVE_UPLOAD_API: Final[str] = "https://www.googleapis.com/upload/drive/v3"
CALENDAR_API: Final[str] = "https://www.googleapis.com/calendar/v3"

# The same caps as Gmail's: enough for the model to choose from, and a body it can read whole.
MAX_RESULTS: Final[int] = 20
MAX_EVENTS: Final[int] = 50
MAX_TEXT_CHARACTERS: Final[int] = 20_000

# A plain-text file is downloaded whole only below this; Google refuses exports over 10 MB anyway.
MAX_DOWNLOAD_BYTES: Final[int] = 1024 * 1024

MAX_DRIVE_SAVE_BYTES: Final[int] = 50 * 1024 * 1024
KEY_ERROR: Final[str] = "error"

# What `drive_save` exports a Google file as (specs/DREAMFERENCE_RAGON_DESK_WORK.md §8.1).
SAVE_FORMATS: Final[dict[str, tuple[str, str]]] = {
    "docx": ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "docx"),
    "xlsx": ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "xlsx"),
    "pptx": ("application/vnd.openxmlformats-officedocument.presentationml.presentation", "pptx"),
    "pdf": ("application/pdf", "pdf"),
}
SAVE_DEFAULTS: Final[dict[str, str]] = {
    "application/vnd.google-apps.document": "docx",
    "application/vnd.google-apps.spreadsheet": "xlsx",
    "application/vnd.google-apps.presentation": "pptx",
}

# Google Workspace types and what each is exported as.
EXPORT_TYPES: Final[dict[str, str]] = {
    "application/vnd.google-apps.document": "text/plain",
    "application/vnd.google-apps.presentation": "text/plain",
    "application/vnd.google-apps.spreadsheet": "text/csv",
}

# What a search answers with, per file and per event.
FILE_FIELDS: Final[str] = (
    "files(id,name,mimeType,modifiedTime,owners(emailAddress),driveId),nextPageToken"
)
EVENT_FIELDS: Final[str] = (
    "items(id,summary,start,end,location,organizer(email),attendees(email),status)"
)

REQUEST_TIMEOUT_SECONDS: Final[int] = 30
HTTP_OK: Final[int] = 200

Account = dict[str, Any]
Opener = Callable[..., Any]


class GoogleWorkspaceReader:
    """Searches and reads Drive files and Calendar events, read-only.

    Every connected account that holds the scope is asked.
    """

    # Replaced in tests; the service never changes it.
    opener: Opener = staticmethod(urllib.request.urlopen)

    @classmethod
    def holding(cls, accounts: list[Account], scope: str) -> list[Account]:
        """Picks the accounts whose grant includes a scope.

        Args:
            accounts (List[Account]): `email`, `access_token` and `scopes` per account.
            scope (str): The scope the request needs.

        Returns:
            List[Account]: Those accounts, in the order given.
        """
        return [account for account in accounts if scope in (account.get("scopes") or [])]

    @classmethod
    def _get(cls, url: str, token: str, raw: bool = False) -> tuple[int, Any]:
        """Sends one authenticated GET.

        Args:
            url (str): The full URL.
            token (str): The account's access token.
            raw (bool): Return the body as bytes rather than parsed JSON.

        Returns:
            Tuple[int, Any]: The status and the body; on HTTP errors, Google's error message.
        """
        request = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"})
        try:
            with cls.opener(request, timeout=REQUEST_TIMEOUT_SECONDS) as response:
                body = response.read(MAX_DOWNLOAD_BYTES + 1)
                return response.status, body if raw else json.loads(body or b"{}")
        except urllib.error.HTTPError as error:
            try:
                message = json.loads(error.read() or b"{}").get("error", {}).get("message")
            except ValueError:
                message = None
            return error.code, {"error": message or f"HTTP {error.code}"}

    @classmethod
    def _drive_query(cls, terms: str) -> str:
        """Builds a Drive `q` that matches names or content and leaves out the bin.

        Args:
            terms (str): What the user looks for, as plain words.

        Returns:
            str: A Drive query with the words quoted.
        """
        quoted = terms.replace("\\", "\\\\").replace("'", "\\'")
        return f"(name contains '{quoted}' or fullText contains '{quoted}') and trashed = false"

    @classmethod
    def drive_search(cls, accounts: list[Account], terms: str, limit: int) -> dict[str, Any]:
        """Searches My Drive and the shared drives of every account holding the Drive scope.

        Args:
            accounts (List[Account]): Connected accounts with fresh access tokens.
            terms (str): Words to look for in names and content.
            limit (int): Results wanted in all, clamped to `MAX_RESULTS`.

        Returns:
            Dict[str, Any]: `files` (ids are `"<account>|<file id>"`), plus `errors` for accounts
                that failed, or `error` when no account holds the scope.
        """
        holders = cls.holding(accounts, DRIVE_SCOPE)
        if not holders:
            return {"error": "No connected account has Google Drive access. Connect it with /apps."}
        limit = max(1, min(limit, MAX_RESULTS))
        query = urllib.parse.urlencode(
            {
                "q": cls._drive_query(terms),
                "pageSize": limit,
                "fields": FILE_FIELDS,
                "corpora": "allDrives",
                "includeItemsFromAllDrives": "true",
                "supportsAllDrives": "true",
                "orderBy": "modifiedTime desc",
            }
        )
        files: list[dict[str, Any]] = []
        errors: list[dict[str, str]] = []
        for account in holders:
            status, body = cls._get(f"{DRIVE_API}/files?{query}", account["access_token"])
            if status != HTTP_OK:
                errors.append(
                    {"account": account["email"], "error": body.get("error", f"HTTP {status}")}
                )
                continue
            for item in body.get("files", []):
                files.append(
                    {
                        "id": f"{account['email']}|{item.get('id', '')}",
                        "account": account["email"],
                        "name": item.get("name", ""),
                        "type": item.get("mimeType", ""),
                        "modified": item.get("modifiedTime", ""),
                        "owner": ", ".join(
                            o.get("emailAddress", "") for o in item.get("owners") or []
                        ),
                        "shared_drive": item.get("driveId", ""),
                    }
                )
        # Each account answers newest first; across accounts the newest of all of them win.
        files.sort(key=lambda found: found["modified"], reverse=True)
        answer: dict[str, Any] = {"files": files[:limit]}
        if errors:
            answer["errors"] = errors
        return answer

    @classmethod
    def _split(
        cls, accounts: list[Account], scope: str, qualified: str
    ) -> tuple[Account | None, str]:
        """Resolves an `"<account>|<id>"` id to its account; a bare id goes to the first holder.

        Args:
            accounts (List[Account]): Connected accounts.
            scope (str): The scope the account must hold.
            qualified (str): The id as a search returned it.

        Returns:
            Tuple[Optional[Account], str]: The account (None when none holds the scope) and the id.
        """
        holders = cls.holding(accounts, scope)
        email, _, bare = qualified.rpartition("|")
        if email:
            return next((a for a in holders if a["email"] == email), None), bare
        return (holders[0] if holders else None), bare

    @classmethod
    def drive_read(cls, accounts: list[Account], qualified_id: str) -> dict[str, Any]:
        """Reads one file as text: Docs and Slides exported as text, Sheets as CSV, `text/*` as is.

        Args:
            accounts (List[Account]): Connected accounts with fresh access tokens.
            qualified_id (str): `"<account>|<file id>"`, as `drive_search` returned it.

        Returns:
            Dict[str, Any]: `id`, `name`, `type`, `modified` and `text` (at most
                `MAX_TEXT_CHARACTERS`), or `error`; binary files are refused with their type.
        """
        account, file_id = cls._split(accounts, DRIVE_SCOPE, qualified_id)
        if account is None or not file_id:
            return {"error": "No connected account with Drive access holds that file."}
        token = account["access_token"]
        quoted = urllib.parse.quote(file_id, safe="")
        status, meta = cls._get(
            f"{DRIVE_API}/files/{quoted}?supportsAllDrives=true&fields=id,name,mimeType,modifiedTime,size",
            token,
        )
        if status != HTTP_OK:
            return {"error": meta.get("error", f"HTTP {status}")}
        mime = meta.get("mimeType", "")
        if mime in EXPORT_TYPES:
            url = f"{DRIVE_API}/files/{quoted}/export?" + urllib.parse.urlencode(
                {"mimeType": EXPORT_TYPES[mime]}
            )
        elif mime.startswith("text/") and int(meta.get("size") or 0) <= MAX_DOWNLOAD_BYTES:
            url = f"{DRIVE_API}/files/{quoted}?alt=media&supportsAllDrives=true"
        else:
            return {
                "error": f"{meta.get('name', 'The file')} is {mime or 'a binary file'} "
                f"({meta.get('size', '?')} bytes), which Ragon does not read as text."
            }
        status, body = cls._get(url, token, raw=True)
        if status != HTTP_OK:
            return {
                "error": body.get("error", f"HTTP {status}")
                if isinstance(body, dict)
                else f"HTTP {status}"
            }
        text = body.decode("utf-8", errors="replace")
        return {
            "id": qualified_id,
            "account": account["email"],
            "name": meta.get("name", ""),
            "type": mime,
            "modified": meta.get("modifiedTime", ""),
            "text": text[:MAX_TEXT_CHARACTERS],
        }

    @classmethod
    def _save_target(cls, meta: dict[str, Any], quoted: str, fmt: str) -> dict[str, str]:
        """Chooses what to download: an export of a Google file, or a binary file's own bytes.

        Args:
            meta (dict[str, Any]): The file's `name`, `mimeType` and `size`.
            quoted (str): The percent-encoded file id.
            fmt (str): The format asked for, or empty.

        Returns:
            dict[str, str]: `name`, `type` and `url`; or `error`.
        """
        mime = meta.get("mimeType", "")
        name = meta.get("name", "") or "download"
        if not mime.startswith("application/vnd.google-apps."):
            if fmt:
                return {
                    "error": f"{name} is not a Google file: it is saved as it is, without a format."
                }
            if int(meta.get("size") or 0) > MAX_DRIVE_SAVE_BYTES:
                return {"error": "The file is larger than 50 MiB."}
            url = f"{DRIVE_API}/files/{quoted}?alt=media&supportsAllDrives=true"
            return {"name": name, "type": mime, "url": url}
        chosen = fmt or SAVE_DEFAULTS.get(mime, "pdf")
        if chosen not in SAVE_FORMATS:
            return {"error": "format must be docx, xlsx, pptx or pdf."}
        out_mime, extension = SAVE_FORMATS[chosen]
        if not name.lower().endswith("." + extension):
            name = f"{name}.{extension}"
        query = urllib.parse.urlencode({"mimeType": out_mime})
        return {"name": name, "type": out_mime, "url": f"{DRIVE_API}/files/{quoted}/export?{query}"}

    @staticmethod
    def send_receipt(response: HTTPResponse) -> dict[str, Any]:
        """Reads one bounded Google acknowledgement containing the created item ID."""
        limit = 1_000_000
        try:
            raw = response.read(limit + 1)
        except HTTPException as error:
            raise ValueError("incomplete acknowledgement") from error
        if len(raw) > limit:
            raise ValueError("oversized acknowledgement")
        receipt = json.loads(raw)
        if (
            not isinstance(receipt, dict)
            or not isinstance(receipt.get("id"), str)
            or not receipt["id"]
        ):
            raise ValueError("missing item ID")
        return receipt

    @classmethod
    def drive_upload(
        cls, accounts: list[Account], name: str, mime: str, data: bytes
    ) -> dict[str, Any]:
        """Uploads one new file to the root of My Drive of the first account holding Drive access.

        A new file only: nothing is replaced or deleted. The caller (the launcher's MCP server)
        has already had the user's approval for this one upload.

        Args:
            accounts (List[Account]): Connected accounts with fresh access tokens.
            name (str): The file name in Drive.
            mime (str): The content type.
            data (bytes): The file's bytes.

        Returns:
            Dict[str, Any]: `id`, `name` and `account`, or `error`.
        """
        holders = cls.holding(accounts, DRIVE_SCOPE)
        if not holders:
            return {"error": "No connected account has Drive access."}
        account = holders[0]
        boundary = "ragon" + hashlib.sha256(data[:4096] + name.encode()).hexdigest()[:24]
        meta = json.dumps({"name": name}).encode()
        body = (
            f"--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n".encode()
            + meta
            + f"\r\n--{boundary}\r\nContent-Type: {mime}\r\n\r\n".encode()
            + data
            + f"\r\n--{boundary}--".encode()
        )
        request = urllib.request.Request(
            f"{DRIVE_UPLOAD_API}/files?uploadType=multipart&supportsAllDrives=true&fields=id,name",
            data=body,
            method="POST",
            headers={
                "Authorization": f"Bearer {account['access_token']}",
                "Content-Type": f"multipart/related; boundary={boundary}",
            },
        )
        try:
            with cls.opener(request, timeout=REQUEST_TIMEOUT_SECONDS) as response:
                answer = cls.send_receipt(response)
        except (urllib.error.URLError, OSError, ValueError) as error:
            code = getattr(error, "code", None)
            return {
                "error": f"Drive refused the upload (HTTP {code})."
                if code
                else "Delivery is unknown. Check Drive before retrying."
            }
        return {
            "id": answer.get("id", ""),
            "name": answer.get("name", name),
            "account": account["email"],
        }

    @classmethod
    def drive_save(
        cls, accounts: list[Account], qualified_id: str, fmt: str = ""
    ) -> dict[str, Any]:
        """Fetches one file's bytes: a Google file exported, a binary file as it is.

        The service runs in a container, so it returns the bytes and the launcher's MCP server
        writes them into the thread's folder.

        Args:
            accounts (List[Account]): Connected accounts with fresh access tokens.
            qualified_id (str): `"<account>|<file id>"`, as `drive_search` returned it.
            fmt (str): `docx`, `xlsx`, `pptx` or `pdf` for a Google file; empty for the default.

        Returns:
            Dict[str, Any]: `name`, `type` and `data` (bytes), or `error`.
        """
        account, file_id = cls._split(accounts, DRIVE_SCOPE, qualified_id)
        if account is None or not file_id:
            return {"error": "No connected account with Drive access holds that file."}
        token = account["access_token"]
        quoted = urllib.parse.quote(file_id, safe="")
        status, meta = cls._get(
            f"{DRIVE_API}/files/{quoted}?supportsAllDrives=true&fields=id,name,mimeType,size", token
        )
        if status != HTTP_OK:
            return {"error": meta.get("error", f"HTTP {status}")}
        target = cls._save_target(meta, quoted, fmt)
        if KEY_ERROR in target:
            return target
        name, out_mime, url = target["name"], target["type"], target["url"]
        request = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"})
        try:
            with cls.opener(request, timeout=REQUEST_TIMEOUT_SECONDS) as response:
                data = response.read(MAX_DRIVE_SAVE_BYTES + 1)
        except (urllib.error.URLError, OSError) as error:
            code = getattr(error, "code", None)
            return {
                "error": f"Drive refused the download (HTTP {code})."
                if code
                else "Drive could not be reached."
            }
        if len(data) > MAX_DRIVE_SAVE_BYTES:
            return {"error": "The file is larger than 50 MiB."}
        return {"name": name, "type": out_mime, "data": data}

    @classmethod
    def _calendars(cls, account: Account) -> tuple[list[str], str | None]:
        """Lists one account's calendars.

        Args:
            account (Account): A connected account.

        Returns:
            Tuple[List[str], Optional[str]]: Calendar ids, and an error when the list failed.
        """
        status, body = cls._get(
            f"{CALENDAR_API}/users/me/calendarList?fields=items(id)", account["access_token"]
        )
        if status != HTTP_OK:
            return [], body.get("error", f"HTTP {status}")
        return [item["id"] for item in body.get("items", []) if item.get("id")], None

    @classmethod
    def _event(cls, account: Account, calendar: str, item: dict[str, Any]) -> dict[str, Any]:
        """Flattens one event to the columns the tools show.

        Args:
            account (Account): The account it came from.
            calendar (str): Its calendar id.
            item (Dict[str, Any]): Google's event resource.

        Returns:
            Dict[str, Any]: id, account, calendar, start, end, title, location, organiser,
                attendee count (and description when present).
        """

        def when(key: str) -> str:
            moment = item.get(key) or {}
            return moment.get("dateTime") or moment.get("date") or ""

        event = {
            "id": item.get("id", ""),
            "account": account["email"],
            "calendar": f"{account['email']}|{calendar}",
            "start": when("start"),
            "end": when("end"),
            "title": item.get("summary", ""),
            "location": item.get("location", ""),
            "organiser": (item.get("organizer") or {}).get("email", ""),
            "attendees": len(item.get("attendees") or []),
        }
        if item.get("description"):
            event["description"] = item["description"][:MAX_TEXT_CHARACTERS]
        return event

    @classmethod
    def _moment(cls, when: str) -> datetime.datetime:
        """Turns an event's start into a point in time, so calendars in other zones compare.

        Args:
            when (str): RFC 3339 `dateTime` with its offset, or an all-day `date`.

        Returns:
            datetime.datetime: The moment in UTC; an all-day date at its midnight UTC, and an
                unreadable start before everything.
        """
        try:
            moment = datetime.datetime.fromisoformat(when)
        except ValueError:
            return datetime.datetime.min.replace(tzinfo=datetime.UTC)
        if moment.tzinfo is None:
            moment = moment.replace(tzinfo=datetime.UTC)
        return moment.astimezone(datetime.UTC)

    @classmethod
    def calendar_events(
        cls,
        accounts: list[Account],
        start: str,
        end: str,
        calendar: str = "",
        terms: str = "",
        limit: int = 25,
    ) -> dict[str, Any]:
        """Lists (or searches) events between two times.

        Every calendar of every account holding the Calendar scope is asked.

        Args:
            accounts (List[Account]): Connected accounts with fresh access tokens.
            start (str): RFC 3339 lower bound.
            end (str): RFC 3339 upper bound.
            calendar (str): `"<account>|<calendar id>"` or a bare calendar id; empty for all.
            terms (str): Free-text search (`q`); empty to list.
            limit (int): Events wanted in all, clamped to `MAX_EVENTS`.

        Returns:
            Dict[str, Any]: `events`, earliest first, plus `errors` for calendars that failed.
        """
        holders = cls.holding(accounts, CALENDAR_SCOPE)
        if not holders:
            return {
                "error": "No connected account has Google Calendar access. Connect it with /apps."
            }
        limit = max(1, min(limit, MAX_EVENTS))
        params = {
            "timeMin": start,
            "timeMax": end,
            "singleEvents": "true",
            "orderBy": "startTime",
            "maxResults": limit,
            "fields": EVENT_FIELDS,
        }
        if terms:
            params["q"] = terms
        events: list[dict[str, Any]] = []
        errors: list[dict[str, str]] = []
        wanted_account, _, wanted_calendar = calendar.rpartition("|")
        for account in holders:
            if wanted_account and account["email"] != wanted_account:
                continue
            if wanted_calendar:
                calendars, error = [wanted_calendar], None
            else:
                calendars, error = cls._calendars(account)
            if error:
                errors.append({"account": account["email"], "error": error})
            for calendar_id in calendars:
                url = (
                    f"{CALENDAR_API}/calendars/{urllib.parse.quote(calendar_id, safe='')}/events?"
                    + urllib.parse.urlencode(params)
                )
                status, body = cls._get(url, account["access_token"])
                if status != HTTP_OK:
                    errors.append(
                        {
                            "account": account["email"],
                            "error": f"{calendar_id}: {body.get('error')}",
                        }
                    )
                    continue
                events.extend(
                    cls._event(account, calendar_id, item) for item in body.get("items", [])
                )
        events.sort(key=lambda event: cls._moment(event["start"]))
        answer: dict[str, Any] = {"events": events[:limit]}
        if errors:
            answer["errors"] = errors
        return answer

    @classmethod
    def calendar_event(
        cls, accounts: list[Account], calendar: str, event_id: str
    ) -> dict[str, Any]:
        """Reads one event with its description.

        Args:
            accounts (List[Account]): Connected accounts with fresh access tokens.
            calendar (str): The calendar id an earlier answer gave.
            event_id (str): The event id.

        Returns:
            Dict[str, Any]: The event's columns and `description`, or `error`.
        """
        account, calendar_id = cls._split(accounts, CALENDAR_SCOPE, calendar)
        if account is None:
            return {"error": "No connected account with Calendar access holds that calendar."}
        url = (
            f"{CALENDAR_API}/calendars/{urllib.parse.quote(calendar_id, safe='')}/events/"
            f"{urllib.parse.quote(event_id, safe='')}"
        )
        status, body = cls._get(url, account["access_token"])
        if status != HTTP_OK:
            return {"error": body.get("error", f"HTTP {status}")}
        return cls._event(account, calendar_id, body)
