"""Company sign-in through a second realm, an OpenLDAP-backed realm and a SAML broker (spec §7, opt-in).

Run with `RAGON_KEYCLOAK_CONTAINER_TESTS=1 pytest tests/test_accounts_enterprise_brokers.py` on a box
that has Docker and the pinned images (`scripts/enterprise_auth_images.py load <folder>`, then
RAGON_KEYCLOAK_BUNDLE=<folder> when the load dropped the RepoDigests); skipped otherwise, never
pulls. One Keycloak and one OpenLDAP serve the whole module: five realms (the first, an isolated
second, one with the directory as its user source, a SAML identity provider's and the broker that
exposes it as OIDC). Ragon only ever talks OIDC to a realm; every secret is generated per run.
"""

import json
import re
import secrets
import time

import pytest
from enterprise_keycloak_stack import (
    BASE_DN,
    CALLBACK,
    fixture_json,
    make_stack,
)

from dreamference.accounts.accounts_enterprise_identity import EnterpriseIdentity
from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_store import AccountsStore
from tests.port_claims import claim_port

pytestmark = pytest.mark.keycloak_container

CLIENT = "ragon-web-app"
FIRST, SECOND, LDAP, SAML_IDP, BROKER = (
    "ragon-test",
    "ragon-second",
    "ragon-ldap",
    "ragon-saml-idp",
    "ragon-broker",
)
DIRECTORY_USERS = ["assigned", "unassigned", "leaver", "removed"]
OIDC_USERS = ["assigned", "unassigned"]
SAML_USERS = ["assigned", "unassigned"]


class World:
    """Everything the module's tests share: the containers, the realms and the generated secrets."""

    def __init__(self, stack, keycloak) -> None:
        self.stack, self.keycloak = stack, keycloak
        self.secrets = {realm: secrets.token_urlsafe(32) for realm in (FIRST, SECOND, LDAP, BROKER)}
        self.passwords: dict[str, dict[str, str]] = {}

    def oidc_realm(self, realm: str, template: str = "realm-oidc.json", **more: str) -> None:
        keycloak = self.keycloak
        keycloak.create_realm(
            template,
            REALM=realm,
            CLIENT=CLIENT,
            CLIENT_SECRET=self.secrets[realm],
            CALLBACK=CALLBACK,
            **more,
        )
        keycloak.gate_client(realm, CLIENT)

    def local_users(self, realm: str, names: list[str]) -> None:
        self.passwords[realm] = {name: secrets.token_urlsafe(18) for name in names}
        for name, password in self.passwords[realm].items():
            self.keycloak.create_user(realm, name, password, assigned=name == "assigned")

    def build(self) -> None:
        keycloak, stack = self.keycloak, self.stack
        for realm in (FIRST, SECOND):
            self.oidc_realm(realm)
            self.local_users(realm, OIDC_USERS)
        # The directory as the user source of the third realm.
        self.oidc_realm(LDAP)
        _, realm_document = keycloak.admin("GET", f"/{LDAP}")
        component = fixture_json(
            "component-ldap.json",
            REALM_ID=realm_document["id"],
            LDAP_HOST=stack.ldap_name,
            BASE_DN=BASE_DN,
            LDAP_ADMIN_PASSWORD=stack.ldap_admin,
        )
        keycloak.admin(
            "POST", f"/{LDAP}/components", component | {"parentId": realm_document["id"]}
        )
        self.passwords[LDAP] = stack.ldap_passwords
        for name in ("assigned", "leaver", "removed"):
            keycloak.assign(LDAP, name)  # the lookup imports the directory user
        # A SAML identity provider's realm, federated by the broker realm that speaks OIDC to Ragon.
        broker_issuer = keycloak.issuer(BROKER)
        endpoint = f"{broker_issuer}/broker/saml/endpoint"
        keycloak.create_realm(
            "realm-saml-idp.json",
            REALM=SAML_IDP,
            BROKER_ENTITY=broker_issuer,
            BROKER_ENDPOINT=endpoint,
        )
        keycloak.gate_client(SAML_IDP, broker_issuer)
        self.local_users(SAML_IDP, SAML_USERS)
        keycloak.create_realm(
            "realm-broker.json",
            REALM=BROKER,
            CLIENT=CLIENT,
            CLIENT_SECRET=self.secrets[BROKER],
            CALLBACK=CALLBACK,
        )
        _, imported = keycloak.admin(
            "POST",
            f"/{BROKER}/identity-provider/import-config",
            {
                "providerId": "saml",
                "fromUrl": f"{keycloak.issuer(SAML_IDP)}/protocol/saml/descriptor",
            },
        )
        provider = fixture_json("identity-provider-saml.json", BROKER_ENTITY=broker_issuer)
        provider["config"] = imported | provider["config"]
        keycloak.admin("POST", f"/{BROKER}/identity-provider/instances", provider)
        # Sign-in at the broker goes straight to the SAML provider.
        flows = f"/{BROKER}/authentication/flows/browser/executions"
        _, executions = keycloak.admin("GET", flows)
        redirector = next(
            e for e in executions if e.get("providerId") == "identity-provider-redirector"
        )
        keycloak.admin(
            "POST",
            f"/{BROKER}/authentication/executions/{redirector['id']}/config",
            {"alias": "saml-only", "config": {"defaultProvider": "saml"}},
        )
        self.passwords[BROKER] = self.passwords[SAML_IDP]


