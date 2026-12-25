# ruff: noqa: PLR2004 - HTTP methods, statuses and path parts are the protocol's literals
"""The relay's host side on the primary: enrolment, refresh, pairing and paired clients.

specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4 (row RS3), rel11-r-control plan row 3. A Codex host
linked with `codex remote-control start` (Ragon's build, or an unmodified one through
`ragon relay-forward`) calls these routes exactly as it calls the vendor's: the paths, bodies and
answers are those of Codex's `app-server-transport/src/transport/remote_control/` (`protocol.rs`,
`server_api.rs`, `enroll.rs`, `clients.rs`). The WSS `/server` link is the next row; nothing in the
gate imports this module yet (the wiring is a later row), so a node's behaviour is unchanged.

Stdlib only; it is staged beside the gate's service like `model_gate_router.py`.

The rules (each one fails closed):

- Enrol, refresh and the client routes take the account's bearer. The host is recorded under the
  account's stable id (`sub` from the accounts service's userinfo), never under anything the host
  sends (the body, `chatgpt-account-id`). An API key is refused, as the vendor refuses one.
- Pair and pair/status take the host's remote control token. Only its SHA-256 is kept; it expires.
- A host or environment that is not the caller's answers exactly as an unknown one (404
  `Remote app server not found`): Codex enrols again on that answer, and no account learns what
  another linked. Two accounts enrolling the same installation get two separate hosts.
- A pairing code is claimed once, only by the host's own account (ruling S23: only the account
  that owns a host drives it); failed claims per account are bounded.
- Hosts, codes, clients, bodies and texts are bounded. The registry lives in memory (the gate's
  state folder is read-only in its container): after a gate restart a host's refresh answers 404
  and Codex enrols again.
"""

import hashlib
import hmac
import json
import math
import secrets
import time
import urllib.parse
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from typing import Any, Final

PREFIX: Final[str] = "/backend-api/wham/remote/control/"
DESKTOP_PREFIX: Final[str] = "/backend-api/desktop/wham/remote/control/"
CLAIM_PATH: Final[str] = "/ragon/v1/control/pair/claim"
KEY_PREFIX: Final[str] = "sk-ragon-"
INSTALLATION_HEADER: Final[bytes] = b"x-codex-installation-id"
TOKEN_TTL_S: Final[float] = 3600.0
PAIRING_TTL_S: Final[float] = 600.0
CLAIM_WINDOW_S: Final[float] = 600.0
MAX_CLAIM_FAILURES: Final[int] = 20
HOST_IDLE_S: Final[float] = 30 * 86400.0
IDENTITY_TTL_S: Final[float] = 60.0
MAX_IDENTITIES: Final[int] = 1024
MAX_BODY: Final[int] = 16384
MAX_TEXT: Final[int] = 256
MAX_SHORT_TEXT: Final[int] = 64
MAX_HOSTS: Final[int] = 4096
MAX_HOSTS_PER_ACCOUNT: Final[int] = 16
MAX_CODES_PER_HOST: Final[int] = 4
MAX_CLIENTS_PER_ENVIRONMENT: Final[int] = 64
DEFAULT_LIMIT: Final[int] = 50
MAX_LIMIT: Final[int] = 100
MANUAL_ALPHABET: Final[str] = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
MANUAL_HALF: Final[int] = 4
NOT_FOUND: Final[str] = "Remote app server not found"
DEVICE_ONLY: Final[str] = (
    "This desktop pairs with a device, not with the account. Enter the code on the device; "
    "it is still valid."
)
CLIENT_FIELDS: Final[tuple[str, ...]] = (
    "display_name",
    "device_type",
    "platform",
    "os_version",
    "device_model",
    "app_version",
)

Answer = tuple[int, dict[str, Any]]
Fetch = Callable[[str, str], Awaitable[tuple[int, Any]]]


