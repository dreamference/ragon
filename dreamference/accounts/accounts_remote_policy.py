"""Authenticated primary-side remote session policy routes."""

from typing import TYPE_CHECKING, Final
from urllib.parse import parse_qs

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FeedbackStore
from dreamference.accounts.accounts_remote_io import is_admin
from dreamference.accounts.accounts_site_registry import SiteRegistry
from dreamference.accounts.accounts_update_switch import UpdateSwitch
from dreamference.node.node_pairing import NodePairing

if TYPE_CHECKING:
    from dreamference.accounts.accounts_oauth import AccountsOauth, Answer

FEEDBACK_PATH: Final[str] = "/ragon/v1/feedback"
UPDATE_PATH: Final[str] = "/ragon/v1/update-policy"
GET: Final[str] = "GET"
POST: Final[str] = "POST"
SITE_ROLE: Final[str] = "site_role"
OFFSET_DIGITS: Final[int] = 5
PAGE_SIZE: Final[int] = 8
PRIMARY: Final[str] = "primary"
SECONDARY: Final[str] = "secondary"


class AccountsRemotePolicy:
    """Resolves the session's account before reading feedback or changing node policy."""

    def __init__(self, oauth: "AccountsOauth") -> None:
        """Bind policy files to the primary account store."""
        self.oauth = oauth
        folder = oauth.store.path.parent
        self.feedback = FeedbackStore(folder)
        self.updates = UpdateSwitch(folder)
        self.sites = SiteRegistry(folder)

    def feedback_route(self, headers: dict[str, str], body: bytes) -> "Answer":
        """Accepts signed-in uploads and returns stored feedback only to human administrators."""
        found = self.oauth.caller(headers, allow_admin_key=True)
        if found is None:
            return self.oauth.unauthorized()
        user, _ = found
        try:
            if headers[":method"] == GET:
                entries = self.feedback.list(user)
                query = parse_qs(headers.get(":query", ""))
                offset = query.get("offset", ["0"])[0]
                if not offset.isascii() or not offset.isdecimal() or len(offset) > OFFSET_DIGITS:
                    return self.oauth.api_error(400, "invalid_offset", "Invalid page offset.")
                start = int(offset)
                end = start + PAGE_SIZE
                return (
                    200,
                    {"Cache-Control": "no-store"},
                    {
                        "entries": entries[start:end],
                        "next": end if end < len(entries) else None,
                    },
                )
            fields = self.oauth.parse_body(headers, body) or {}
            entry = self.feedback.submit(user["user_id"], user["username"], fields.get("text", ""))
        except AccountsError as error:
            return self.oauth.api_error(403, "feedback_refused", str(error))
        return 201, {}, {"id": entry}

    def update_route(self, headers: dict[str, str], body: bytes) -> "Answer":
        """Reads the daemon switch and accepts an explicit boolean from an admin to change it."""
        if headers[":method"] == POST:
            found = self.oauth.caller(headers, allow_admin_key=True)
            if found is None:
                return self.oauth.unauthorized()
            if not is_admin(found[0]):
                return self.oauth.api_error(403, "forbidden", "Administrator required.")
            enabled = (self.oauth.parse_body(headers, body) or {}).get("enabled")
            if not isinstance(enabled, bool):
                return self.oauth.api_error(400, "invalid_request", "Expected a boolean.")
            self.updates.set(found[0], enabled)
        return 200, {}, {"enabled": self.updates.serve_update(requested_by_node=True)}

    def register(self, headers: dict[str, str], fields: dict, node: str) -> "Answer":
        """Registers this primary or an authenticated account's secondary at its overlay peer."""
        found = self.oauth.caller(headers)
        if found is None:
            return self.oauth.unauthorized()
        user = found[0]
        if not is_admin(user):
            return self.oauth.api_error(403, "forbidden", "Administrator required.")
        try:
            role = fields[SITE_ROLE]
            if role == PRIMARY and node == self.oauth.signer.node_id:
                self.sites.set_primary(user["user_id"], node)
            elif role == SECONDARY:
                site = fields.get("site")
                if not isinstance(site, str) or not site or not NodePairing.is_overlay_name(site):
                    raise AccountsError("Expected an overlay peer name.")
                address = NodePairing._monitor_overlay_peers({site}).get(site)
                over_overlay = bool(address and address == headers.get("x-ragon-site-peer"))
                self.sites.join(user["user_id"], node, site, over_overlay)
            else:
                raise AccountsError("A primary can register only its own identity.")
        except AccountsError as error:
            return self.oauth.api_error(403, "registration_refused", str(error))
        return 200, {}, {"node_id": node, "site_role": role}
