"""An admin's `/users reset|promote|demote|remove`, over the accounts service (spec §5.6).

The rights are the Admin page's: a signed-in admin (never a key) who types the password again, the
account actions' own last-admin and credential checks, and no password handed to an admin for a
person whose reset can go to a chat of their own.
"""

from typing import TYPE_CHECKING, Any, Final

from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_step_up import CHANGE_TEXT
from dreamference.accounts.accounts_store import ROLE_ADMIN, ROLE_USER
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups
from dreamference.accounts.invites import AccountsInvites
from dreamference.accounts.lifecycle import AccountLifecycle

if TYPE_CHECKING:
    from dreamference.accounts.accounts_oauth import AccountsOauth, Answer

RESET: Final[str] = "reset"
PROMOTE: Final[str] = "promote"
DEMOTE: Final[str] = "demote"
REMOVE: Final[str] = "remove"
ACTIONS: Final[tuple[str, ...]] = (RESET, PROMOTE, DEMOTE, REMOVE)
# `POST /ragon/v1/users/named/<action>` with the name in the body. A name in the URL could be read as
# the caller's own `me`, and `.` or `..` as another route (tracker #3634).
NAMED_PATH: Final[str] = "/ragon/v1/users/named/"
HAS_CHAT: Final[str] = (
    "{name} has a bound chat, so no password is handed to you: run "
    "`ragon-admin node user reset {name}` on the node."
)
# The words the Admin page records and shows for the same reset.
RESET_NOTICE: Final[str] = "An admin reset your password."


class AccountsUserAdmin:
    """`POST /ragon/v1/users/named/reset|promote|demote|remove`: `{username, password}`."""

    def __init__(self, oauth: "AccountsOauth") -> None:
        """Binds to the service, whose sign-in checks and error shape the routes use."""
        self.oauth = oauth
        self.store = oauth.store

    def handle(self, method: str, route: str, headers: dict[str, str], body: bytes) -> "Answer":
        """Answers one request: the route, then the admin, then the action."""
        action = route[len(NAMED_PATH) :]
        if action not in ACTIONS:
            return self.oauth.api_error(404, "unknown_url", f"Unknown path {route}.")
        wrong = self.oauth.only(method, "POST")
        if wrong:
            return wrong
        fields = self.oauth.parse_body(headers, body) or {}
        admin, refused = self._admin(headers, fields)
        if refused or admin is None:
            return refused or self.oauth.unauthorized()
        name = fields.get("username")
        if not isinstance(name, str) or not name:
            return self.oauth.api_error(400, "invalid_request", "username is required.")
        return self._answer(action, name, admin)

    def _answer(self, action: str, name: str, admin: str) -> "Answer":
        """Does `action` to the account under exactly `name`, for a proven admin."""
        user = self._person(name)
        if user is None:
            return self.oauth.api_error(404, "user_not_found", "No such user.")
        try:
            return 200, {}, self._run(action, user, admin)
        except AccountsError as error:
            return self.oauth.api_error(409, "refused", str(error))

    def _admin(
        self, headers: dict[str, str], fields: dict[str, Any]
    ) -> "tuple[str | None, Answer | None]":
        """The admin's name, or the refusal: a session, never a key, and the password again."""
        found = self.oauth.caller(headers)
        if found is None:
            return None, self.oauth.unauthorized()
        admin, sid = found
        if sid is None or admin["service"] or admin["role"] != ROLE_ADMIN:
            return None, self.oauth.api_error(
                403, "forbidden", "An active admin session is required."
            )
        typed = fields.get("password")
        if not isinstance(typed, str) or not typed:
            return None, self.oauth.api_error(400, "password_required", "Type your password again.")
        refused = self.oauth.step_up_refused(admin["username"], typed)
        if refused is None and admin["must_change"]:
            refused = self.oauth.api_error(403, "password_change_required", CHANGE_TEXT)
        return admin["username"], refused

    def _person(self, name: str) -> dict[str, Any] | None:
        """The account under exactly this name, or None (a node's service account included)."""
        try:
            user = self.store.user_by_name(name)
        except AccountsError:
            return None
        if user.get("service") or user.get("username") != name:
            return None
        return user

    def _run(self, action: str, user: dict[str, Any], admin: str) -> dict[str, Any]:
        """Does `action` to `user`; an AccountsError says why not."""
        name = user["username"]
        if action == RESET:
            return self._reset(user, admin)
        if action == REMOVE:
            out = AccountLifecycle(self.store).remove(name, admin)
            groups = self.store.path.with_name(GROUPS_FILE)
            kept = AccountsGroups(groups).forget_removed(name) if groups.exists() else ""
            return {"message": out["message"] + kept}
        role = ROLE_ADMIN if action == PROMOTE else ROLE_USER
        self.store.set_role(name, role)
        self.store.audit(f"role:{user['role']}->{role}:by={admin}", name, "admin", "ok")
        return {"username": name, "role": role, "message": f"{name} is now {role}."}

    def _reset(self, user: dict[str, Any], admin: str) -> dict[str, Any]:
        name = user["username"]
        if AccountsBindings(self.store).list(user["user_id"]):
            raise AccountsError(HAS_CHAT.format(name=name))
        one_time = self.store.reset_password(name)
        self.store.revoke_sessions(user["user_id"])
        AccountsInvites(self.store).add_notice(user["user_id"], RESET_NOTICE)
        self.store.audit(f"reset:by={admin}", name, "admin", "ok")
        said = (
            f"One-time password for {name} (shown once): {one_time}  "
            "The next sign-in must set a new password."
        )
        return {"username": name, "one_time_password": one_time, "message": said}
