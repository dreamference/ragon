"""The primary accounts service's first SCIM Users operations."""

import hmac
import json
import re
import sqlite3
from typing import Any, Final, TypeGuard
from urllib.parse import SplitResult, parse_qs

from dreamference.accounts.accounts_enterprise_store import SLOT_ACTIVE, AccountsEnterpriseStore
from dreamference.accounts.accounts_scim_store import AccountsScimStore

ROOT: Final = "/scim/v2"
USERS: Final = ROOT + "/Users"
USER_SCHEMA: Final = "urn:ietf:params:scim:schemas:core:2.0:User"
LIST_SCHEMA: Final = "urn:ietf:params:scim:api:messages:2.0:ListResponse"
ERROR_SCHEMA: Final = "urn:ietf:params:scim:api:messages:2.0:Error"
MEDIA_TYPE: Final = "application/scim+json"
CONNECTION_STATE: Final = "scim_connection"
MAX_RESULTS: Final = 200
DEFAULT_RESULTS: Final = 100
RESOURCE_ID: Final = re.compile(r"[a-f0-9]{32}")
TOKEN_DIGEST: Final = re.compile(r"[a-f0-9]{64}")
FILTER_TERM: Final = re.compile(
    r'\s*(userName|externalId|id)\s+eq\s+("(?:[^"\\]|\\.)*")\s*', re.IGNORECASE
)
FILTER_AND: Final = re.compile(r"and\s+", re.IGNORECASE)
GET: Final = "GET"
POST: Final = "POST"
PUT: Final = "PUT"
BEARER: Final = "bearer"
NUL: Final = "\0"
MAX_FILTER_TERMS: Final = 16
WRITE_METHODS: Final = frozenset({POST, PUT})

ScimAnswer = tuple[int, dict[str, str], dict[str, Any]]


