"""Company sign-in against a real Keycloak in a throwaway container (spec §7, opt-in).

Run with `RAGON_KEYCLOAK_CONTAINER_TESTS=1 pytest tests/test_accounts_enterprise_keycloak.py` on a
box that has Docker and the pinned image already pulled; it is skipped otherwise, and never pulls.
Keycloak serves TLS with a certificate of a CA made for the run, which the provider settings
import. The "browser" is an HTTP client with a cookie jar: it loads Keycloak's sign-in page, posts
the form and reads the redirect back to `/auth/enterprise/callback`. Every password, secret and
certificate is generated per run.
"""

import html
import http.cookiejar
import json
import os
import re
import secrets
import shutil
import ssl
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request

import pytest
from enterprise_certificates import make_certificates

from dreamference.accounts.accounts_enterprise_identity import EnterpriseIdentity
from dreamference.accounts.accounts_enterprise_recheck import AccountsEnterpriseRecheck
from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_store import AccountsStore

# Keycloak 26.8.3, pinned by digest.
IMAGE = (
    "quay.io/keycloak/keycloak:26.8.3@"
    "sha256:d4b6ba7b426d96b94d4b47d631d6eaa435c86a4857785491522aec92c51bc222"
)
REALM = "ragon-test"
CLIENT = "ragon-web-app"
CALLBACK = "https://primary.local:3100/auth/enterprise/callback"
STARTUP_S = 180

pytestmark = pytest.mark.keycloak_container


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


class Http:
    """One browser or API session that trusts only the run's CA and follows no redirect."""

    def __init__(self, ca_pem: str) -> None:
        context = ssl.create_default_context(cadata=ca_pem)
        self.opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=context),
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
            NoRedirect(),
        )

    def send(self, method, url, body=None, headers=None):
        request = urllib.request.Request(url, data=body, headers=headers or {}, method=method)
        try:
            with self.opener.open(request, timeout=20) as answer:
                return answer.status, dict(answer.headers), answer.read().decode()
        except urllib.error.HTTPError as error:
            return error.code, dict(error.headers), error.read().decode()


