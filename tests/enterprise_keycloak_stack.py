"""Throwaway Keycloak and OpenLDAP containers for the opt-in enterprise sign-in suite (spec §7).

Everything here runs only from a test marked `keycloak_container`, with the digest-pinned images
already on the box (`scripts/enterprise_auth_images.py`); nothing is pulled. The realms and the
directory come from `tests/fixtures/enterprise_auth/`; every password, secret and certificate is
generated per run. The "browser" is an HTTP client with a cookie jar that follows the redirects and
the auto-submitted SAML forms between the realms, and stops at the redirect to Ragon's callback.
"""

import base64
import hashlib
import html
import http.cookiejar
import json
import os
import re
import secrets
import shutil
import socket
import ssl
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import pytest
from enterprise_certificates import make_certificates
from enterprise_images import docker, pins, runnable

FIXTURES = Path(__file__).parent / "fixtures" / "enterprise_auth"
PREFIX = "ragon-keycloak-test-"
CALLBACK = "https://primary.local:3100/auth/enterprise/callback"
BASE_DN = "dc=ragon,dc=test"
STARTUP_S = 180
HTTP_OK = 200
REDIRECTS = (301, 302, 303)


def fixture(name: str, **values: str) -> str:
    """A fixture file with every `@NAME@` replaced by its value."""
    text = (FIXTURES / name).read_text(encoding="utf-8")
    for key, value in values.items():
        text = text.replace(f"@{key}@", value)
    return text


def fixture_json(name: str, **values: str) -> dict:
    """A JSON fixture file with its `@NAME@` markers replaced (values are JSON-escaped)."""
    return json.loads(fixture(name, **{k: json.dumps(v)[1:-1] for k, v in values.items()}))


def ssha(password: str) -> str:
    """A salted SHA-1 userPassword value, so the directory never holds a clear password."""
    salt = secrets.token_bytes(8)
    return (
        "{SSHA}" + base64.b64encode(hashlib.sha1(password.encode() + salt).digest() + salt).decode()
    )


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


class Http:
    """One browser or API session that trusts only the run's CA and follows no redirect itself."""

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
            with self.opener.open(request, timeout=30) as answer:
                return answer.status, dict(answer.headers), answer.read().decode()
        except urllib.error.HTTPError as error:
            return error.code, dict(error.headers), error.read().decode()


FORM = {"Content-Type": "application/x-www-form-urlencoded"}


