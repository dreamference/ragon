"""Private NetBird fixture for CR-27. Only status codes and case verdicts leave the rig."""

# The executable emits receipts and compares literal HTTP and OAuth protocol values.
# ruff: noqa: PLR2004, T201

import base64
import hashlib
import http.client
import json
import logging
import os
import re
import secrets
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import tarfile
import tempfile
import time
from contextlib import closing
from datetime import datetime, timedelta
from email.utils import parsedate_to_datetime
from html.parser import HTMLParser
from http.cookies import SimpleCookie
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urljoin, urlsplit

from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_settings import (
    CLIENT_ARCHIVES,
    CLIENT_URL,
    NETBIRD_VERSION,
    RELAY_IMAGES,
    RELAY_PORT,
    SERVER_IMAGE,
    STUN_PORT,
    RemoteSettings,
)

HOST = "control.test"
ORIGIN = f"https://{HOST}:443"
ISSUER = f"{ORIGIN}/oauth2"
REDIRECT = "http://localhost:53000/"
CLIENT = "netbird-dashboard"
EMAIL = "owner@proof.invalid"
DOCKER = ("docker", "--host=unix:///var/run/docker.sock")
UID = f"{os.getuid()}:{os.getgid()}"
FULL_ID = re.compile(r"[0-9a-f]{64}")
REDIRECT_CODES = (302, 303, 307)
MIN_FREE_BYTES = 20 * 1024**3


class ProofError(Exception):
    """Carries a status or stage name, without response bodies or credentials."""


def require(condition, message):
    """Stop the fixture on an unexpected response."""
    if not condition:
        raise ProofError(message)


def command(*args, data=None, check=True, timeout=30):
    """Capture both output streams and report only a safe failure summary."""
    result = subprocess.run(args, input=data, capture_output=True, timeout=timeout, check=False)
    if check and result.returncode:
        raise ProofError(f"{Path(args[0]).name} {args[1]} exited {result.returncode}")
    return result


def docker(*args, **kwargs):
    """Call the selected host's local Docker daemon."""
    check = kwargs.pop("check", True)
    result = command(*DOCKER, *args, check=False, **kwargs)
    require(not check or result.returncode == 0, f"docker {args[0]} exited {result.returncode}")
    return result