class Keycloak:
    """The running container and its admin API."""

    def __init__(self, base: str, ca_pem: str, password: str, name: str) -> None:
        self.base = base
        self.issuer = f"{base}/realms/{REALM}"
        self.ca_pem = ca_pem
        self.name = name
        self.api = Http(ca_pem)
        self.password = password
        self.users: dict[str, str] = {}
        self.login()

    def login(self) -> None:
        """A fresh admin token (they last one minute)."""
        form = urllib.parse.urlencode(
            {
                "grant_type": "password",
                "client_id": "admin-cli",
                "username": "setup",
                "password": self.password,
            }
        ).encode()
        status, _, body = self.api.send(
            "POST",
            f"{self.base}/realms/master/protocol/openid-connect/token",
            form,
            {"Content-Type": "application/x-www-form-urlencoded"},
        )
        assert status == 200, f"admin sign-in answered {status}"
        self.token = json.loads(body)["access_token"]

    def admin(self, method: str, path: str, document: object = None):
        self.login()
        status, headers, body = self.api.send(
            method,
            f"{self.base}/admin/realms{path}",
            None if document is None else json.dumps(document).encode(),
            {"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
        )
        assert status < 300, f"{method} {path} answered {status}: {body[:300]}"
        return headers, json.loads(body) if body else None

    def only_assigned_may_sign_in(self) -> str:
        """A browser flow that denies a user without the `assigned` realm role; its id."""
        flows = f"/{REALM}/authentication/flows"
        headers, _ = self.admin(
            "POST",
            flows,
            {"alias": "assigned", "providerId": "basic-flow", "topLevel": True, "builtIn": False},
        )
        flow_id = headers["Location"].rsplit("/", 1)[-1]
        self.admin(
            "POST",
            f"{flows}/assigned/executions/execution",
            {"provider": "auth-username-password-form"},
        )
        self.admin(
            "POST",
            f"{flows}/assigned/executions/flow",
            {"alias": "unassigned", "type": "basic-flow", "provider": "registration-page-form"},
        )
        for provider in ("conditional-user-role", "deny-access-authenticator"):
            self.admin("POST", f"{flows}/unassigned/executions/execution", {"provider": provider})
        _, executions = self.admin("GET", f"{flows}/assigned/executions")
        for execution in executions:
            wanted = "CONDITIONAL" if execution.get("authenticationFlow") else "REQUIRED"
            self.admin("PUT", f"{flows}/assigned/executions", {**execution, "requirement": wanted})
            if execution.get("providerId") == "conditional-user-role":
                self.admin(
                    "POST",
                    f"/{REALM}/authentication/executions/{execution['id']}/config",
                    {
                        "alias": "not-assigned",
                        "config": {"condUserRole": "assigned", "negate": "true"},
                    },
                )
        return flow_id

    def set_up(self, client_secret: str, passwords: dict[str, str]) -> None:
        users = [
            {
                "username": name,
                "enabled": True,
                "email": f"{name}@example.test",
                "emailVerified": True,
                "firstName": name,
                "lastName": "Test",
                "credentials": [{"type": "password", "value": password, "temporary": False}],
                "realmRoles": [
                    f"default-roles-{REALM}",
                    *(["assigned"] if name == "assigned" else []),
                ],
            }
            for name, password in passwords.items()
        ]
        self.admin(
            "POST",
            "",
            {"realm": REALM, "enabled": True, "roles": {"realm": [{"name": "assigned"}]}},
        )
        for user in users:
            roles = user.pop("realmRoles")
            headers, _ = self.admin("POST", f"/{REALM}/users", user)
            self.users[user["username"]] = headers["Location"].rsplit("/", 1)[-1]
            if "assigned" in roles:
                self.assign(user["username"])
        self.admin(
            "POST",
            f"/{REALM}/clients",
            {
                "clientId": CLIENT,
                "secret": client_secret,
                "enabled": True,
                "publicClient": False,
                "standardFlowEnabled": True,
                "directAccessGrantsEnabled": False,
                "redirectUris": [CALLBACK],
                "attributes": {"pkce.code.challenge.method": "S256"},
                "authenticationFlowBindingOverrides": {"browser": self.only_assigned_may_sign_in()},
            },
        )
        _, found = self.admin("GET", f"/{REALM}/clients?clientId={CLIENT}")
        self.admin(
            "POST",
            f"/{REALM}/clients/{found[0]['id']}/protocol-mappers/models",
            {
                "name": "realm-roles",
                "protocol": "openid-connect",
                "protocolMapper": "oidc-usermodel-realm-role-mapper",
                "config": {
                    "claim.name": "roles",
                    "multivalued": "true",
                    "jsonType.label": "String",
                    "id.token.claim": "true",
                    "access.token.claim": "true",
                    "userinfo.token.claim": "true",
                },
            },
        )

    def assign(self, username: str) -> None:
        _, role = self.admin("GET", f"/{REALM}/roles/assigned")
        self.admin("POST", f"/{REALM}/users/{self.users[username]}/role-mappings/realm", [role])

    def browser_signs_in(self, authorization_url: str, username: str, password: str):
        """The redirect back to the callback as a query dict, or None when there is none."""
        browser = Http(self.ca_pem)
        status, headers, page = browser.send("GET", authorization_url)
        assert status == 200, (
            f"the sign-in page answered {status}: {headers.get('Location', '')[:300]}"
        )
        action = re.search(r'action="([^"]*login-actions/authenticate[^"]*)"', page)
        assert action, "no sign-in form"
        status, headers, _ = browser.send(
            "POST",
            html.unescape(action.group(1)),
            urllib.parse.urlencode({"username": username, "password": password}).encode(),
            {"Content-Type": "application/x-www-form-urlencoded"},
        )
        location = headers.get("Location", "")
        if status != 302 or not location.startswith(CALLBACK + "?"):
            return None
        return dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(location).query))