class Keycloak:
    """The running Keycloak and its admin API."""

    def __init__(self, base: str, ca_pem: str, password: str) -> None:
        self.base = base
        self.ca_pem = ca_pem
        self.api = Http(ca_pem)
        self.users: dict[tuple[str, str], str] = {}
        self.saml_responses: list[str] = []
        self.trace: list[str] = []
        form = urllib.parse.urlencode(
            {
                "grant_type": "password",
                "client_id": "admin-cli",
                "username": "setup",
                "password": password,
            }
        ).encode()
        status, _, body = self.api.send(
            "POST", f"{base}/realms/master/protocol/openid-connect/token", form, FORM
        )
        assert status == 200, f"admin sign-in answered {status}"
        self.token = json.loads(body)["access_token"]

    def issuer(self, realm: str) -> str:
        return f"{self.base}/realms/{realm}"

    def admin(self, method: str, path: str, document: object = None):
        status, headers, body = self.api.send(
            method,
            f"{self.base}/admin/realms{path}",
            None if document is None else json.dumps(document).encode(),
            {"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
        )
        assert status < 300, f"{method} {path} answered {status}: {body[:300]}"
        return headers, json.loads(body) if body else None

    def create_realm(self, template: str, **values: str) -> str:
        """Create a realm from a fixture file; its name."""
        document = fixture_json(template, **values)
        self.admin("POST", "", document)
        return document["realm"]

    def only_assigned_flow(self, realm: str) -> str:
        """A browser flow that denies a user without the `assigned` realm role; its id."""
        flows = f"/{realm}/authentication/flows"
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
                    f"/{realm}/authentication/executions/{execution['id']}/config",
                    {
                        "alias": "not-assigned",
                        "config": {"condUserRole": "assigned", "negate": "true"},
                    },
                )
        return flow_id

    def gate_client(self, realm: str, client_id: str) -> None:
        """Only users with the `assigned` realm role may sign in to the client."""
        flow_id = self.only_assigned_flow(realm)
        _, found = self.admin("GET", f"/{realm}/clients?clientId={urllib.parse.quote(client_id)}")
        client = found[0]
        client["authenticationFlowBindingOverrides"] = {"browser": flow_id}
        self.admin("PUT", f"/{realm}/clients/{client['id']}", client)

    def create_user(self, realm: str, name: str, password: str, assigned: bool = False) -> None:
        """A local user of the realm with a permanent password."""
        user = {
            "username": name,
            "enabled": True,
            "email": f"{name}@example.test",
            "emailVerified": True,
            "firstName": name,
            "lastName": "Test",
            "credentials": [{"type": "password", "value": password, "temporary": False}],
        }
        headers, _ = self.admin("POST", f"/{realm}/users", user)
        self.users[realm, name] = headers["Location"].rsplit("/", 1)[-1]
        if assigned:
            self.assign(realm, name)

    def user_id(self, realm: str, name: str) -> str:
        """The realm's id of a user; a directory user is imported by this lookup."""
        if (realm, name) not in self.users:
            _, found = self.admin("GET", f"/{realm}/users?username={name}&exact=true")
            assert found, f"{name} is unknown in {realm}"
            self.users[realm, name] = found[0]["id"]
        return self.users[realm, name]

    def assign(self, realm: str, name: str) -> None:
        _, role = self.admin("GET", f"/{realm}/roles/assigned")
        self.admin(
            "POST", f"/{realm}/users/{self.user_id(realm, name)}/role-mappings/realm", [role]
        )

    def disable(self, realm: str, name: str) -> None:
        user_id = self.user_id(realm, name)
        _, user = self.admin("GET", f"/{realm}/users/{user_id}")
        self.admin("PUT", f"/{realm}/users/{user_id}", {**user, "enabled": False})

    def browser_signs_in(self, authorization_url: str, username: str, password: str):
        """The redirect back to Ragon's callback as a query dict, or None when there is none.

        Follows redirects and the auto-submitted SAML forms; signs in at the one login form seen.
        """
        browser = Http(self.ca_pem)
        self.trace = []
        status, headers, page = browser.send("GET", authorization_url)
        for _ in range(12):
            self.trace.append(self.describe(status, headers, page))
            if status in REDIRECTS:
                location = urllib.parse.urljoin(self.base + "/", headers.get("Location", ""))
                if location.startswith(CALLBACK):
                    return dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(location).query))
                status, headers, page = browser.send("GET", location)
                continue
            step = self.next_form(page, username, password) if status == HTTP_OK else None
            if step is None:
                return None
            url, fields = step
            body = urllib.parse.urlencode(fields).encode()
            status, headers, page = browser.send("POST", url, body, FORM)
        return None

    @staticmethod
    def describe(status: int, headers: dict, page: str) -> str:
        """One line of the browser trace: status, redirect, title and field names."""
        titles = re.findall(r"<title>(.*?)</title>", page, re.S)
        names = re.findall(r'name="([^"]+)"', page)
        return f"{status} {headers.get('Location', '')[:90]} {(titles + names)[:8]}"

    def next_form(self, page: str, username: str, password: str):
        """The form this page asks the browser to post, as (url, fields); None for any other page."""
        login = re.search(r'action="([^"]*login-actions/authenticate[^"]*)"', page)
        if login:
            return html.unescape(login.group(1)), {"username": username, "password": password}
        review = re.search(r'action="([^"]*first-broker-login[^"]*)"', page)
        if review and 'name="firstName"' in page:
            # The broker's one-time "update account information" step of a first login.
            return html.unescape(review.group(1)), {
                "username": username,
                "email": f"{username}@example.test",
                "firstName": username,
                "lastName": "Test",
            }
        posted = re.search(r'<form[^>]*method="post"[^>]*action="([^"]*)"', page, re.I | re.S)
        posted = posted or re.search(
            r'<form[^>]*action="([^"]*)"[^>]*method="post"', page, re.I | re.S
        )
        if posted and ("SAMLResponse" in page or "SAMLRequest" in page):
            fields = {
                html.unescape(name): html.unescape(value)
                for name, value in re.findall(
                    r'<input[^>]*name="([^"]*)"[^>]*value="([^"]*)"', page, re.I
                )
            }
            if "SAMLResponse" in fields:
                self.saml_responses.append(fields["SAMLResponse"])
            return html.unescape(posted.group(1)), fields
        return None