def eventually(label, probe, seconds=75):
    """Wait for an observable fixture condition within its deadline."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := probe():
            return result
        time.sleep(2)
    raise ProofError(f"timed out waiting for {label}")


class Fixture:
    """Own the Docker objects and temporary files for a single proof."""

    def __init__(self, path):
        """Allocate the fixture paths and object IDs."""
        self.path = path
        self.name = f"s12a-{secrets.token_hex(8)}"
        self.container_count = 0
        self.containers = []
        self.network = None
        self.prime_network = None
        self.clock_image = None
        self.control = None
        self.ip = None
        self.rust = None
        self.server = path / "server"
        (self.server / "data").mkdir(parents=True)
        self.ca = self.server / "ca.crt"
        self.key = self.server / "tls.key"
        self.tls = None

    def close(self):
        """Remove only the objects this fixture created."""
        failed = []
        for container in reversed(self.containers):
            if docker("rm", "-f", container, check=False).returncode:
                failed.append("container")
        if self.network and docker("network", "rm", self.network, check=False).returncode:
            failed.append("network")
        if (
            self.prime_network
            and docker("network", "rm", self.prime_network, check=False).returncode
        ):
            failed.append("geolocation network")
        if self.clock_image and docker("image", "rm", self.clock_image, check=False).returncode:
            failed.append("clock image")
        require(not failed, f"cleanup failed for {', '.join(failed)}")

    def add(self, *args, network=None):
        """Record the full container ID before starting it."""
        self.container_count += 1
        name = f"{self.name}-{self.container_count}"
        container = (
            docker(
                "create",
                "--name",
                name,
                "--network",
                network or self.network,
                "--log-driver",
                "local",
                *args,
            )
            .stdout.decode()
            .strip()
        )
        require(FULL_ID.fullmatch(container), "Docker did not return a full container ID")
        self.containers.append(container)
        docker("start", container)
        return container

    def prepare(self):
        """Fetch and verify the shipped artifact pins and build fixture tools."""
        self.prepare_tls()
        docker_root = docker("info", "--format", "{{.DockerRootDir}}").stdout.decode().strip()
        require(docker_root, "Docker did not report its storage directory")
        for image in (SERVER_IMAGE, RELAY_IMAGES["amd64"], "alpine:3.24"):
            self.check_disk(docker_root)
            docker("pull", image, timeout=180)
        archive = self.path / "client.tar.gz"
        command(
            "curl",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-time",
            "120",
            "--output",
            str(archive),
            CLIENT_URL.format(version=NETBIRD_VERSION, arch="amd64"),
            timeout=125,
        )
        require(
            hashlib.sha256(archive.read_bytes()).hexdigest() == CLIENT_ARCHIVES["amd64"],
            "shipped client archive checksum mismatch",
        )
        with tarfile.open(archive, "r:gz") as bundle:
            members = [
                member
                for member in bundle
                if member.isfile() and Path(member.name).name == "netbird"
            ]
            require(len(members) == 1, "shipped archive has no unique client")
            with (
                bundle.extractfile(members[0]) as binary,
                (self.path / "netbird").open("wb") as target,
            ):
                shutil.copyfileobj(binary, target)
        (self.path / "netbird").chmod(0o755)
        archive.unlink()
        self.check_disk(docker_root)
        self.build_clock_image()
        self.build_rust()
        network = docker("network", "create", "--internal", self.name).stdout.decode().strip()
        require(FULL_ID.fullmatch(network), "Docker did not return a full network ID")
        self.network = network

    def check_disk(self, docker_root):
        """Keep pulls off the host when either fixture filesystem is low on space."""
        for directory in (Path(docker_root), self.path):
            require(shutil.disk_usage(directory).free >= MIN_FREE_BYTES, "less than 20 GiB free")

    def prepare_tls(self):
        """Issue a TLS leaf for both private endpoints from a disposable fixture CA."""
        ca_key = self.path / "ca.key"
        request = self.path / "tls.csr"
        extensions = self.path / "tls.ext"
        extensions.write_text(
            "basicConstraints=critical,CA:FALSE\n"
            "extendedKeyUsage=serverAuth\n"
            f"subjectAltName=DNS:{HOST},DNS:relay.test\n"
        )
        command(
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "7",
            "-subj",
            "/CN=Token proof fixture CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-keyout",
            str(ca_key),
            "-out",
            str(self.ca),
        )
        command(
            "openssl",
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            f"/CN={HOST}",
            "-keyout",
            str(self.key),
            "-out",
            str(request),
        )
        command(
            "openssl",
            "x509",
            "-req",
            "-in",
            str(request),
            "-CA",
            str(self.ca),
            "-CAkey",
            str(ca_key),
            "-set_serial",
            "1",
            "-days",
            "7",
            "-extfile",
            str(extensions),
            "-out",
            str(self.server / "tls.crt"),
        )
        self.tls = ssl.create_default_context(cafile=str(self.ca))

    def build_clock_image(self):
        """Derive a fixture image with a process-local wall clock."""
        context = self.path / "clock"
        context.mkdir()
        (context / "Dockerfile").write_text(
            f"FROM {SERVER_IMAGE}\nLABEL local.token-proof={self.name}\n"
            "RUN apt-get update && apt-get install -y --no-install-recommends "
            "qemu-user libfaketime && rm -rf /var/lib/apt/lists/*\n"
            "COPY clock.sh /clock.sh\n"
        )
        clock = context / "clock.sh"
        clock.write_text(
            "#!/bin/sh\n"
            "export LD_PRELOAD=/usr/lib/x86_64-linux-gnu/faketime/libfaketime.so.1\n"
            "export FAKETIME=+25h FAKETIME_DONT_FAKE_MONOTONIC=1\n"
            'exec /usr/bin/qemu-x86_64 /go/bin/netbird-server "$@"\n'
        )
        clock.chmod(0o555)
        id_file = self.path / "clock-id"
        # BuildKit writes the immutable ID to its receipt. A unique tag keeps the image
        # addressable on daemons using the containerd image store.
        try:
            docker(
                "build",
                "--iidfile",
                str(id_file),
                "-t",
                f"{self.name}-clock",
                str(context),
                timeout=600,
            )
        finally:
            if id_file.exists():
                image = id_file.read_text().strip().removeprefix("sha256:")
                require(FULL_ID.fullmatch(image), "Docker did not record a full clock image ID")
                self.clock_image = f"sha256:{image}"

    def build_rust(self):
        """Compile the standalone Rust HTTPS transport."""
        source = self.path / "rust"
        source.mkdir()
        for name in ("Cargo.toml", "http.rs"):
            shutil.copyfile(Path(__file__).with_name(name), source / name)
        cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
        compile_args = [
            "env",
            "CARGO_INCREMENTAL=0",
            cargo,
            "build",
            "--manifest-path",
            str(source / "Cargo.toml"),
            "-j",
            "4",
            "--target-dir",
            str(source / "target"),
        ]
        if sccache := shutil.which("sccache"):
            compile_args.insert(2, f"RUSTC_WRAPPER={sccache}")
        lock = Path.home() / "work/build/heavy.lock"
        if lock.parent.is_dir():
            compile_args = [
                "flock",
                "-w",
                "600",
                str(lock),
                "systemd-run",
                "--user",
                "--scope",
                "--quiet",
                "-p",
                "MemoryMax=24G",
                "-p",
                "MemorySwapMax=0",
                "-p",
                "CPUWeight=20",
                "nice",
                "-n",
                "10",
                *compile_args,
            ]
        command(*compile_args, timeout=900)
        self.rust = source / "target/debug/token-proof-http"

    def configure(self):
        """Render the product configuration with isolated relay addresses."""
        secret = secrets.token_urlsafe(32)
        store_key = base64.b64encode(secrets.token_bytes(32)).decode()
        config = RemoteControlPlane.render_config(HOST, secret, store_key)
        config = config.replace(f"stun:{HOST}:{STUN_PORT}", f"stun:relay.test:{STUN_PORT}")
        config = config.replace(f"rels://{HOST}:{RELAY_PORT}", f"rels://relay.test:{RELAY_PORT}")
        (self.server / "config.yaml").write_text(config)
        relay_env = self.path / "relay.env"
        relay_env.write_text(f"NB_AUTH_SECRET={secret}\n")
        self.add(
            "--network-alias",
            "relay.test",
            "--user",
            UID,
            "--memory",
            "256m",
            "--env-file",
            str(relay_env),
            "-v",
            f"{self.server}:/nb:ro",
            RELAY_IMAGES["amd64"],
            "--listen-address",
            f":{RELAY_PORT}",
            "--exposed-address",
            f"rels://relay.test:{RELAY_PORT}",
            "--tls-cert-file",
            "/nb/tls.crt",
            "--tls-key-file",
            "/nb/tls.key",
            "--enable-stun",
            "--stun-ports",
            str(STUN_PORT),
        )

    def prime_geolocation(self, ready):
        """Mirror the product's unpublished, temporary GeoLite download stage."""
        network = docker("network", "create", f"{self.name}-geo").stdout.decode().strip()
        require(FULL_ID.fullmatch(network), "Docker did not return a full geolocation network ID")
        self.prime_network = network
        self.control = self.add(
            "--user",
            UID,
            "--memory",
            "768m",
            "-v",
            f"{self.server}:/nb",
            SERVER_IMAGE,
            "--config",
            "/nb/config.yaml",
            network=network,
        )

        def downloaded():
            self.require_running(self.control, "geolocation preparation")
            return ready()

        eventually("the product's GeoLite data files", downloaded, seconds=180)
        self.stop_control()
        docker("network", "rm", self.prime_network)
        self.prime_network = None

    def start_control(self, *, first=False, clock=False):
        """Start the pinned server and wait for its instance endpoint."""
        args = [
            "--network-alias",
            HOST,
            "--user",
            UID,
            "--memory",
            "768m",
            "-e",
            "SSL_CERT_FILE=/nb/ca.crt",
            "-v",
            f"{self.server}:/nb",
        ]
        if first:
            args += ["-e", "NB_SETUP_PAT_ENABLED=true"]
        if clock:
            args += ["--entrypoint", "/bin/sh", self.clock_image, "/clock.sh"]
        else:
            args += [SERVER_IMAGE]
        self.control = self.add(*args, "--config", "/nb/config.yaml")
        self.ip = (
            docker(
                "inspect",
                "-f",
                "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
                self.control,
            )
            .stdout.decode()
            .strip()
        )

        def ready():
            self.require_running(self.control, "control plane")
            try:
                status, _, text = self.http("Python", "GET", "/api/instance")
                return status == 200 and json.loads(text)["setup_required"] == first
            except (OSError, http.client.HTTPException):
                return False

        eventually("control plane", ready)

    def require_running(self, container, stage):
        """Detect a stopped fixture container without revealing its logs."""
        state = docker("inspect", "-f", "{{.State.Status}}:{{.State.ExitCode}}", container)
        status = state.stdout.decode().strip()
        if status == "running:0":
            return
        logs = docker("logs", "--tail", "30", container, check=False)
        captured = (logs.stdout + logs.stderr).decode(errors="replace").lower()
        symptoms = [
            symptom
            for symptom in (
                "permission denied",
                "connection refused",
                "no such host",
                "no such file",
                "certificate",
                "database",
                "configure",
                "panic",
                "address already in use",
                "network is unreachable",
                "unsupported",
                "timed out",
            )
            if symptom in captured
        ]
        require(False, f"{stage} stopped ({status}); matched diagnostics: {', '.join(symptoms)}")

    def stop_control(self):
        """Stop the server cleanly before copying SQLite data."""
        docker("stop", "-t", "15", self.control, timeout=22)
        docker("rm", self.control)
        self.containers.remove(self.control)
        self.control = None

    def http(self, client, method, path, headers=(), body=None):
        """Send a single same-origin request with TLS verification and no auto-redirect."""
        target = urljoin(ORIGIN, path)
        url = urlsplit(target)
        require(
            url.scheme == "https" and url.hostname == HOST and (url.port or 443) == 443,
            "redirect escaped the private issuer",
        )
        if client == "Rust":
            receipt = command(
                str(self.rust),
                self.ip,
                str(self.ca),
                data=json.dumps(
                    {"method": method, "url": target, "headers": headers, "body": body}
                ).encode(),
                timeout=12,
            )
            return json.loads(receipt.stdout)
        connection = http.client.HTTPSConnection(HOST, context=self.tls, timeout=8)
        connection.sock = self.tls.wrap_socket(
            socket.create_connection((self.ip, 443), timeout=8), server_hostname=HOST
        )
        with closing(connection):
            relative = url.path + (f"?{url.query}" if url.query else "")
            connection.request(method, relative, body=body, headers=dict(headers))
            response = connection.getresponse()
            return response.status, response.getheaders(), response.read().decode()

    def api(self, client, method, path, *, token=None, data=None):
        """Decode one management API response without logging its body."""
        headers = [("Accept", "application/json")]
        if token:
            headers.append(("Authorization", token))
        if data is not None:
            headers.append(("Content-Type", "application/json"))
        status, _, raw = self.http(
            client, method, path, headers, json.dumps(data) if data is not None else None
        )
        return status, json.loads(raw) if raw else None

    def join(self, name, key):
        """Join one stand-in with a one-time key held in a private file."""
        key_file = self.path / f"{name}.key"
        key_file.write_text(key)
        container = self.add(
            "--hostname",
            name,
            "--cap-add",
            "NET_ADMIN",
            "--device",
            "/dev/net/tun",
            "--memory",
            "256m",
            "-e",
            "SSL_CERT_FILE=/ca.crt",
            "-e",
            "NB_DISABLE_DNS=true",
            "-v",
            f"{self.ca}:/ca.crt:ro",
            "-v",
            f"{self.path / 'netbird'}:/netbird:ro",
            "-v",
            f"{key_file}:/setup.key:ro",
            "--entrypoint",
            "/netbird",
            "alpine:3.24",
            "service",
            "run",
        )
        eventually(
            f"{name} daemon",
            lambda: (
                docker(
                    "exec", container, "test", "-S", "/var/run/netbird.sock", check=False
                ).returncode
                == 0
            ),
        )
        docker(
            "exec",
            container,
            "/netbird",
            "up",
            "--management-url",
            ORIGIN,
            "--setup-key-file",
            "/setup.key",
            "--disable-dns",
            timeout=45,
        )
        key_file.unlink()
        return container