@dataclass(frozen=True)
class RelayAccount:
    """The account behind a bearer: its stable id and a display name."""

    sub: str
    name: str

    @classmethod
    def from_userinfo(cls, fetch: Fetch) -> "Callable[[str], Awaitable[RelayAccount | None]]":
        """An `identify` over the accounts service's `/oauth/userinfo`, cached 60 s per bearer.

        Args:
            fetch: `ModelGateAuth.fetch`-compatible: `(target, bearer) -> (status, JSON body)`,
                raising OSError when the service is down.

        Returns:
            Callable[[str], Awaitable[RelayAccount | None]]: The account, or None when the bearer
            is invalid or the answer carries no `sub` (never the name instead).
        """
        cache: dict[str, tuple[float, RelayAccount | None]] = {}

        async def identify(bearer: str) -> RelayAccount | None:
            digest = hashlib.sha256(bearer.encode("utf-8", "replace")).hexdigest()
            now = time.monotonic()
            hit = cache.get(digest)
            if hit is not None and now - hit[0] < IDENTITY_TTL_S:
                return hit[1]
            status, body = await fetch("/oauth/userinfo", bearer)
            account: RelayAccount | None = None
            if status == 200 and isinstance(body, dict):
                sub = body.get("sub")
                if isinstance(sub, str) and sub.strip() and len(sub) <= MAX_TEXT:
                    name = body.get("preferred_username") or body.get("email") or sub
                    account = cls(sub, str(name)[:MAX_TEXT])
            elif status != 401:
                raise OSError(f"accounts service answered {status}")
            if len(cache) >= MAX_IDENTITIES:
                cache.pop(next(iter(cache)))
            cache[digest] = (now, account)
            return account

        return identify


Identify = Callable[[str], Awaitable[RelayAccount | None]]


@dataclass
class RelayHost:
    """One enrolled host."""

    server_id: str
    environment_id: str
    owner: str
    owner_name: str
    installation_id: str
    name: str
    os: str
    arch: str
    version: str
    token_digest: bytes = b""
    expires_at: float = 0.0
    last_seen: float = 0.0
    device_kind: str | None = None
    connected: bool = False
    paired_only: bool = False


@dataclass
class PairingCode:
    """One pairing code a host asked for (both forms point at the same record)."""

    server_id: str
    expires_at: float
    keys: list[bytes] = field(default_factory=list)
    claimed: bool = False


@dataclass
class PairedClient:
    """One controller paired with an environment."""

    client_id: str
    paired_at: float
    info: dict[str, str | None]
    last_seen: float = 0.0
    token_digest: bytes = field(default=b"", repr=False)


class RelayError(Exception):
    """An answer other than success: its status and `detail`."""

    def __init__(self, status: int, detail: str, code: str | None = None) -> None:
        """Records the status, the detail text and, for the registry, a machine-readable code."""
        super().__init__(detail)
        self.status = status
        self.detail = detail
        self.code = code