class AccountsScim:
    """Serves records for the configured connection on the primary's loopback dispatcher."""

    def __init__(self, enterprise: AccountsEnterpriseStore) -> None:
        """Binds SCIM to the primary's provider state and SQLite connection."""
        self.enterprise = enterprise
        self.store = AccountsScimStore(enterprise.accounts)

    def connection(self) -> tuple[str, str, str] | None:
        """Reads the connection for the active provider revision, if configured."""
        configured = self.enterprise.state(CONNECTION_STATE)
        if not configured:
            return None
        try:
            connection = json.loads(configured)
        except ValueError:
            return None
        provider = self.enterprise.config(SLOT_ACTIVE)
        if not isinstance(connection, dict) or not provider:
            return None
        if connection.get("provider_revision") != provider["revision"]:
            return None
        identifier = connection.get("id")
        digest = connection.get("token_digest")
        origin = provider.get("web_origin")
        if not (
            isinstance(identifier, str)
            and identifier
            and isinstance(digest, str)
            and TOKEN_DIGEST.fullmatch(digest)
            and isinstance(origin, str)
            and origin.startswith("https://")
        ):
            return None
        return f"{provider['revision']}:{identifier}", digest, origin.rstrip("/")

    def handle(
        self, method: str, target: SplitResult, authorization: str, body: bytes
    ) -> ScimAnswer:
        """Checks the dedicated bearer and dispatches within the same database transaction."""
        try:
            with self.store.db:
                begin = "BEGIN IMMEDIATE" if method in WRITE_METHODS else "BEGIN"
                self.store.db.execute(begin)
                connection = self.connection()
                if connection is None:
                    return self.error(404, "Resource not found.")
                identifier, digest, origin = connection
                scheme, _, token = authorization.partition(" ")
                if scheme.lower() != BEARER or not hmac.compare_digest(
                    self.enterprise.digest(token), digest
                ):
                    status, headers, error = self.error(401, "Unauthorized.")
                    headers["WWW-Authenticate"] = "Bearer"
                    return status, headers, error
                return self.dispatch(method, target, body, identifier, origin)
        except sqlite3.IntegrityError as error:
            if error.sqlite_errorcode not in (
                sqlite3.SQLITE_CONSTRAINT_UNIQUE,
                sqlite3.SQLITE_CONSTRAINT_PRIMARYKEY,
            ):
                raise
            return self.error(409, "A user with that identifier or name exists.", "uniqueness")

    def dispatch(
        self, method: str, target: SplitResult, body: bytes, connection: str, origin: str
    ) -> ScimAnswer:
        """Routes an authorized request to the collection or a member resource."""
        path = target.path.rstrip("/")
        if path == USERS:
            if method == GET:
                return self.list_users(connection, origin, target.query)
            if method == POST:
                return self.write_user(connection, origin, body)
            return self.error(405, "Method not allowed.")
        if path.startswith(USERS + "/"):
            return self.user_request(
                method, path.removeprefix(USERS + "/"), body, connection, origin
            )
        return self.error(404, "Resource not found.")

    def user_request(
        self, method: str, user_id: str, body: bytes, connection: str, origin: str
    ) -> ScimAnswer:
        """Reads or renames a resource identified by its immutable SCIM ID."""
        user = self.store.user(connection, user_id) if RESOURCE_ID.fullmatch(user_id) else None
        if user is None:
            return self.error(404, "Resource not found.")
        if method == GET:
            return self.answer(200, self.resource(user, origin))
        if method == PUT:
            return self.write_user(connection, origin, body, user)
        return self.error(405, "Method not allowed.")

    def write_user(  # noqa: PLR0911 - each validation has its own SCIM error
        self, connection: str, origin: str, body: bytes, user: sqlite3.Row | None = None
    ) -> ScimAnswer:
        """Validates the complete request before creating or replacing a resource."""
        try:
            data = json.loads(body)
        except (ValueError, RecursionError):
            return self.error(400, "Expected a JSON user resource.", "invalidSyntax")
        if not isinstance(data, dict):
            return self.error(400, "Expected a JSON user resource.", "invalidSyntax")
        fields: dict[str, object] = {key.lower(): value for key, value in data.items()}
        username = fields.get("username")
        external_id = fields.get("externalid", user["external_id"] if user is not None else None)
        display_name = fields.get("displayname", user["display_name"] if user is not None else None)
        if not self.valid_text(username) or not self.valid_text(external_id):
            return self.error(
                400, "userName and externalId must be nonempty strings.", "invalidValue"
            )
        if display_name is not None and not self.valid_text(display_name):
            return self.error(400, "displayName must be a nonempty string.", "invalidValue")
        if fields.get("active", True) is not True:
            return self.error(400, "Switching off users is unavailable.", "invalidValue")
        if user is not None:
            if external_id != user["external_id"]:
                return self.error(400, "externalId cannot be changed.", "mutability")
            saved = self.store.rename(user, username, display_name)
            return self.answer(200, self.resource(saved, origin))
        saved = self.store.create(connection, external_id, username, display_name)
        resource = self.resource(saved, origin)
        status, headers, document = self.answer(201, resource)
        headers["Location"] = resource["meta"]["location"]
        return status, headers, document

    def list_users(self, connection: str, origin: str, query: str) -> ScimAnswer:
        """Returns a filtered page with a count from the same SQLite snapshot."""
        parameters = parse_qs(query, keep_blank_values=True)
        filters = self.filters(parameters.get("filter", [None])[0])
        if filters is None or len(parameters.get("filter", [])) > 1:
            return self.error(400, "Unsupported user filter.", "invalidFilter")
        try:
            start = max(1, int(parameters.get("startIndex", ["1"])[0]))
            count = max(
                0, min(MAX_RESULTS, int(parameters.get("count", [str(DEFAULT_RESULTS)])[0]))
            )
        except ValueError:
            return self.error(400, "Expected integer paging parameters.", "invalidValue")
        total, users = self.store.users(connection, filters, start, count)
        return self.answer(
            200,
            {
                "schemas": [LIST_SCHEMA],
                "totalResults": total,
                "startIndex": start,
                "itemsPerPage": len(users),
                "Resources": [self.resource(row, origin) for row in users],
            },
        )

    @staticmethod
    def filters(expression: str | None) -> list[tuple[str, str]] | None:
        """Reads supported equality terms joined by AND, or rejects the full filter."""
        terms: list[tuple[str, str]] = []
        if expression is None:
            return terms
        offset = 0
        while match := FILTER_TERM.match(expression, offset):
            name, literal = match.groups()
            try:
                value = json.loads(literal)
                value.encode("utf-8")
            except ValueError:
                return None
            terms.append((name.lower(), value))
            if match.end() == len(expression):
                return terms
            conjunction = FILTER_AND.match(expression, match.end())
            if conjunction is None or len(terms) >= MAX_FILTER_TERMS:
                break
            offset = conjunction.end()
        return None

    @staticmethod
    def valid_text(value: object) -> TypeGuard[str]:
        """Accepts nonempty text that SQLite can store."""
        if not isinstance(value, str) or not value.strip() or NUL in value:
            return False
        try:
            value.encode("utf-8")
        except UnicodeError:
            return False
        return True

    @staticmethod
    def resource(user: sqlite3.Row, origin: str) -> dict[str, Any]:
        """Builds the response from stored fields only."""
        resource = {
            "schemas": [USER_SCHEMA],
            "id": user["id"],
            "externalId": user["external_id"],
            "userName": user["user_name"],
            "active": True,
            "meta": {"resourceType": "User", "location": f"{origin}{USERS}/{user['id']}"},
        }
        if user["display_name"] is not None:
            resource["displayName"] = user["display_name"]
        return resource

    @staticmethod
    def answer(status: int, body: dict[str, Any]) -> ScimAnswer:
        """Produces a SCIM JSON response."""
        return status, {"Content-Type": MEDIA_TYPE}, body

    @classmethod
    def error(cls, status: int, detail: str, kind: str = "") -> ScimAnswer:
        """Produces a SCIM error envelope."""
        body: dict[str, Any] = {"schemas": [ERROR_SCHEMA], "status": str(status), "detail": detail}
        if kind:
            body["scimType"] = kind
        return cls.answer(status, body)