class LoginForm(HTMLParser):
    """Extract the action of the local password form."""

    def __init__(self, html):
        """Allocate the fixture paths and object IDs."""
        super().__init__()
        self.action = None
        self.form = None
        self.feed(html)

    def handle_starttag(self, tag, attrs):
        """Record the form action only when a password field belongs to it."""
        values = dict(attrs)
        if tag == "form" and values.get("method", "").lower() == "post":
            self.form = values.get("action")
        if tag == "input" and values.get("name") == "password":
            self.action = self.form

    def handle_endtag(self, tag):
        """Clear the active form when it closes."""
        if tag == "form":
            self.form = None


def pkce(fixture, client, password):  # noqa: C901
    """Try the direct grant and then perform a fresh local authorization-code flow."""
    cookies = SimpleCookie()

    def request(method, path, fields=None):
        headers = []
        if cookies:
            headers.append(
                (
                    "Cookie",
                    "; ".join(f"{key}={value.coded_value}" for key, value in cookies.items()),
                )
            )
        if fields is not None:
            headers.append(("Content-Type", "application/x-www-form-urlencoded"))
        status, response_headers, text = fixture.http(
            client, method, path, headers, urlencode(fields) if fields is not None else None
        )
        for name, value in response_headers:
            if name.lower() == "set-cookie":
                cookies.load(value)
        return status, response_headers, text

    def form(path, fields):
        return request("POST", path, fields)

    status, _, text = request("GET", f"{ISSUER}/.well-known/openid-configuration")
    require(status == 200, f"{client} discovery returned HTTP {status}")
    metadata = json.loads(text)
    require(metadata["issuer"] == ISSUER, "unexpected issuer in discovery")

    status, _, text = form(
        metadata["token_endpoint"],
        {
            "grant_type": "password",
            "client_id": CLIENT,
            "username": EMAIL,
            "password": password,
            "scope": "openid",
        },
    )
    require(
        status == 400 and json.loads(text).get("error") == "unsupported_grant_type",
        f"{client} direct password grant response differed from the bundled Dex configuration (HTTP {status})",
    )

    state = secrets.token_urlsafe(24)
    verifier = secrets.token_urlsafe(48)
    challenge = (
        base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    )
    fields = {
        "client_id": CLIENT,
        "redirect_uri": REDIRECT,
        "response_type": "code",
        "scope": "openid email profile",
        "state": state,
        "code_challenge": challenge,
        "code_challenge_method": "S256",
    }
    path = metadata["authorization_endpoint"] + "?" + urlencode(fields)
    logged_in = False
    for _ in range(10):
        status, headers, text = request("GET", path)
        if status == 200:
            action = LoginForm(text).action
            require(action and not logged_in, f"{client} saw an unexpected authorization form")
            path = urljoin(urljoin(ORIGIN, path), action)
            status, headers, _ = form(path, {"login": EMAIL, "password": password})
            logged_in = True
        require(status in REDIRECT_CODES, f"{client} authorization returned HTTP {status}")
        location = next((value for name, value in headers if name.lower() == "location"), None)
        require(location, f"{client} authorization redirect has no location")
        path = urljoin(urljoin(ORIGIN, path), location)
        callback = urlsplit(path)
        if f"{callback.scheme}://{callback.netloc}{callback.path}" != REDIRECT:
            continue
        query = parse_qs(callback.query)
        require(query.get("state") == [state], f"{client} callback state mismatch")
        if query.get("error") == ["access_denied"]:
            return None
        require(
            logged_in and len(query.get("code", [])) == 1, f"{client} callback has no fresh code"
        )
        status, _, text = form(
            metadata["token_endpoint"],
            {
                "grant_type": "authorization_code",
                "client_id": CLIENT,
                "redirect_uri": REDIRECT,
                "code_verifier": verifier,
                "code": query["code"][0],
            },
        )
        require(status == 200, f"{client} code exchange returned HTTP {status}")
        return "Bearer " + json.loads(text)["access_token"]
    raise ProofError(f"{client} authorization exceeded the redirect limit")