class Stack:
    """The containers of one test: Keycloak, and OpenLDAP when asked for."""

    def __init__(self, tmp_path: Path, bundle_ids: dict[str, str]) -> None:
        self.tmp = tmp_path
        self.names: list[str] = []
        self.network = PREFIX + "net-" + secrets.token_hex(4)
        self.images = {name: runnable(name, bundle_ids) for name in pins()}
        self.ldap_name = ""
        self.ldap_admin = secrets.token_urlsafe(18)
        self.ldap_passwords: dict[str, str] = {}
        self.ldap_ca = ""
        self.keycloak: Keycloak | None = None
        self.keycloak_name = ""
        self.base = ""

    def missing(self) -> list[str]:
        return [name for name, image in self.images.items() if image is None]

    def start_ldap(self, names: list[str]) -> None:
        """OpenLDAP with local TLS and one directory user per name, on the run's private network."""
        folder = self.tmp / "ldap"
        folder.mkdir()
        self.ldap_name = PREFIX + "ldap-" + secrets.token_hex(4)
        self.ldap_ca, certificate, key = make_certificates(folder, self.ldap_name)
        (folder / "ca.pem").write_text(self.ldap_ca, encoding="utf-8")
        self.ldap_passwords = {name: secrets.token_urlsafe(18) for name in names}
        people = "".join(
            fixture("directory-person.ldif", BASE_DN=BASE_DN, NAME=name, HASH=ssha(password))
            for name, password in self.ldap_passwords.items()
        )
        (folder / "directory.ldif").write_text(
            fixture("directory.ldif", BASE_DN=BASE_DN) + people, encoding="utf-8"
        )
        for path in (certificate, key, folder / "ca.pem", folder / "directory.ldif"):
            path.chmod(0o644)  # the container's user reads them; all die with the run
        certs = "/container/service/slapd/assets/certs"
        ldif = "/container/service/slapd/assets/config/bootstrap/ldif/custom/50-people.ldif"
        env_file = folder / "ldap.env"
        env_file.write_text(
            f"LDAP_ORGANISATION=Ragon Test\nLDAP_DOMAIN=ragon.test\nLDAP_ADMIN_PASSWORD={self.ldap_admin}\n"
            "LDAP_TLS=true\nLDAP_TLS_CRT_FILENAME=server.pem\nLDAP_TLS_KEY_FILENAME=server.key\n"
            "LDAP_TLS_CA_CRT_FILENAME=ca.pem\nLDAP_TLS_VERIFY_CLIENT=never\nLDAP_TLS_ENFORCE=false\n"
            "LDAP_LOG_LEVEL=256\n",
            encoding="utf-8",
        )
        env_file.chmod(0o600)
        started = docker(
            "run", "--detach", "--pull", "never", "--name", self.ldap_name,
            "--network", self.network, "--memory", "512m", "--memory-swap", "512m",
            "--env-file", str(env_file),
            "--volume", f"{certificate}:{certs}/server.pem:ro",
            "--volume", f"{key}:{certs}/server.key:ro",
            "--volume", f"{folder / 'ca.pem'}:{certs}/ca.pem:ro",
            "--volume", f"{folder / 'directory.ldif'}:{ldif}:ro",
            self.images["openldap"], "--copy-service", "--loglevel", "info",
        )  # fmt: skip
        assert started.returncode == 0, started.stderr
        self.names.append(self.ldap_name)
        deadline = time.monotonic() + STARTUP_S
        probe = (
            f'ldapsearch -x -LLL -H ldap://localhost -D "cn=admin,{BASE_DN}" -w "$LDAP_PW" '
            f'-b "ou=people,{BASE_DN}" -s base dn'
        )
        while time.monotonic() < deadline:
            ready = docker(
                "exec", "--env", f"LDAP_PW={self.ldap_admin}", self.ldap_name, "sh", "-c", probe
            )
            if ready.returncode == 0:
                return
            if (
                docker("inspect", "--format", "{{.State.Running}}", self.ldap_name).stdout.strip()
                != "true"
            ):
                break
            time.sleep(2)
        pytest.fail("OpenLDAP did not start: " + self.ldap_log()[-1500:])

    def ldap_log(self) -> str:
        answer = docker("logs", self.ldap_name)
        return answer.stdout + answer.stderr

    def ldap_exec(self, script: str) -> None:
        """A shell command inside the directory container, with the admin password in $LDAP_PW."""
        done = docker(
            "exec", "--env", f"LDAP_PW={self.ldap_admin}", self.ldap_name, "sh", "-c", script
        )
        assert done.returncode == 0, done.stderr[:300]

    def start_keycloak(self) -> Keycloak:
        folder = self.tmp / "keycloak"
        folder.mkdir()
        ca_pem, certificate, key = make_certificates(folder, "localhost")
        trust = [folder / "kc-ca.pem"]
        trust[0].write_text(ca_pem, encoding="utf-8")
        if self.ldap_ca:
            trust.append(folder / "ldap-ca.pem")
            trust[1].write_text(self.ldap_ca, encoding="utf-8")
        for path in (certificate, key, *trust):
            path.chmod(0o644)
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        self.base = f"https://localhost:{port}"
        password = secrets.token_urlsafe(24)
        env_file = folder / "keycloak.env"
        env_file.write_text(
            f"KC_BOOTSTRAP_ADMIN_USERNAME=setup\nKC_BOOTSTRAP_ADMIN_PASSWORD={password}\n",
            encoding="utf-8",
        )
        env_file.chmod(0o600)
        self.keycloak_name = PREFIX + secrets.token_hex(4)
        started = docker(
            "run", "--detach", "--pull", "never", "--name", self.keycloak_name,
            "--network", self.network, "--memory", "4g", "--memory-swap", "4g",
            "--publish", f"127.0.0.1:{port}:{port}",
            "--env-file", str(env_file),
            "--volume", f"{certificate}:/tls/server.pem:ro",
            "--volume", f"{key}:/tls/server.key:ro",
            *[a for i, p in enumerate(trust) for a in ("--volume", f"{p}:/tls/trust{i}.pem:ro")],
            self.images["keycloak"], "start-dev",
            f"--https-port={port}",
            "--https-certificate-file=/tls/server.pem",
            "--https-certificate-key-file=/tls/server.key",
            "--truststore-paths=" + ",".join(f"/tls/trust{i}.pem" for i in range(len(trust))),
            f"--hostname={self.base}",
        )  # fmt: skip
        assert started.returncode == 0, started.stderr
        self.names.append(self.keycloak_name)
        probe_http = Http(ca_pem)
        deadline = time.monotonic() + STARTUP_S
        while time.monotonic() < deadline:
            try:
                if probe_http.send("GET", f"{self.base}/realms/master")[0] == 200:
                    self.keycloak = Keycloak(self.base, ca_pem, password)
                    return self.keycloak
            except OSError:
                pass
            time.sleep(2)
        pytest.fail(
            "Keycloak did not start: " + docker("logs", "--tail", "40", self.keycloak_name).stdout
        )

    def address(self, name: str) -> str:
        """The container's address on the run's network."""
        answer = docker(
            "inspect",
            "--format",
            f'{{{{(index .NetworkSettings.Networks "{self.network}").IPAddress}}}}',
            name,
        )
        return answer.stdout.strip()

    def published_ports(self, name: str) -> str:
        return docker("port", name).stdout.strip()

    def remove(self) -> None:
        for name in self.names:
            docker("rm", "--force", "--volumes", name)
        docker("network", "rm", self.network)


def make_stack(tmp_path: Path) -> Stack:
    """The stack for one test, or a skip when the opt-in or an image is missing."""
    if os.environ.get("RAGON_KEYCLOAK_CONTAINER_TESTS") != "1":
        pytest.skip("set RAGON_KEYCLOAK_CONTAINER_TESTS=1 to run the throwaway Keycloak")
    if not shutil.which("docker"):
        pytest.skip("docker is not here")
    bundle = os.environ.get("RAGON_KEYCLOAK_BUNDLE")
    ids: dict[str, str] = {}
    if bundle and (Path(bundle) / "bundle.json").exists():
        ids = json.loads((Path(bundle) / "bundle.json").read_text(encoding="utf-8"))["ids"]
    stack = Stack(tmp_path, dict(ids))
    if stack.missing():
        pytest.skip(
            "pinned images missing or not the pin: "
            + ", ".join(stack.missing())
            + " (scripts/enterprise_auth_images.py load <folder>)"
        )
    docker("network", "create", stack.network)
    return stack