def docker(*words: str) -> subprocess.CompletedProcess:
    return subprocess.run(["docker", *words], capture_output=True, text=True, timeout=120)


def wait_until_ready(base: str, ca_pem: str, name: str) -> None:
    probe = Http(ca_pem)
    deadline = time.monotonic() + STARTUP_S
    while time.monotonic() < deadline:
        try:
            if probe.send("GET", f"{base}/realms/master")[0] == 200:
                return
        except OSError:
            pass
        time.sleep(2)
    pytest.fail("Keycloak did not start: " + docker("logs", "--tail", "40", name).stdout)


@pytest.fixture
def keycloak(tmp_path):
    if os.environ.get("RAGON_KEYCLOAK_CONTAINER_TESTS") != "1":
        pytest.skip("set RAGON_KEYCLOAK_CONTAINER_TESTS=1 to run the throwaway Keycloak")
    if not shutil.which("docker") or docker("image", "inspect", IMAGE).returncode != 0:
        pytest.skip(f"the pinned image is not here: docker pull {IMAGE}")
    ca_pem, certificate, key = make_certificates(tmp_path, "localhost")
    for path in (certificate, key):
        path.chmod(0o644)  # the container's user reads them; both die with the run
    password = secrets.token_urlsafe(24)
    env_file = tmp_path / "keycloak.env"
    env_file.write_text(
        f"KC_BOOTSTRAP_ADMIN_USERNAME=setup\nKC_BOOTSTRAP_ADMIN_PASSWORD={password}\n",
        encoding="utf-8",
    )
    env_file.chmod(0o600)
    name = f"ragon-keycloak-test-{secrets.token_hex(4)}"
    # Docker picks the host port and holds it from the moment the container starts; a port picked
    # here and released for Docker to bind could be taken in between. With only the host named,
    # Keycloak takes the port from each request, so its addresses still name this one.
    started = docker(
        "run", "--detach", "--rm", "--pull", "never", "--name", name,
        "--memory", "4g", "--memory-swap", "4g",
        "--publish", "127.0.0.1::8443",
        "--env-file", str(env_file),
        "--volume", f"{certificate}:/tls/server.pem:ro",
        "--volume", f"{key}:/tls/server.key:ro",
        IMAGE, "start-dev",
        "--https-certificate-file=/tls/server.pem",
        "--https-certificate-key-file=/tls/server.key",
        "--hostname=localhost",
    )  # fmt: skip
    assert started.returncode == 0, started.stderr
    try:
        published = docker("port", name, "8443/tcp")
        assert published.returncode == 0, published.stderr
        port = published.stdout.strip().rsplit(":", 1)[-1]
        base = f"https://localhost:{port}"
        wait_until_ready(base, ca_pem, name)
        yield Keycloak(base, ca_pem, password, name)
    finally:
        docker("rm", "--force", "--volumes", name)


class Linked(EnterpriseIdentity):
    """Test-only links: whatever subject signs in first is `alice`."""

    def __init__(self, user: dict) -> None:
        self.user = user
        self.refresh: list[str] = []

    def resolve_user(self, iss, sub, claims):
        return self.user if claims.get("sub") == sub else EnterpriseRefusal("no-link", "none")

    def store_provider_refresh(self, iss, sub, token):
        self.refresh.append(token)