def checked_api(fixture, client, method, path, **kwargs):
    """Require success for a management operation used by the fixture."""
    status, body = fixture.api(client, method, path, **kwargs)
    require(status == 200, f"{client} {method} {path.rsplit('/', 1)[-1]} returned HTTP {status}")
    return body


def mint(fixture, client, auth, user_id, days, name):
    """Create a fixture PAT with an explicit lifetime."""
    return checked_api(
        fixture,
        client,
        "POST",
        f"/api/users/{user_id}/tokens",
        token=auth,
        data={"name": name, "expires_in": days},
    )


def peer_state(fixture, client, auth):
    """Read the management identities and connection state of the peers."""
    rows = checked_api(fixture, client, "GET", "/api/peers", token=auth)
    return {peer["hostname"]: (peer["id"], peer["ip"], peer["connected"]) for peer in rows}


def peers_reachable(fixture, client, auth, sender, expected=None):
    """Verify the original peer identities and an overlay ping."""

    def connected():
        peers = peer_state(fixture, client, auth)
        if set(peers) == {"standin-node", "standin-device"} and all(
            connected for _, _, connected in peers.values()
        ):
            return {name: (pid, ip) for name, (pid, ip, _) in peers.items()}
        return None

    actual = eventually("both previously enrolled peers", connected)
    require(expected is None or actual == expected, "peer IDs or overlay addresses changed")
    device_ip = actual["standin-device"][1]
    eventually(
        "overlay ping from stand-in node to stand-in device",
        lambda: (
            docker("exec", sender, "ping", "-c", "1", "-W", "2", device_ip, check=False).returncode
            == 0
        ),
    )
    return actual