@pytest.fixture(scope="module")
def world(tmp_path_factory):
    stack = make_stack(tmp_path_factory.mktemp("brokers"))
    with claim_port() as port:
        try:
            stack.start_ldap(DIRECTORY_USERS)
            keycloak = stack.start_keycloak(port)
            built = World(stack, keycloak)
            built.build()
            yield built
        finally:
            stack.remove()


class Linked(EnterpriseIdentity):
    """Test-only links: whatever subject signs in is `alice`."""

    def __init__(self, user: dict) -> None:
        self.user = user
        self.refresh: list[str] = []

    def resolve_user(self, iss, sub, claims):
        return self.user if claims.get("sub") == sub else EnterpriseRefusal("no-link", "none")

    def store_provider_refresh(self, iss, sub, token):
        self.refresh.append(token)


class Node:
    """A primary whose staged settings name one realm of the run's Keycloak."""

    def __init__(self, world: World, realm: str, tmp_path) -> None:
        self.keycloak, self.realm = world.keycloak, realm
        self.passwords = world.passwords[realm]
        self.audit: list[str] = []
        self.db = tmp_path / "accounts.db"
        self.store = AccountsStore(self.db, "primary", audit_sink=self.audit.append)
        self.signer = AccountsJwt(tmp_path / "signing-key.pem", "https://primary.local:8000")
        self.oauth = AccountsOauth(self.store, self.signer)
        self.flow, self.state = self.oauth.enterprise, self.oauth.enterprise.state
        issuer = self.keycloak.issuer(realm)
        self.state.edit(
            issuer=issuer, client_id=CLIENT, secret=world.secrets[realm], ca=self.keycloak.ca_pem
        )
        endpoints = self.flow.provider.discover(issuer, self.keycloak.ca_pem)
        self.state.edit(endpoints=endpoints, approved=True)

    def post(self, step, **fields):
        status, _, answer = self.oauth.handle(
            "POST",
            f"/internal/enterprise/{step}",
            {"content-type": "application/json"},
            json.dumps(fields).encode(),
        )
        return status, answer

    def start(self, purpose="signin"):
        fields = {"purpose": purpose}
        if purpose == "test":
            fields["ticket"] = self.state.make_ticket(self.state.staged_or_active()["revision"])
        status, started = self.post("start", **fields)
        assert status == 200, started
        return started

    def browser(self, started, username, password=None):
        """The callback's answer after `username` signs in, or None when the browser got no code."""
        back = self.keycloak.browser_signs_in(
            started["authorization_url"], username, password or self.passwords[username]
        )
        if back is None:
            print("browser trace:", *self.keycloak.trace, sep="\n  ")
            return None
        return self.post("callback", handle=started["handle"], **back)[1]

    def round_trip(self, purpose, username):
        started = self.start(purpose)
        return self.browser(started, username), started

    def link_alice(self) -> Linked:
        self.state.set_state("mode", "optional")
        self.flow.identity = Linked(self.store.create_user("alice", secrets.token_urlsafe(18)))
        return self.flow.identity

    def refresh_grant(self, token: str) -> dict:
        """The refresh grant a re-check sends; raises EnterpriseError when the provider refuses."""
        config = self.state.config("active")
        return self.flow.provider.token_request(
            config,
            self.state.client_secret(config),
            {"grant_type": "refresh_token", "refresh_token": token},
            time.monotonic() + 15,
        )


def test_a_second_realm_is_isolated_from_the_first(world, tmp_path):
    node = Node(world, FIRST, tmp_path)
    # The same name and password of the second realm do not work at the first one.
    assert world.passwords[FIRST]["assigned"] != world.passwords[SECOND]["assigned"]
    assert node.browser(node.start("test"), "assigned", world.passwords[SECOND]["assigned"]) is None
    # A sign-in finished in the second realm with Ragon's own state and challenge yields a code the
    # first realm's token endpoint does not know.
    started = node.start("test")
    foreign = started["authorization_url"].replace(f"/realms/{FIRST}/", f"/realms/{SECOND}/")
    assert foreign != started["authorization_url"]
    back = world.keycloak.browser_signs_in(foreign, "assigned", world.passwords[SECOND]["assigned"])
    assert back and "code" in back
    answer = node.post("callback", handle=started["handle"], **back)[1]
    assert not answer["ok"], answer
    assert node.state.config("active") is None or node.state.config("active")[
        "issuer"
    ] == world.keycloak.issuer(FIRST)


