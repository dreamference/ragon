"""The one request that writes to Google Drive: uploading a file the user approved (DESK_WORK §8.1a).

It is apart from `google_workspace_reader.py`, which has no way to write. Staged into the Google
service's container beside the service and that reader, so it imports nothing else but the standard
library. Behind `[features] desk_work`: the service refuses the call before it gets here.
"""

import hashlib
import json
import urllib.error
import urllib.request
from http.client import HTTPException, HTTPResponse
from typing import Any, Final

try:
    from dreamference.chat.google_workspace_reader import DRIVE_SCOPE, GoogleWorkspaceReader
except ImportError:  # pragma: no cover - the container's layout
    from google_workspace_reader import DRIVE_SCOPE, GoogleWorkspaceReader  # type: ignore

DRIVE_UPLOAD_API: Final[str] = "https://www.googleapis.com/upload/drive/v3"
# A file may be 50 MiB: more time than the reader's requests get.
UPLOAD_TIMEOUT_SECONDS: Final[int] = 120


class GoogleDriveUpload:
    """Uploads one new file, and reads Google's acknowledgement of a send."""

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
    def upload(
        cls, accounts: list[dict[str, Any]], name: str, mime: str, data: bytes
    ) -> dict[str, Any]:
        """Uploads one new file to the root of My Drive of the first account holding Drive access.

        A new file only: nothing is replaced or deleted. The caller (the launcher's MCP server)
        has already had the user's approval for this one upload.

        Args:
            accounts (List[Dict[str, Any]]): Connected accounts with fresh access tokens.
            name (str): The file name in Drive.
            mime (str): The content type.
            data (bytes): The file's bytes.

        Returns:
            Dict[str, Any]: `id`, `name` and `account`, or `error`.
        """
        holders = GoogleWorkspaceReader.holding(accounts, DRIVE_SCOPE)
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
            with GoogleWorkspaceReader.opener(request, timeout=UPLOAD_TIMEOUT_SECONDS) as response:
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