def parse_time(value):
    """Read an issuer timestamp with its UTC offset."""
    return datetime.fromisoformat(value.replace("Z", "+00:00"))


def pat(result):
    """Build the authorization header for a PAT receipt."""
    return "Token " + result["plain_token"]


def require_rejected(fixture, client, auth, expected):
    """Verify that the old PAT can no longer read the peer list."""
    status, _ = fixture.api(client, "GET", "/api/peers", token=auth)
    require(
        status == expected,
        f"{client} stale management token returned HTTP {status}, expected {expected}",
    )


def recover(fixture, case, stale, sender, expected, fallback):
    """Prove password-only recovery and peer continuity through both transports."""
    outcomes = []
    stale_status = 401 if case == "expired" else 404
    for client in ("Python", "Rust"):
        require_rejected(fixture, client, stale, stale_status)
        password = RemoteSettings.path("owner-password").read_text().strip()
        jwt = pkce(fixture, client, password)
        denial = "authorization callback denied access"
        if jwt:
            owners = checked_api(fixture, client, "GET", "/api/users", token=jwt)
            (user_id,) = [owner["id"] for owner in owners if owner["role"] == "owner"]
            status, new = fixture.api(
                client,
                "POST",
                f"/api/users/{user_id}/tokens",
                token=jwt,
                data={"name": f"recovered-{case}-{client}", "expires_in": 365},
            )
            require(
                status in (200, 401, 403), f"{client} PAT request returned unexpected HTTP {status}"
            )
            denial = f"PAT issuance returned HTTP {status}" if status != 200 else None
        if denial:
            peers_reachable(fixture, client, fallback, sender, expected)
            print(
                f"{case} {client}: old HTTP {stale_status}; password grant rejected; "
                f"{denial}; same joined peer reachable",
                flush=True,
            )
            outcomes.append(False)
            continue
        metadata = new["personal_access_token"]
        lifetime = parse_time(metadata["expiration_date"]) - parse_time(metadata["created_at"])
        require(lifetime == timedelta(days=365), "new PAT did not receive a 365-day lifetime")
        peers_reachable(fixture, client, pat(new), sender, expected)
        print(
            f"{case} {client}: old HTTP {stale_status}; password grant rejected; "
            "PKCE and new PAT HTTP 200; same joined peer reachable",
            flush=True,
        )
        outcomes.append(True)
    require(outcomes[0] == outcomes[1], f"{case}: Python and Rust disagreed")
    return outcomes[0]