def test_sign_in_through_the_realm_with_the_directory_as_its_user_source(world, tmp_path):
    node = Node(world, LDAP, tmp_path)
    refused, _ = node.round_trip("test", "unassigned")
    assert refused is None  # a directory user without the application's role gets no code
    passed, _ = node.round_trip("test", "assigned")
    assert passed["ok"], passed
    wrong = node.start("test")
    assert node.browser(wrong, "assigned", secrets.token_urlsafe(18)) is None
    identity = node.link_alice()
    signed, started = node.round_trip("signin", "assigned")
    assert signed["ok"], signed
    status, tokens = node.post("handoff", handle=started["handle"])
    assert status == 200
    assert node.signer.verify(tokens["access_token"])["preferred_username"] == "alice"
    assert identity.refresh
    # Neither the directory's password nor its admin password reaches Ragon's records.
    for secret in (world.passwords[LDAP]["assigned"], world.stack.ldap_admin):
        assert not any(secret in line for line in node.audit)
        assert secret.encode() not in node.db.read_bytes()


def sign_in_and_keep_refresh(node: Node, username: str) -> str:
    node.link_alice()
    signed, _ = node.round_trip("signin", username)
    assert signed["ok"], signed
    token = node.flow.identity.refresh[0]
    assert node.refresh_grant(token)["access_token"]
    return token


def refused(node: Node, token: str) -> str:
    from dreamference.accounts.accounts_enterprise_error import EnterpriseError

    with pytest.raises(EnterpriseError) as caught:
        node.refresh_grant(token)
    return caught.value.code


def test_disabling_the_directory_user_ends_at_the_next_recheck(world, tmp_path):
    node = Node(world, LDAP, tmp_path)
    node.round_trip("test", "assigned")
    token = sign_in_and_keep_refresh(node, "leaver")
    world.keycloak.disable(LDAP, "leaver")
    assert refused(node, token) == "invalid_grant"
    # A directory user removed in the directory itself ends the same way.
    (tmp_path / "two").mkdir()
    other = Node(world, LDAP, tmp_path / "two")
    assert other.round_trip("test", "assigned")[0]["ok"]
    token = sign_in_and_keep_refresh(other, "removed")
    world.stack.ldap_exec(
        f'ldapdelete -x -H ldap://localhost -D "cn=admin,{BASE_DN}" -w "$LDAP_PW" '
        f'"uid=removed,ou=people,{BASE_DN}"'
    )
    assert refused(other, token) == "invalid_grant"


def test_no_ragon_process_sends_an_ldap_bind(world, tmp_path):
    node = Node(world, LDAP, tmp_path)
    assert node.round_trip("test", "assigned")[0]["ok"]
    stack = world.stack
    assert stack.published_ports(stack.ldap_name) == ""  # the directory has no port on the host
    log = stack.ldap_log()
    peers = dict(re.findall(r"conn=(\d+) fd=\d+ ACCEPT from IP=([0-9.]+):", log))
    keycloak_address = stack.address(stack.keycloak_name)
    assert keycloak_address and keycloak_address in peers.values(), (
        "Keycloak never reached the directory"
    )
    # Every connection came from Keycloak (or the harness's own `docker exec`, on loopback).
    assert set(peers.values()) <= {keycloak_address, "127.0.0.1"}, peers
    binds = re.findall(r"conn=(\d+) op=\d+ BIND dn=\"([^\"]*)\"", log)
    assert binds
    assert all(peers[conn] in (keycloak_address, "127.0.0.1") for conn, _ in binds)
    assert any("uid=assigned" in dn for _, dn in binds)  # Keycloak, verifying the user's password


def saml_sign_in(node: Node, username: str):
    return node.round_trip("signin", username)


def test_sign_in_through_the_saml_broker(world, tmp_path):
    node = Node(world, BROKER, tmp_path)
    refused_by_idp, _ = node.round_trip("test", "unassigned")
    assert refused_by_idp is None  # the SAML provider's assignment gate holds behind the broker
    passed, _ = node.round_trip("test", "assigned")
    assert passed["ok"], passed
    node.link_alice()
    signed, started = saml_sign_in(node, "assigned")
    assert signed["ok"], signed
    status, tokens = node.post("handoff", handle=started["handle"])
    assert status == 200
    assert node.signer.verify(tokens["access_token"])["preferred_username"] == "alice"
    assert world.keycloak.saml_responses, "the browser never carried a SAML response"


def test_a_raw_saml_assertion_at_the_callback_is_refused(world, tmp_path):
    node = Node(world, BROKER, tmp_path)
    assert node.round_trip("test", "assigned")[0]["ok"]
    node.link_alice()
    assert node.round_trip("signin", "assigned")[0]["ok"]
    assertion = world.keycloak.saml_responses[-1]
    users_before = len(node.store.list_users())
    # An assertion where Ragon expects a code: with no state, with a made-up state and as the code.
    started = node.start("signin")
    state = re.search(r"[?&]state=([^&]+)", started["authorization_url"]).group(1)
    for fields in (
        {"SAMLResponse": assertion, "RelayState": state},
        {"SAMLResponse": assertion, "state": "forged-" + secrets.token_hex(8)},
        {"state": state, "code": assertion},
    ):
        _, answer = node.post("callback", handle=started["handle"], **fields)
        assert not answer["ok"], answer
        started = node.start("signin")
        state = re.search(r"[?&]state=([^&]+)", started["authorization_url"]).group(1)
    assert len(node.store.list_users()) == users_before