class Configured:
    """A primary whose staged settings name the run's Keycloak, and the two browser users."""

    def __init__(
        self, keycloak: Keycloak, tmp_path, names: tuple[str, ...] = ("assigned", "unassigned")
    ) -> None:
        self.keycloak = keycloak
        self.client_secret = secrets.token_urlsafe(32)
        self.passwords = {name: secrets.token_urlsafe(18) for name in names}
        keycloak.set_up(self.client_secret, self.passwords)
        self.audit: list[str] = []
        self.store = AccountsStore(
            tmp_path / "accounts.db", "primary", audit_sink=self.audit.append
        )
        self.signer = AccountsJwt(tmp_path / "signing-key.pem", "https://primary.local:8000")
        self.oauth = AccountsOauth(self.store, self.signer)
        self.flow, self.state = self.oauth.enterprise, self.oauth.enterprise.state
        self.state.edit(
            issuer=keycloak.issuer, client_id=CLIENT, secret=self.client_secret, ca=keycloak.ca_pem
        )
        endpoints = self.flow.provider.discover(keycloak.issuer, keycloak.ca_pem)
        self.state.edit(endpoints=endpoints, approved=True)

    def post(self, step, headers=None, **fields):
        status, _, answer = self.oauth.handle(
            "POST",
            f"/internal/enterprise/{step}",
            {"content-type": "application/json", **(headers or {})},
            json.dumps(fields).encode(),
        )
        return status, answer

    def browser(self, started, username):
        """The callback's answer after `username` signs in at Keycloak, or None when refused."""
        back = self.keycloak.browser_signs_in(
            started["authorization_url"], username, self.passwords[username]
        )
        return None if back is None else self.post("callback", handle=started["handle"], **back)[1]

    def round_trip(self, purpose, username):
        fields = {"purpose": purpose}
        if purpose == "test":
            fields["ticket"] = self.state.make_ticket(self.state.staged_or_active()["revision"])
        status, started = self.post("start", **fields)
        assert status == 200, started
        return self.browser(started, username), started


def test_the_assigned_user_passes_and_signs_in_and_the_unassigned_one_is_refused(
    keycloak, tmp_path
):
    node = Configured(keycloak, tmp_path)
    store, flow, state, signer = node.store, node.flow, node.state, node.signer
    client_secret, audit = node.client_secret, node.audit
    post, round_trip = node.post, node.round_trip

    refused, _ = round_trip("test", "unassigned")
    assert refused is None
    assert state.config("active") is None

    passed, _ = round_trip("test", "assigned")
    assert passed["ok"], passed
    assert state.config("active")["issuer"] == keycloak.issuer
    assert len(store.list_users()) == 0
    # The control: the same user and password get through once assigned, so that is what refused.
    keycloak.assign("unassigned")
    assert round_trip("test", "unassigned")[0]["ok"]

    state.set_state("mode", "optional")
    flow.identity = Linked(store.create_user("alice", secrets.token_urlsafe(18)))
    signed, started = round_trip("signin", "assigned")
    assert signed["ok"], signed
    status, tokens = post("handoff", handle=started["handle"])
    assert status == 200
    assert signer.verify(tokens["access_token"])["preferred_username"] == "alice"
    assert flow.identity.refresh
    # An offline token, not one that dies with the provider's browser session.
    payload = AccountsJwt.b64url_decode(flow.identity.refresh[0].split(".")[1])
    assert json.loads(payload)["typ"] == "Offline"

    # The kept provider refresh token works for the re-check the next lane builds.
    config = state.config("active")
    renewed = flow.provider.token_request(
        config,
        state.client_secret(config),
        {"grant_type": "refresh_token", "refresh_token": flow.identity.refresh[0]},
        time.monotonic() + 10,
    )
    assert renewed["access_token"]
    assert not any(client_secret in line for line in audit)