def run(fixture):  # noqa: PLR0915
    """Run the three independent loss scenarios against the fixture."""

    class Setup(RemoteControlPlane):
        @classmethod
        def _request(cls, dns_name, method, path, body=None, token=None):
            return fixture.api(
                "Python", method, path, data=body, token=f"Token {token}" if token else None
            )

    RemoteSettings.folder = classmethod(lambda cls: fixture.path)
    fixture.prepare()
    print("prepared pinned server, relay and client plus both HTTP transports", flush=True)
    fixture.configure()
    fixture.prime_geolocation(Setup.geolocation_ready)
    fixture.start_control(first=True)
    bootstrap_pat = Setup.bootstrap(HOST, "proof")
    require(bootstrap_pat, "product bootstrap failed")
    admin = f"Token {bootstrap_pat}"
    owners = checked_api(fixture, "Python", "GET", "/api/users", token=admin)
    (user_id,) = [owner["id"] for owner in owners if owner["role"] == "owner"]
    for name in ("standin-node", "standin-device"):
        key = Setup.setup_key(HOST, bootstrap_pat, name)
        require(key, "product setup-key issuance failed")
        peer = fixture.join(name, key)
        if name == "standin-node":
            sender = peer
    expected = peers_reachable(fixture, "Python", admin, sender)
    print("product setup completed and overlay ping passed for both fixture peers", flush=True)

    backup_token = mint(fixture, "Python", admin, user_id, 365, "old-node-backup")
    backup = fixture.path / "backup"
    backup.mkdir()
    RemoteSettings.write_private("admin-token", backup_token["plain_token"] + "\n")
    shutil.copyfile(RemoteSettings.path("admin-token"), backup / "admin-token")
    checked_api(
        fixture,
        "Python",
        "DELETE",
        f"/api/users/{user_id}/tokens/{backup_token['personal_access_token']['id']}",
        token=admin,
    )
    fixture.stop_control()
    shutil.copytree(fixture.server / "data", backup / "data")
    fixture.start_control()
    peers_reachable(fixture, "Python", admin, sender, expected)

    deleted = mint(fixture, "Python", admin, user_id, 365, "delete-case")
    checked_api(fixture, "Python", "GET", "/api/peers", token=pat(deleted))
    checked_api(
        fixture,
        "Python",
        "DELETE",
        f"/api/users/{user_id}/tokens/{deleted['personal_access_token']['id']}",
        token=admin,
    )
    outcomes = [recover(fixture, "deleted", pat(deleted), sender, expected, admin)]

    short = mint(fixture, "Python", admin, user_id, 1, "expiry-case")
    short_meta = short["personal_access_token"]
    checked_api(fixture, "Python", "GET", "/api/peers", token=pat(short))
    fixture.stop_control()
    fixture.start_control(clock=True)
    _, headers, _ = fixture.http("Python", "GET", "/api/instance")
    now = parsedate_to_datetime(next(value for name, value in headers if name.lower() == "date"))
    expiry = parse_time(short_meta["expiration_date"])
    require(now > expiry, "the control-plane clock did not pass the one-day PAT expiry")
    live_short = checked_api(fixture, "Python", "GET", f"/api/users/{user_id}/tokens", token=admin)
    require(
        any(row["id"] == short_meta["id"] for row in live_short),
        "expired PAT was removed from the store",
    )
    outcomes.append(recover(fixture, "expired", pat(short), sender, expected, admin))

    later = mint(fixture, "Python", admin, user_id, 365, "post-backup-marker")
    checked_api(fixture, "Python", "GET", "/api/peers", token=pat(later))
    RemoteSettings.write_private("admin-token", later["plain_token"] + "\n")
    fixture.stop_control()
    shutil.rmtree(fixture.server / "data")
    shutil.copytree(backup / "data", fixture.server / "data")
    RemoteSettings.write_private("admin-token", (backup / "admin-token").read_text())
    fixture.start_control()
    require_rejected(fixture, "Python", pat(later), 404)
    restored = "Token " + RemoteSettings.path("admin-token").read_text().strip()
    outcomes.append(recover(fixture, "restored", restored, sender, expected, admin))
    return all(outcomes)


def main():
    """Run the fixture, clean up, and emit the proof result."""

    def interrupted(signum, _frame):
        raise ProofError(f"interrupted by signal {signum}")

    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    logging.disable(logging.CRITICAL)
    try:
        with tempfile.TemporaryDirectory(prefix="s12a-7206-") as directory:
            fixture = Fixture(Path(directory))
            try:
                result = run(fixture)
            finally:
                fixture.close()
        print("cleanup: containers, network and temporary files removed by fixture", flush=True)
        print(f"ANSWER issue=7206 {'YES' if result else 'NO'}", flush=True)
        return 0 if result else 1
    except ProofError as error:
        print(f"proof incomplete: {error}", file=sys.stderr)
    except Exception as error:  # noqa: BLE001
        # File names, response bodies, command arguments and exception messages can carry secrets.
        print(f"proof incomplete: {type(error).__name__}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