class RelayHosts:
    """The registry of linked hosts and the host-side routes."""

    def __init__(self, identify: Identify, *, now: Callable[[], float] = time.time) -> None:
        """Keeps the account lookup and the clock (the tests pass their own).

        Args:
            identify: `(bearer) -> RelayAccount | None`; raises OSError when it cannot tell.
            now: The wall clock in seconds.
        """
        self.identify = identify
        self.now = now
        self.hosts: dict[str, RelayHost] = {}
        self.tokens: dict[bytes, str] = {}
        self.installations: dict[tuple[str, str, bool], str] = {}
        self.environments: dict[str, tuple[str, str]] = {}
        self.clients: dict[str, dict[str, PairedClient]] = {}
        self.codes: dict[bytes, PairingCode] = {}
        self.failures: dict[str, list[float]] = {}
        self.revoke_listeners: list[Callable[[str, str], None]] = []
        self.gone_listeners: list[Callable[[str], None]] = []

    # -- what rows 4 and 5 use ------------------------------------------------------------------

    @classmethod
    def serves(cls, method: str, path: str) -> bool:
        """True for a path this module answers (the gate routes it here)."""
        return path.startswith((PREFIX, DESKTOP_PREFIX)) or (
            method == "POST" and path == CLAIM_PATH
        )

    @classmethod
    def digest(cls, secret: str) -> bytes:
        """The SHA-256 of a token or code."""
        return hashlib.sha256(secret.encode("utf-8", "replace")).digest()

    def host_for_token(self, token: str, server_id: str, installation_id: str) -> RelayHost | None:
        """The host a WSS handshake names, if the token is its live one; else None."""
        host = self.hosts.get(server_id)
        if host is None or host.expires_at <= self.now():
            return None
        if not hmac.compare_digest(self.digest(token), host.token_digest):
            return None
        if not hmac.compare_digest(installation_id.encode(), host.installation_id.encode()):
            return None
        return host

    def linked_host(self, owner: str) -> RelayHost | None:
        """The account's most recently seen connected host (the first placement choice)."""
        live = [
            h for h in self.hosts.values() if h.owner == owner and h.connected and not h.paired_only
        ]
        return max(live, key=lambda host: host.last_seen) if live else None

    def paired_desktop(self, owner: str, credential: str) -> tuple[RelayHost, str] | None:
        """Find the signed-in device's live paired host using its claim-time credential."""
        client_id, sep, token = credential.partition(".")
        if not sep or len(client_id) != 28 or len(token) != 43:
            return None
        digest = self.digest(token)
        for host in self.hosts.values():
            if host.owner == owner and host.connected and host.paired_only:
                client = self.clients.get(host.environment_id, {}).get(client_id)
                if client is not None and hmac.compare_digest(client.token_digest, digest):
                    client.last_seen = self.now()
                    return host, client_id
        return None

    def owner_of(self, server_id: str) -> str | None:
        """The stable id of the account that owns a host."""
        host = self.hosts.get(server_id)
        return host.owner if host is not None else None

    def client_allowed(self, environment_id: str, client_id: str) -> bool:
        """True while a client stays paired (a revoked one is gone)."""
        return client_id in self.clients.get(environment_id, {})

    def touch(self, server_id: str, *, connected: bool, device_kind: str | None = None) -> None:
        """Records a host's link state and when it was last seen."""
        host = self.hosts.get(server_id)
        if host is None:
            return
        host.connected = connected
        host.last_seen = self.now()
        if host.paired_only and not connected:
            for code in list(self.codes.values()):
                if code.server_id == server_id:
                    self.forget_code(code)
        if device_kind is not None:
            host.device_kind = device_kind[:MAX_SHORT_TEXT]

    # -- the routes -----------------------------------------------------------------------------

    async def handle(
        self, method: str, target: str, headers: list[tuple[bytes, bytes]], body: bytes
    ) -> Answer:
        """Answers one request on a path `serves` accepted.

        Args:
            method: The HTTP method.
            target: The request target (path and query).
            headers: The parsed headers, names lowercased.
            body: The request body.

        Returns:
            Answer: The status and the JSON body.
        """
        try:
            return await self.route(method, target, headers, body)
        except RelayError as error:
            return error.status, {"detail": error.detail}

    async def route(
        self, method: str, target: str, headers: list[tuple[bytes, bytes]], body: bytes
    ) -> Answer:
        """Dispatches one request; raises RelayError for any refusal."""
        self.sweep()
        parts = urllib.parse.urlsplit(target)
        if method == "POST" and parts.path == CLAIM_PATH:
            account = await self.account(headers)
            return 200, self.claim(account, self.json(body))
        paired_only = parts.path.startswith(DESKTOP_PREFIX)
        prefix = DESKTOP_PREFIX if paired_only else PREFIX
        if not parts.path.startswith(prefix):
            raise RelayError(404, "Not Found")
        segments = [urllib.parse.unquote(s) for s in parts.path[len(prefix) :].split("/")]
        if segments[0] == "server":
            return await self.server_route(method, segments[1:], headers, body, paired_only)
        if segments[0] == "environments" and len(segments) in {3, 4} and segments[2] == "clients":
            account = await self.account(headers)
            if len(segments) == 3 and method == "GET":
                query = urllib.parse.parse_qs(parts.query)
                return 200, self.list_clients(account, segments[1], query)
            if len(segments) == 4 and method == "DELETE":
                self.revoke(account, segments[1], segments[3])
                return 200, {}
            raise RelayError(405, "Method Not Allowed")
        raise RelayError(404, "Not Found")

    async def server_route(
        self,
        method: str,
        rest: list[str],
        headers: list[tuple[bytes, bytes]],
        body: bytes,
        paired_only: bool,
    ) -> Answer:
        """The `server/...` routes (the WSS upgrade on `server` itself is the next row)."""
        if method != "POST":
            raise RelayError(405, "Method Not Allowed")
        if rest in (["enroll"], ["refresh"]):
            account = await self.account(headers)
            installation = self.header(headers, INSTALLATION_HEADER)
            data = self.json(body)
            if rest == ["enroll"]:
                return 200, self.enroll(account, installation, data, paired_only=paired_only)
            return 200, self.refresh(account, installation, data, paired_only=paired_only)
        if rest in (["pair"], ["pair", "status"]):
            host = self.host_by_token(headers)
            if host.paired_only != paired_only:
                raise RelayError(404, NOT_FOUND)
            data = self.json(body)
            if rest == ["pair"]:
                return 200, self.pair(host, data)
            return 200, self.pair_status(host, data)
        raise RelayError(404, "Not Found")

    # -- the requests ---------------------------------------------------------------------------

    def enroll(
        self,
        account: RelayAccount,
        installation: str,
        data: dict[str, Any],
        *,
        paired_only: bool = False,
    ) -> dict[str, Any]:
        """Records a host under the caller's account and issues its first token."""
        body_installation = self.text(data, "installation_id", MAX_TEXT)
        if not installation or installation != body_installation:
            raise RelayError(400, "installation_id does not match x-codex-installation-id")
        key = (account.sub, installation, paired_only)
        old = self.installations.get(key)
        if old is None:
            owned = sum(1 for host in self.hosts.values() if host.owner == account.sub)
            if owned >= MAX_HOSTS_PER_ACCOUNT or len(self.hosts) >= MAX_HOSTS:
                raise RelayError(409, "Too many linked hosts")
        environment_id = self.hosts[old].environment_id if old else self.new_id("env_")
        if old is not None:
            self.drop_host(old, keep_environment=True)
        host = RelayHost(
            server_id=self.new_id("srv_"),
            environment_id=environment_id,
            owner=account.sub,
            owner_name=account.name,
            installation_id=installation,
            name=self.text(data, "name", MAX_TEXT),
            os=self.text(data, "os", MAX_SHORT_TEXT),
            arch=self.text(data, "arch", MAX_SHORT_TEXT),
            version=self.text(data, "app_server_version", MAX_SHORT_TEXT),
            paired_only=paired_only,
            last_seen=self.now(),
        )
        self.hosts[host.server_id] = host
        self.installations[key] = host.server_id
        self.environments[environment_id] = (account.sub, installation)
        self.clients.setdefault(environment_id, {})
        return self.issue(host)

    def refresh(
        self,
        account: RelayAccount,
        installation: str,
        data: dict[str, Any],
        *,
        paired_only: bool = False,
    ) -> dict[str, Any]:
        """Issues a new token to a host the caller owns; 404 otherwise (Codex enrols again)."""
        host = self.hosts.get(self.text(data, "server_id", MAX_TEXT))
        body_installation = self.text(data, "installation_id", MAX_TEXT)
        if (
            host is None
            or host.owner != account.sub
            or host.paired_only != paired_only
            or host.installation_id != body_installation
            or installation != body_installation
        ):
            raise RelayError(404, NOT_FOUND)
        host.last_seen = self.now()
        return self.issue(host)

    def pair(self, host: RelayHost, data: dict[str, Any]) -> dict[str, Any]:
        """Issues a pairing code (and a manual one when asked) for the host."""
        if host.paired_only and not host.connected:
            raise RelayError(404, NOT_FOUND)
        manual = data.get("manual_code") is True
        mine = [code for code in self.codes.values() if code.server_id == host.server_id]
        unique = list({id(code): code for code in mine}.values())
        while len(unique) >= MAX_CODES_PER_HOST:
            oldest = min(unique, key=lambda code: code.expires_at)
            self.forget_code(oldest)
            unique.remove(oldest)
        record = PairingCode(server_id=host.server_id, expires_at=self.now() + PAIRING_TTL_S)
        pairing_code = secrets.token_urlsafe(24)
        record.keys.append(self.code_key("pairing", pairing_code))
        manual_code: str | None = None
        if manual:
            letters = "".join(secrets.choice(MANUAL_ALPHABET) for _ in range(2 * MANUAL_HALF))
            manual_code = f"{letters[:MANUAL_HALF]}-{letters[MANUAL_HALF:]}"
            record.keys.append(self.code_key("manual", manual_code))
        for key in record.keys:
            self.codes[key] = record
        return {
            "pairing_code": pairing_code,
            "manual_pairing_code": manual_code,
            "server_id": host.server_id,
            "environment_id": host.environment_id,
            "expires_at": self.rfc3339(record.expires_at),
        }

    def pair_status(self, host: RelayHost, data: dict[str, Any]) -> dict[str, Any]:
        """Whether a code of this host was claimed; 404 for a code it does not have."""
        record = self.find_code(data)
        if record is None or record.server_id != host.server_id:
            raise RelayError(404, "Pairing code not found")
        return {"claimed": record.claimed}

    def claim(
        self, account: RelayAccount, data: dict[str, Any], *, for_account: bool = False
    ) -> dict[str, Any]:
        """A controller of the host's own account claims a code and becomes a paired client.

        `for_account` is a claim by the account itself, which keeps no device credential: a
        paired-only desktop refuses it before anything changes, so its code still pairs a device.
        """
        recent = [t for t in self.failures.get(account.sub, []) if t > self.now() - CLAIM_WINDOW_S]
        if len(recent) >= MAX_CLAIM_FAILURES:
            raise RelayError(429, "Too many pairing attempts")
        record = self.find_code(data)
        host = self.hosts.get(record.server_id) if record is not None else None
        if record is None or record.claimed or host is None or host.owner != account.sub:
            self.failures[account.sub] = [*recent, self.now()]
            raise RelayError(404, "Pairing code not found")
        if for_account and host.paired_only:
            raise RelayError(409, DEVICE_ONLY)
        paired = self.clients.setdefault(host.environment_id, {})
        if len(paired) >= MAX_CLIENTS_PER_ENVIRONMENT:
            raise RelayError(409, "Too many paired clients")
        info: dict[str, str | None] = {}
        for name in CLIENT_FIELDS:
            value = data.get(name)
            info[name] = value[:MAX_TEXT] if isinstance(value, str) else None
        client = PairedClient(self.new_id("cli_"), self.now(), info, self.now())
        result = {
            "client_id": client.client_id,
            "server_id": host.server_id,
            "environment_id": host.environment_id,
        }
        if host.paired_only:
            token = secrets.token_urlsafe(32)
            client.token_digest = self.digest(token)
            result["client_token"] = f"{client.client_id}.{token}"
        paired[client.client_id] = client
        record.claimed = True
        return result

    def list_clients(
        self, account: RelayAccount, environment_id: str, query: dict[str, list[str]]
    ) -> dict[str, Any]:
        """One page of an environment's paired clients, in pairing order."""
        paired = self.owned_clients(account, environment_id)
        order = (query.get("order") or ["asc"])[0]
        if order not in {"asc", "desc"}:
            raise RelayError(400, "order must be asc or desc")
        limit_text = (query.get("limit") or [str(DEFAULT_LIMIT)])[0]
        if not limit_text.isdigit() or not 1 <= int(limit_text) <= MAX_LIMIT:
            raise RelayError(400, f"limit must be 1 to {MAX_LIMIT}")
        ordered = sorted(paired.values(), key=lambda c: (c.paired_at, c.client_id))
        if order == "desc":
            ordered.reverse()
        start = 0
        cursors = query.get("cursor")
        if cursors:
            after = self.cursor_key(cursors[0])
            if order == "asc":
                start = sum(1 for c in ordered if (c.paired_at, c.client_id) <= after)
            else:
                start = sum(1 for c in ordered if (c.paired_at, c.client_id) >= after)
        page = ordered[start : start + int(limit_text)]
        more = start + len(page) < len(ordered)
        items = [
            {"client_id": c.client_id, **c.info, "last_seen_at": self.rfc3339(c.last_seen)}
            for c in page
        ]
        last = page[-1] if more and page else None
        return {"items": items, "cursor": f"{last.paired_at!r}|{last.client_id}" if last else None}

    @classmethod
    def cursor_key(cls, cursor: str) -> tuple[float, str]:
        """The position a cursor names (a revoked client's cursor still works)."""
        stamp, _, client_id = cursor.partition("|")
        try:
            moment = float(stamp)
        except ValueError as error:
            raise RelayError(400, "invalid cursor") from error
        if not math.isfinite(moment):
            raise RelayError(400, "invalid cursor")
        return moment, client_id

    def revoke(self, account: RelayAccount, environment_id: str, client_id: str) -> None:
        """Removes a paired client and tells the listeners (its links close)."""
        paired = self.owned_clients(account, environment_id)
        if paired.pop(client_id, None) is None:
            raise RelayError(404, "Client not found")
        for listener in self.revoke_listeners:
            listener(environment_id, client_id)

    # -- helpers --------------------------------------------------------------------------------

    async def account(self, headers: list[tuple[bytes, bytes]]) -> RelayAccount:
        """The caller's account from its bearer; API keys and unknown bearers are refused."""
        bearer = self.bearer(headers)
        if bearer is None or bearer.startswith(KEY_PREFIX):
            raise RelayError(401, "Sign in with an account; API keys cannot link hosts")
        try:
            account = await self.identify(bearer)
        except OSError as error:
            raise RelayError(503, "The accounts service is unreachable") from error
        if account is None:
            raise RelayError(401, "Unauthorized")
        return account

    def host_by_token(self, headers: list[tuple[bytes, bytes]]) -> RelayHost:
        """The host whose live remote control token is the bearer."""
        bearer = self.bearer(headers)
        server_id = self.tokens.get(self.digest(bearer)) if bearer else None
        host = self.hosts.get(server_id) if server_id else None
        if host is None or host.expires_at <= self.now():
            raise RelayError(401, "Unauthorized")
        return host

    def owned_clients(self, account: RelayAccount, environment_id: str) -> dict[str, PairedClient]:
        """An environment's clients if the caller owns it; 404 as unknown otherwise."""
        owner = self.environments.get(environment_id)
        if owner is None or owner[0] != account.sub:
            raise RelayError(404, NOT_FOUND)
        return self.clients.setdefault(environment_id, {})

    def issue(self, host: RelayHost) -> dict[str, Any]:
        """A fresh token for the host (the old one stops working)."""
        self.tokens.pop(host.token_digest, None)
        token = secrets.token_urlsafe(32)
        host.token_digest = self.digest(token)
        host.expires_at = self.now() + TOKEN_TTL_S
        self.tokens[host.token_digest] = host.server_id
        return {
            "server_id": host.server_id,
            "environment_id": host.environment_id,
            "remote_control_token": token,
            "expires_at": self.rfc3339(host.expires_at),
        }

    def drop_host(self, server_id: str, *, keep_environment: bool = False) -> None:
        """Forgets a host, its token and its codes (and its environment), telling the listeners."""
        host = self.hosts.pop(server_id, None)
        if host is None:
            return
        if not keep_environment:
            self.environments.pop(host.environment_id, None)
            for client_id in self.clients.pop(host.environment_id, {}):
                for revoked in self.revoke_listeners:
                    revoked(host.environment_id, client_id)
        self.tokens.pop(host.token_digest, None)
        installation = (host.owner, host.installation_id, host.paired_only)
        if self.installations.get(installation) == server_id:
            del self.installations[installation]
        for record in [c for c in self.codes.values() if c.server_id == server_id]:
            self.forget_code(record)
        for listener in self.gone_listeners:
            listener(server_id)

    def sweep(self) -> None:
        """Drops expired codes, old failure marks and hosts idle for 30 days."""
        now = self.now()
        for record in [c for c in self.codes.values() if c.expires_at <= now]:
            self.forget_code(record)
        for sub in list(self.failures):
            self.failures[sub] = [t for t in self.failures[sub] if t > now - CLAIM_WINDOW_S]
            if not self.failures[sub]:
                del self.failures[sub]
        for host in list(self.hosts.values()):
            if not host.connected and host.last_seen < now - HOST_IDLE_S:
                self.drop_host(host.server_id)

    def forget_code(self, record: PairingCode) -> None:
        """Removes both keys of one pairing code."""
        for key in record.keys:
            if self.codes.get(key) is record:
                del self.codes[key]

    def find_code(self, data: dict[str, Any]) -> PairingCode | None:
        """The live code a body names by exactly one of `pairing_code` or `manual_pairing_code`."""
        pairing, manual = data.get("pairing_code"), data.get("manual_pairing_code")
        if isinstance(pairing, str) == isinstance(manual, str):
            raise RelayError(400, "name exactly one of pairing_code and manual_pairing_code")
        key = (
            self.code_key("pairing", pairing)
            if isinstance(pairing, str)
            else self.code_key("manual", str(manual))
        )
        record = self.codes.get(key)
        return record if record is not None and record.expires_at > self.now() else None

    @classmethod
    def code_key(cls, kind: str, code: str) -> bytes:
        """The lookup key of a code; a manual one ignores case, spaces and dashes."""
        if kind == "manual":
            code = "".join(ch for ch in code.upper() if ch.isalnum())
        return cls.digest(f"{kind}:{code[:MAX_TEXT]}")

    @classmethod
    def bearer(cls, headers: list[tuple[bytes, bytes]]) -> str | None:
        """The `Authorization: Bearer` value, or None."""
        value = cls.header(headers, b"authorization")
        scheme, _, token = value.partition(" ")
        if scheme.lower() != "bearer":
            return None
        return token.strip() or None

    @classmethod
    def header(cls, headers: list[tuple[bytes, bytes]], name: bytes) -> str:
        """One header's value as text ('' when absent)."""
        for key, value in headers:
            if key == name:
                return value.decode("latin-1").strip()
        return ""

    @classmethod
    def json(cls, body: bytes) -> dict[str, Any]:
        """The body as a JSON object; 413 when too large, 400 when not an object."""
        if len(body) > MAX_BODY:
            raise RelayError(413, "Request body too large")
        try:
            data = json.loads(body or b"{}")
        except (ValueError, RecursionError) as error:
            raise RelayError(400, "Request body is not JSON") from error
        if not isinstance(data, dict):
            raise RelayError(400, "Request body is not a JSON object")
        return data

    @classmethod
    def text(cls, data: dict[str, Any], name: str, limit: int) -> str:
        """A required, non-empty, bounded string member."""
        value = data.get(name)
        if not isinstance(value, str) or not value.strip() or len(value) > limit:
            raise RelayError(400, f"{name} must be a string of 1 to {limit} characters")
        return value

    @classmethod
    def new_id(cls, prefix: str) -> str:
        """A random identifier with the vendor's prefix style."""
        return prefix + secrets.token_hex(12)

    @classmethod
    def rfc3339(cls, seconds: float) -> str:
        """A UTC RFC 3339 time, as Codex parses `expires_at`."""
        return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(seconds))