def test_a_first_sign_in_and_a_linking_with_a_fresh_keycloak_login(keycloak, tmp_path):
    node = Configured(keycloak, tmp_path)
    store = node.store
    store.create_user("root", secrets.token_urlsafe(18))
    keycloak.assign("unassigned")
    assert node.round_trip("test", "assigned")[0]["ok"]
    node.state.set_state("mode", "optional")

    first, started = node.round_trip("signin", "unassigned")
    assert first["reason"] == "first-sign-in", first
    status, tokens = node.post("first", handle=started["handle"], username="dana")
    assert status == 200, tokens
    assert store.user_by_name("dana")["role"] == "user"
    assert store.password_state("dana", "") == "none"

    local = secrets.token_urlsafe(18)
    bob = store.create_user("bob", local)
    grant = {"grant_type": "password", "username": "bob", "password": local, "client_id": "ragon"}
    status, _, session = node.oauth.token(
        {"content-type": "application/json"}, json.dumps(grant).encode()
    )
    assert status == 200, session
    bearer = {"authorization": "Bearer " + session["access_token"]}
    status, started = node.post("start", headers=bearer, purpose="link", password=local)
    assert status == 200, started
    # The real provider answers `max_age=0` with an `auth_time` that passes the check.
    linked = node.browser(started, "assigned")
    assert linked["ok"], linked

    again, started = node.round_trip("signin", "assigned")
    assert again["ok"], again
    tokens = node.post("handoff", handle=started["handle"])[1]
    assert node.signer.verify(tokens["access_token"])["sub"] == bob["user_id"]


class Fleet:
    """Several people signed in with the company, linked, each with a key and a stored token."""

    NAMES = ("assigned", "gone", "unassigned", "reset", "revoked", "steady", "other", "more")

    def __init__(self, keycloak: Keycloak, tmp_path) -> None:
        self.keycloak = keycloak
        self.node = Configured(keycloak, tmp_path, self.NAMES)
        self.store = self.node.store
        self.store.create_user("root", secrets.token_urlsafe(18))
        for name in self.NAMES[1:]:
            keycloak.assign(name)
        assert self.node.round_trip("test", "assigned")[0]["ok"]
        self.node.state.set_state("mode", "optional")
        self.keys: dict[str, str] = {}
        self.people: dict[str, dict] = {}
        for name in self.NAMES:
            done, started = self.node.round_trip("signin", name)
            assert done["reason"] == "first-sign-in", done
            status, tokens = self.node.post("first", handle=started["handle"], username=name)
            assert status == 200, tokens
            self.people[name] = self.store.user_by_name(name)
            self.keys[name] = self.store.mint_key(name, "work")
        self.refreshed = time.time()
        self.recheck = AccountsEnterpriseRecheck(self.node.flow.links, self.node.flow.provider)

    def answers(self) -> dict[str, str]:
        """Everyone checked now; what the re-check made of each answer."""
        self.recheck.open_round(time.time(), everyone_now=True)
        self.recheck.tick()
        self.refreshed = time.time()
        links = self.node.flow.links
        return {
            name: links.link_for_user(self.people[name]["user_id"])["check_result"]
            for name in self.NAMES
        }

    def past_the_last_refresh(self) -> None:
        """Wait for the second after the last refresh.

        A logout ends the tokens issued before its own second, so one in the same second as the
        last refresh leaves that token valid.
        """
        while int(time.time()) <= int(self.refreshed):
            time.sleep(0.05)

    def live(self, name: str) -> bool:
        return self.store.verify_key(self.keys[name]) is not None

    def change(self, label: str, name: str, method: str, path: str, document=None) -> str:
        """Something an operator does at the provider, then one round; the person's answer."""
        self.past_the_last_refresh()
        self.keycloak.admin(method, f"/{REALM}/users/{self.keycloak.users[name]}{path}", document)
        found = self.answers()[name]
        print(f"KEYCLOAK {label}: {found}")
        return found


def test_the_recheck_follows_what_keycloak_answers(keycloak, tmp_path):
    """Disable, unassign, reset a password, revoke sessions and consent; then sign in again."""
    fleet = Fleet(keycloak, tmp_path)
    assert set(fleet.answers().values()) == {"yes"}
    _, role = keycloak.admin("GET", f"/{REALM}/roles/assigned")

    assert fleet.change("disabled user", "gone", "PUT", "", {"enabled": False}) == "no"
    assert not fleet.live("gone")
    fleet.change("assignment removed", "unassigned", "DELETE", "/role-mappings/realm", [role])
    reset = {"type": "password", "value": secrets.token_urlsafe(18), "temporary": False}
    fleet.change("password reset", "reset", "PUT", "/reset-password", reset)
    # Two things end the offline token: an administrator's logout of the user, and the user's consent
    # for the application revoked. After each, a company sign-in within 30 days lifts the suspension
    # and the keys work again.
    endings = (
        ("sessions revoked", "POST", "/logout"),
        ("consent revoked", "DELETE", f"/consents/{CLIENT}"),
    )
    for label, method, path in endings:
        assert fleet.change(label, "revoked", method, path) == "no", label
        assert not fleet.live("revoked") and fleet.live("steady"), label
        again, _ = fleet.node.round_trip("signin", "revoked")
        assert again["ok"], again
        assert fleet.live("revoked"), label
        # The sign-in kept a newer token than the last round: the next ending waits for the
        # second after it, as `change` does after a round.
        fleet.refreshed = time.time()
        link = fleet.node.flow.links.link_for_user(fleet.people["revoked"]["user_id"])
        assert link["suspended"] is None, label


def test_a_realm_wide_logout_is_held_and_a_stopped_provider_ends_nothing(keycloak, tmp_path):
    fleet = Fleet(keycloak, tmp_path)
    assert set(fleet.answers().values()) == {"yes"}

    # As in `change`, not in the second of the last refresh: a logout ends the tokens issued
    # before its own second, and one in the same second would be left valid.
    fleet.past_the_last_refresh()
    keycloak.admin("POST", f"/{REALM}/logout-all")
    fleet.answers()
    held = len(fleet.recheck.held_users())
    print("KEYCLOAK realm logout-all: held", held, "of", len(fleet.NAMES))
    assert held == len(fleet.NAMES)
    assert all(fleet.live(name) for name in fleet.NAMES)
    assert [line["code"] for line in fleet.recheck.lines()] == ["guard-held"]

    # This test's own container: another of the same prefix may be running beside it.
    docker("stop", "--time", "1", keycloak.name)
    down = fleet.answers()
    print("KEYCLOAK provider stopped:", set(down.values()))
    assert set(down.values()) == {"unknown"}
    assert all(fleet.live(name) for name in fleet.NAMES)
    failing = [line for line in fleet.recheck.lines() if line["code"] == "recheck-failing"]
    print("KEYCLOAK red line:", failing)
    assert failing and failing[0]["level"] == "red" and "connect" in failing[0]["text"]


def test_the_assignment_claim_ends_what_unassignment_alone_does_not(keycloak, tmp_path):
    """With the setting on, removing the `assigned` realm role is a No within one round."""
    fleet = Fleet(keycloak, tmp_path)
    _, role = keycloak.admin("GET", f"/{REALM}/roles/assigned")
    # Without the setting an unassigned user still answers Yes: the offline token outlives it.
    assert (
        fleet.change(
            "assignment removed, setting off", "gone", "DELETE", "/role-mappings/realm", [role]
        )
        == "yes"
    )

    fleet.node.flow.assignment.configure("roles", "assigned")
    seen = fleet.node.round_trip("test", "assigned")[0]
    print("KEYCLOAK configuration test, setting on:", seen["identity"]["assignment"])
    assert seen["identity"]["assignment"] == "present"

    answers = fleet.answers()
    print("KEYCLOAK round with the setting on:", answers)
    assert answers["gone"] == "no" and answers["steady"] == "yes"
    assert not fleet.live("gone") and fleet.live("steady")
    fleet.change(
        "assignment removed, setting on", "unassigned", "DELETE", "/role-mappings/realm", [role]
    )
    assert not fleet.live("unassigned")
