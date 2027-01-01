"""The public door's test rig: a relay box, a primary, an authority and a client, in containers.

The path under test is the product's own: the client reaches port 443 of the box, whose haproxy reads
the server name and passes the traffic through the primary's reverse ssh tunnel to the public listener
of `ragon web serve`, which alone holds the certificate. All of it exists over IPv4 and over IPv6. The
client's firewall lets out TCP 443 and lookups at the rig's name server, and nothing else.

A test file uses it in three lines:

    from public_door_rig import PUBLIC_DOOR, public_door  # noqa: F401
    pytestmark = PUBLIC_DOOR
    def test_page(public_door): assert public_door.page(public_door.client).status == 200

The tests run with RAGON_PUBLIC_DOOR_RIG=1 on a Linux machine with Docker, after
`python tests/public_door_rig.py image` has built the two images; RAGON_E2E_WEB_BIN names the web
crate's `serve` example (desktop/electron/e2e/real/build-web.sh builds it). With the switch set,
anything missing is a failure; without it every test is skipped at the mark, and a file without the
mark at the fixture.

What is the product's here: the honest box runs the exact text of `RemotePublicRoute.haproxy_config`,
the sshd settings and the tunnel key's line of the product; the primary runs the product's tunnel
command, its ACME client, its certificate store and the built web service.

What is not, and what a test of this rig therefore cannot show:

- The box's `setup_script` does not run. haproxy, sshd, the tunnel and the web service are plain
  processes, not installed units; the tunnel is tried again after 0.2 s, not 10 s.
- The box's log is written by socat. The relay and STUN are listeners that answer with a greeting.
- The machines are containers of one image with the tools of every part in it (the authority has its
  own, which alone holds Pebble and its keys). Files of a box here are no inventory of a real one.
- The authority is Pebble with an own check of the CAA records (caa.go). It never takes an
  earlier proof again (the real one may): every order here meets the records. Certificate,
  permission and account are made by the product's classes called directly, on the staging side,
  with short waits.
- Every key is made for one rig and written into place; no `enable` creates or hands over any.
- The clock moves only for programs started with `clock_env`: the web service and primary.py's
  commands. The model, the tunnel and every other machine keep the real time.
- The model is the test suite's stand-in.
- `box_orders_certificate` runs the box without its port 80 frontend; `box_opens_traffic` and
  `box_lies` with headers end TLS on the box; `box_lies` with an address sets the source address.
  The product's configuration comes back after each. `primary_hears` replaces the web service.

Every container and network is created by tests/fixtures/public_door/keeper.py, a process that
outlives the test run and removes what it created, by its full ids. If the keeper is killed as well,
its record (`ragon-pubdoor-*` in the temporary folder) names what is left, `keeper.py remove RECORD`
removes it, and the containers end by themselves after half an hour.
"""

import contextlib
import hashlib
import io
import json
import os
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from email.utils import parsedate_to_datetime
from pathlib import Path
from typing import Final, NamedTuple

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, ed25519
from cryptography.x509.oid import NameOID

from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_public_box_log import LOG_SOCKET
from dreamference.remote.remote_public_route import (
    NODE_PUBLIC_PORT,
    PUBLIC_HTTP_TUNNEL_PORT,
    PUBLIC_TUNNEL_PORT,
    RemotePublicRoute,
)
from dreamference.remote.remote_settings import BOX_PUBLIC_KEYS, RELAY_PORT, STUN_PORT

REPO: Final[Path] = Path(__file__).resolve().parent.parent
FIXTURES: Final[Path] = REPO / "tests" / "fixtures" / "public_door"
SWITCH: Final[str] = "RAGON_PUBLIC_DOOR_RIG"
WEB_BINARY: Final[str] = "RAGON_E2E_WEB_BIN"
# Leaves the client's firewall open: the firewall test must then fail.
OPEN_FIREWALL: Final[str] = "RAGON_PUBLIC_DOOR_OPEN_FIREWALL"
PREFIX: Final[str] = "ragon-pubdoor-test-"
LABEL: Final[str] = "ragon.pubdoor.rig"
# The Docker of this machine, whatever the caller's environment names.
DOCKER: Final[tuple[str, ...]] = ("docker", "--host=unix:///var/run/docker.sock")
# What the images are built from, and the images: stages of the Dockerfile.
IMAGE_FILES: Final[tuple[str, ...]] = ("Dockerfile", "caa.go", "caa_test.go")
MACHINE: Final[str] = "machine"
AUTHORITY: Final[str] = "authority"
NOT_ASKED: Final[str] = f"The public door's rig needs Docker on Linux; set {SWITCH}=1 to run it."
PUBLIC_DOOR: Final = [
    pytest.mark.public_door_containers,
    pytest.mark.skipif(os.environ.get(SWITCH) != "1", reason=NOT_ASKED),
]

CONTROL_NAME: Final[str] = "relay.rig.test"
PUBLIC_NAME: Final[str] = "home.rig.test"
AUTHORITY_NAME: Final[str] = "pebble"
DIRECTORY: Final[str] = f"https://{AUTHORITY_NAME}:14000/dir"
# The domain both names are in, and its one name server, which the authority asks too.
DOMAIN: Final[str] = "rig.test"
NAME_SERVER: Final[str] = f"ns.{DOMAIN}"
FAMILIES: Final[tuple[str, ...]] = ("ipv4", "ipv6")
RELAY_PORTS: Final[tuple[str, ...]] = (f"{RELAY_PORT}/tcp", f"{RELAY_PORT}/udp", f"{STUN_PORT}/udp")
# The safety net: a container whose test run was killed ends by itself.
LIFETIME_S: Final[int] = 1800
READY_S: Final[float] = 30.0
# A pcap file without a packet has this length.
PCAP_HEADER: Final[int] = 24
CLOCK: Final[str] = "/rig/clock"
TRUST: Final[str] = "/rig/trust.pem"
BOX_LOG: Final[str] = "/rig/connections.log"
# The public page's access log on the primary (`public_log::FOLDER` of ragon-rs/web).
PUBLIC_LOG: Final[str] = "/srv/primary/.local/state/dreamference/web-public"
# The root of the authority's own web server: on the authority, and its copy on box and primary.
PEBBLE_ROOT: Final[str] = "/opt/pebble/certs/pebble.minica.pem"
AUTHORITY_ROOT: Final[str] = "/rig/authority-root.pem"
NAME_SERVER_SETTINGS: Final[str] = f"""server:
    ip-address: 0.0.0.0
    ip-address: ::0
    username: ""
    zonesdir: "/rig"
    pidfile: ""
    xfrdfile: "/rig/xfrd.state"
    zonelistfile: "/rig/zone.list"
    server-count: 1
zone:
    name: "."
    zonefile: "root.zone"
zone:
    name: "{DOMAIN}"
    zonefile: "domain.zone"
"""
# The client's firewall in each family; IPv6 finds its neighbours with ICMP.
FIREWALL: Final[str] = """*filter
-A OUTPUT -o lo -j ACCEPT
{neighbours}-A OUTPUT -p tcp --dport 443 -j ACCEPT
-A OUTPUT -d {resolver} -p tcp --dport 53 -j ACCEPT
-A OUTPUT -d {resolver} -p udp --dport 53 -j ACCEPT
-A OUTPUT -p tcp -j REJECT --reject-with tcp-reset
-A OUTPUT -j REJECT
COMMIT
"""
NEIGHBOURS: Final[str] = (
    "-A OUTPUT -p icmpv6 --icmpv6-type neighbour-solicitation -j ACCEPT\n"
    "-A OUTPUT -p icmpv6 --icmpv6-type neighbour-advertisement -j ACCEPT\n"
)


class RigError(RuntimeError):
    """A part of the rig did not do what it was told."""


class Page(NamedTuple):
    """What one request through the public name got."""

    status: int
    url: str
    date: datetime
    leaf: x509.Certificate
    body: str

    @property
    def issuer(self) -> str:
        """Who signed the certificate."""
        return self.leaf.issuer.rfc4514_string()


def leaf_of(pem: bytes) -> x509.Certificate:
    """The first certificate of a chain."""
    return x509.load_pem_x509_certificates(pem)[0]


def docker(
    *words: str, data: bytes | None = None, check: bool = True, timeout: float = 60
) -> subprocess.CompletedProcess[bytes]:
    """One docker command; an error carries what docker said."""
    done = subprocess.run(
        [*DOCKER, *words], input=data, capture_output=True, timeout=timeout, check=False
    )
    if check and done.returncode != 0:
        said = (done.stderr or done.stdout).decode(errors="replace").strip()[-1500:]
        raise RigError(f"docker {' '.join(words[:12])} ended with {done.returncode}: {said}")
    return done


def wait_for(ready: Callable[[], bool], what: str, seconds: float = READY_S) -> None:
    """Ask until it is so; a part that is not ready in time is an error with its name."""
    end = time.monotonic() + seconds
    while not ready():
        if time.monotonic() > end:
            raise RigError(f"{what} was not ready in {seconds:g} s")
        time.sleep(0.05)


def image_tag(stage: str) -> str:
    """One of the two images of these files: another text has another tag."""
    text = b"".join((FIXTURES / name).read_bytes() for name in IMAGE_FILES)
    return f"ragon-pubdoor-rig:{stage}-{hashlib.sha256(text).hexdigest()[:16]}"


def build_image() -> None:
    """Build both images; the only step that needs the internet."""
    for stage in (MACHINE, AUTHORITY):
        words = ("build", "--target", stage, "--tag", image_tag(stage), str(FIXTURES))
        subprocess.run([*DOCKER, *words], check=True)


def missing() -> str | None:
    """What this machine lacks for the rig, in one sentence; None when it can run."""
    if sys.platform != "linux" or shutil.which("docker") is None:
        return "The public door's rig needs a Linux machine with Docker."
    if docker("version", check=False).returncode != 0:
        return "The public door's rig cannot reach Docker on this machine."
    images = (image_tag(MACHINE), image_tag(AUTHORITY))
    if docker("image", "inspect", *images, check=False).returncode != 0:
        return "The rig's images are not here: run `python tests/public_door_rig.py image` first."
    if not os.access(os.environ.get(WEB_BINARY, ""), os.X_OK):
        return f"{WEB_BINARY} does not name the built `serve` example of ragon-rs/web."
    return None


class Keeper:
    """The process that creates this rig's network and containers and outlives the test run."""

    PROGRAM: Final[tuple[str, ...]] = (sys.executable, "-I", str(FIXTURES / "keeper.py"))

    def __init__(self, rig: str) -> None:
        handle, self.record = tempfile.mkstemp(prefix=f"ragon-pubdoor-{rig}-")
        os.close(handle)
        self.process = subprocess.Popen(
            [*self.PROGRAM, "keep", self.record],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            # A signal to the test run must not end it.
            start_new_session=True,
        )

    def create(self, *wanted: tuple[str, list[str]]) -> list[str]:
        """Create networks and containers (kind, docker's words) side by side; their full ids."""
        assert self.process.stdin is not None and self.process.stdout is not None
        self.process.stdin.write(json.dumps(wanted) + "\n")
        self.process.stdin.flush()
        made = json.loads(self.process.stdout.readline() or '[{"error": "the keeper has ended"}]')
        errors = [one["error"] for one in made if "error" in one]
        if errors:
            raise RigError(f"docker did not create it: {errors}")
        return [one["id"] for one in made]

    def remove(self) -> None:
        """Remove what was created; a keeper that could not is followed by a second one."""
        with contextlib.suppress(BrokenPipeError):
            self.process.communicate()
        if self.process.returncode != 0 and Path(self.record).exists():
            again = subprocess.run([*self.PROGRAM, "remove", self.record], check=False)
            if again.returncode != 0:
                raise RigError(f"the rig could not remove what {self.record} names")


@dataclass(frozen=True)
class Process:
    """A program started in a part, with its pid file and its log there."""

    name: str

    @property
    def pid_file(self) -> str:
        return f"/rig/{self.name}.pid"

    @property
    def log_file(self) -> str:
        return f"/rig/{self.name}.log"


@dataclass
class Part:
    """One machine of the rig: a container with its addresses, and what a test can do on it."""

    name: str
    image: str = MACHINE
    # The full id of the running container.
    container: str = ""
    address: str = ""
    address6: str = ""
    user: str = "root"
    env: dict[str, str] = field(default_factory=dict)

    def at(self, family: str) -> str:
        """This machine's address of a family."""
        return {"ipv4": self.address, "ipv6": self.address6}[family]

    def run(
        self,
        *argv: str,
        data: bytes | None = None,
        user: str = "",
        env: dict[str, str] | None = None,
        check: bool = True,
        timeout: float = 60,
    ) -> subprocess.CompletedProcess[bytes]:
        """Run a program here to its end; tests/conftest.py allows a test this form alone."""
        settings = [f"--env={key}={value}" for key, value in {**self.env, **(env or {})}.items()]
        words = ["exec", "-i", f"--user={user or self.user}", *settings, self.container, *argv]
        return docker(*words, data=data, check=check, timeout=timeout)

    def start(self, name: str, *argv: str, env: dict[str, str] | None = None) -> Process:
        """Start a program that stays; `name` names its pid file and its log."""
        process = Process(name)
        script = 'log=$1 pid=$2; shift 2\nsetsid "$@" >"$log" 2>&1 </dev/null &\necho $! >"$pid"'
        self.run("sh", "-c", script, "sh", process.log_file, process.pid_file, *argv, env=env)
        return process

    def stop(self, process: Process) -> None:
        """End a program this part started, and wait until it has gone."""
        script = (
            'pid=$(cat "$1"); kill "$pid" 2>/dev/null || exit 0\n'
            'for _ in $(seq 100); do kill -0 "$pid" 2>/dev/null || exit 0; sleep 0.05; done\n'
            'kill -KILL "$pid"'
        )
        self.run("sh", "-c", script, "sh", process.pid_file, user="root")

    def log(self, process: Process) -> str:
        """What a program wrote so far."""
        return self.read(process.log_file).decode(errors="replace")

    def read(self, path: str) -> bytes:
        """A file of this part."""
        return self.run("cat", path, user="root").stdout

    def put(self, files: dict[str, tuple[str | bytes, int]]) -> None:
        """Write files (path: text and mode) owned by root; folders must be there or are made."""
        packed = io.BytesIO()
        with tarfile.open(fileobj=packed, mode="w") as archive:
            for path, (text, mode) in files.items():
                body = text.encode() if isinstance(text, str) else text
                entry = tarfile.TarInfo(path.lstrip("/"))
                entry.size, entry.mode, entry.mtime = len(body), mode, int(time.time())
                archive.addfile(entry, io.BytesIO(body))
        self.run("tar", "-xpf", "-", "-C", "/", data=packed.getvalue(), user="root")

    def probe(self, address: str, port: str) -> str:
        """Whether a stand-in of relay.py answers from here on `PORT/tcp` or `PORT/udp`."""
        done = self.run("python3", "/rig/relay.py", "probe", address, port)
        return done.stdout.decode().strip()


class RigCertificates:
    """The rig's own certificate authority, which the client trusts beside the ACME one (T-2)."""

    def __init__(self) -> None:
        self.key = ec.generate_private_key(ec.SECP256R1())
        self.name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "Rig second authority")])
        self.root = self._sign(self.name, self.key, x509.BasicConstraints(ca=True, path_length=0))

    def _sign(
        self,
        subject: x509.Name,
        key: ec.EllipticCurvePrivateKey,
        *extensions: x509.ExtensionType,
    ) -> x509.Certificate:
        now = datetime.now(UTC)
        builder = (
            x509.CertificateBuilder()
            .subject_name(subject)
            .issuer_name(self.name)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - timedelta(hours=1))
            .not_valid_after(now + timedelta(days=90))
        )
        for extension in extensions:
            builder = builder.add_extension(
                extension, critical=isinstance(extension, x509.BasicConstraints)
            )
        return builder.sign(self.key, hashes.SHA256())

    def root_pem(self) -> bytes:
        """The root, for a list of trusted authorities."""
        return self.root.public_bytes(serialization.Encoding.PEM)

    def issue(self, name: str) -> bytes:
        """A key and a certificate for `name`, in one PEM file as haproxy reads it."""
        key = ec.generate_private_key(ec.SECP256R1())
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
        leaf = self._sign(subject, key, x509.SubjectAlternativeName([x509.DNSName(name)]))
        private = key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
        return private + leaf.public_bytes(serialization.Encoding.PEM)


def ssh_pair() -> tuple[str, str]:
    """A throwaway ssh key: the private file and the public line."""
    key = ed25519.Ed25519PrivateKey.generate()
    private = key.private_bytes(
        serialization.Encoding.PEM,
        serialization.PrivateFormat.OpenSSH,
        serialization.NoEncryption(),
    )
    public = key.public_key().public_bytes(
        serialization.Encoding.OpenSSH, serialization.PublicFormat.OpenSSH
    )
    return private.decode(), public.decode()


class PublicDoorRig:
    """The four parts, started together and removed together."""

    def __init__(self) -> None:
        self.id = secrets.token_hex(6)
        self.network = PREFIX + self.id
        self.control_name, self.public_name = CONTROL_NAME, PUBLIC_NAME
        self._ahead = timedelta(0)
        self.box = Part(f"{self.network}-box")
        self.primary = Part(f"{self.network}-primary", user="primary")
        self.authority = Part(f"{self.network}-authority", image=AUTHORITY)
        self.client = Part(f"{self.network}-client", env={"SSL_CERT_FILE": TRUST})
        self.certificates = RigCertificates()
        self.route_secret = RemotePublicRoute.new_route_secret()
        self.model_url = ""
        self.seconds: dict[str, float] = {}
        self._keeper: Keeper | None = None
        self._web: Process | None = None
        self._haproxy: Process | None = None
        self._names: Process | None = None
        self._serial = 0

    @property
    def parts(self) -> tuple[Part, ...]:
        """Every machine of this rig."""
        return (self.box, self.primary, self.authority, self.client)

    # -- start and stop ---------------------------------------------------------------------------

    def start(self) -> "PublicDoorRig":
        """Start every part side by side; a failure removes what was started."""
        begun = time.monotonic()
        # A failed test shows this line: what was left behind is looked up by this name.
        sys.stdout.write(f"public door rig {self.id}\n")
        sys.stdout.flush()
        try:
            self._keeper = Keeper(self.id)
            self._machines(self._keeper)
            self._clock_in("containers", begun)
            self._together(
                self._start_authority, self._start_box, self._start_primary, self._start_client
            )
            self._clock_in("programs", begun)
            self._open_the_page()
            self._clock_in("page", begun)
        except BaseException:
            try:
                self._show_logs()
            finally:
                self.stop()
            raise
        sys.stdout.write(f"public door rig ready after {json.dumps(self.seconds)} s\n")
        sys.stdout.flush()
        return self

    def _show_logs(self) -> None:
        """What every part's programs said, for a start that failed."""
        for part in self.parts:
            if not part.container:
                continue
            with contextlib.suppress(RigError, subprocess.TimeoutExpired):
                said = part.run("sh", "-c", "tail -n 20 /rig/*.log", user="root", check=False)
                sys.stdout.write(f"--- {part.name}\n{said.stdout.decode(errors='replace')}\n")

    def _clock_in(self, step: str, begun: float) -> None:
        self.seconds[step] = round(time.monotonic() - begun, 2)

    @staticmethod
    def _together(*steps: Callable[[], object]) -> None:
        """Run the steps side by side; all have ended when the first error is raised."""
        with ThreadPoolExecutor(len(steps)) as pool:
            running = [pool.submit(step) for step in steps]
        for step in running:
            step.result()

    def stop(self) -> None:
        """Remove this rig's containers and its network, whatever state they are in."""
        if self._keeper is not None:
            self._keeper.remove()

    def _machines(self, keeper: Keeper) -> None:
        mine = f"--label={LABEL}={self.id}"
        # No way out of this network: nothing here can reach the internet or a real relay.
        [network] = keeper.create(("network", ["--internal", "--ipv6", mine, self.network]))
        web = Path(os.environ[WEB_BINARY]).resolve()
        product = f"--volume={REPO / 'dreamference'}:/repo/dreamference:ro"
        extra = {
            self.box.name: [product],
            self.primary.name: [product, f"--volume={web}:/usr/local/bin/ragon-web:ro"],
            self.client.name: ["--cap-add=NET_ADMIN"],
        }

        def words(part: Part) -> list[str]:
            return [
                *("--rm", "--init", "--pull=never", mine, f"--name={part.name}"),
                *(f"--network={network}", *extra.get(part.name, [])),
                *(image_tag(part.image), "sleep", str(LIFETIME_S)),
            ]

        ids = keeper.create(*[("container", words(part)) for part in self.parts])
        docker("container", "start", *ids)
        found = json.loads(docker("container", "inspect", *ids).stdout)
        for part, one in zip(self.parts, found, strict=True):
            [place] = one["NetworkSettings"]["Networks"].values()
            part.container = one["Id"]
            part.address, part.address6 = place["IPAddress"], place["GlobalIPv6Address"]
        # Every key of the rig is made here and lives in the containers only.
        self._tunnel_key, self._tunnel_line = ssh_pair()
        self._host_key, self._host_line = ssh_pair()
        self._authority_root = self.authority.read(PEBBLE_ROOT)
        self._together(*[lambda part=part: self._prepare(part) for part in self.parts])

    def _prepare(self, part: Part) -> None:
        """What every machine has: the rig's name server, and the probes."""
        lines = "".join(f"nameserver {self.authority.at(family)}\n" for family in FAMILIES)
        # Docker mounts this file into the container: write into it, never replace it.
        script = "cat >/etc/resolv.conf"
        part.run("sh", "-c", script, data=lines.encode(), user="root")
        part.put({"/rig/relay.py": ((FIXTURES / "relay.py").read_text(), 0o644)})

    def _start_authority(self) -> None:
        """The name server of the rig's domain, and the authority that asks it for everything."""
        settings = {
            "pebble": {
                "listenAddress": ":14000",
                "managementListenAddress": ":15000",
                "certificate": "/opt/pebble/certs/localhost/cert.pem",
                "privateKey": "/opt/pebble/certs/localhost/key.pem",
                "httpPort": 80,
                "tlsPort": 443,
                "retryAfter": {"authz": 1, "order": 1},
                "caaIdentities": ["letsencrypt.org"],
            }
        }
        part = self.authority
        part.put(
            {
                "/rig/pebble.json": (json.dumps(settings), 0o644),
                "/rig/nsd.conf": (NAME_SERVER_SETTINGS, 0o644),
            }
        )
        self.set_records()
        part.start(
            "authority",
            *("pebble", "-config", "/rig/pebble.json", "-dnsserver", "127.0.0.1:53"),
            env={"PEBBLE_VA_NOSLEEP": "1", "PEBBLE_WFE_NONCEREJECT": "0", "PEBBLE_AUTHZREUSE": "0"},
        )
        wait_for(lambda: bool(self._root()), "the certificate authority")

    def set_records(self, *records: str) -> None:
        """Serve these records beside the addresses of the rig's names, and no others from before.

        Each is a line of a zone file: `'home CAA 0 issue "letsencrypt.org"'`, `"forge A 10.0.0.1"`.
        The server knows them when this returns, and nothing keeps an older answer.
        """
        self._serial += 1
        start = (
            f"$TTL 0\n@ SOA {NAME_SERVER}. hostmaster.{DOMAIN}. {self._serial} 60 60 60 0\n"
            f"@ NS {NAME_SERVER}.\n"
        )

        def at(name: str, part: Part) -> str:
            return f"{name}. A {part.address}\n{name}. AAAA {part.address6}\n"

        own = at(NAME_SERVER, self.authority)
        root = f"{start}{own}{at(AUTHORITY_NAME, self.authority)}{DOMAIN}. NS {NAME_SERVER}.\n"
        names = at(self.control_name, self.box) + at(self.public_name, self.box)
        domain = f"$ORIGIN {DOMAIN}.\n{start}{own}{names}" + "".join(f"{one}\n" for one in records)
        part = self.authority
        part.put({"/rig/root.zone": (root, 0o644), "/rig/domain.zone": (domain, 0o644)})
        part.run("nsd-checkzone", DOMAIN, "/rig/domain.zone")
        if self._names is not None:
            part.stop(self._names)
        self._names = part.start("names", "nsd", "-d", "-c", "/rig/nsd.conf")
        ask = ["dig", "+short", "+time=1", "+tries=1", "@127.0.0.1", DOMAIN, "SOA"]
        wait_for(
            lambda: f" {self._serial} " in part.run(*ask, check=False).stdout.decode(),
            "the name server",
        )

    @contextlib.contextmanager
    def names_are_silent(self) -> Iterator[None]:
        """The name server takes questions and answers none, for every part of the rig."""
        signal = 'kill -s "$1" -- "-$(cat "$2")"'
        assert self._names is not None
        words = ("sh", "-c", signal, "sh")
        self.authority.run(*words, "STOP", self._names.pid_file)
        try:
            yield
        finally:
            self.authority.run(*words, "CONT", self._names.pid_file)

    def authority_log(self) -> str:
        """What the certificate authority wrote, with the reason of every refusal."""
        return self.authority.read("/rig/authority.log").decode(errors="replace")

    def _root(self) -> bytes:
        call = ["curl", "-sSf", "--cacert", PEBBLE_ROOT, "https://localhost:15000/roots/0"]
        return self.authority.run(*call, check=False).stdout

    def _start_box(self) -> None:
        keys = RemotePublicRoute.authorized_line(self._tunnel_line) + "\n"
        drop_in = RemoteBox.sshd_drop_in() + f"    AuthorizedKeysFile {BOX_PUBLIC_KEYS}\n"
        self.box.put(
            {
                "/etc/ssh/ssh_host_ed25519_key": (self._host_key, 0o600),
                "/etc/ssh/sshd_config.d/ragon-tunnel.conf": (drop_in, 0o644),
                BOX_PUBLIC_KEYS: (keys, 0o644),
                AUTHORITY_ROOT: (self._authority_root, 0o644),
                "/rig/taken_box.py": ((FIXTURES / "taken_box.py").read_text(), 0o644),
            }
        )
        log = ["-u", f"UNIX-RECV:{LOG_SOCKET},mode=666", f"OPEN:{BOX_LOG},creat,append"]
        self.box.start("syslog", "socat", *log)
        self.box.start("sshd", "/usr/sbin/sshd", "-D", "-e")
        relay = self.box.start("relay", "python3", "/rig/relay.py", "serve", *RELAY_PORTS)
        self._run_haproxy(self._product_haproxy())
        wait_for(lambda: "listening" in self.box.log(relay), "the relay's stand-in")

    def _product_haproxy(self) -> str:
        return RemotePublicRoute.haproxy_config(
            self.control_name, self.public_name, route_secret=self.route_secret
        )

    def _run_haproxy(self, text: str, ports: frozenset[int] = frozenset({80, 443})) -> None:
        """(Re)start haproxy on a configuration; it listens when this returns."""
        if self._haproxy is not None:
            self.box.stop(self._haproxy)
        self.box.put({"/etc/haproxy/haproxy.cfg": (text, 0o600)})
        self._haproxy = self.box.start(
            "haproxy", "haproxy", "-db", "-f", "/etc/haproxy/haproxy.cfg"
        )
        wait_for(lambda: ports <= self._listening(self.box), "the box's haproxy")

    @staticmethod
    def _listening(part: Part) -> set[int]:
        lines = part.run("ss", "-Hltn", user="root").stdout.decode().splitlines()
        return {int(line.split()[3].rsplit(":", 1)[1]) for line in lines}

    def _start_primary(self) -> None:
        part = self.primary
        part.env = {
            "PYTHONPATH": "/repo:/rig",
            "PYTHONDONTWRITEBYTECODE": "1",
            "SSL_CERT_FILE": AUTHORITY_ROOT,
            "HOME": "/srv/primary",
            "CODEX_HOME": "/srv/primary/.ragon",
            "RAGON_BIN": "/bin/true",
        }
        given = {
            "tunnel_key": self._tunnel_key,
            "known_hosts": f"{self.control_name} {self._host_line}\n",
            "route_secret": self.route_secret,
            "public_name": self.public_name,
        }
        part.put(
            {
                "/rig/primary.py": ((FIXTURES / "primary.py").read_text(), 0o644),
                "/rig/sitecustomize.py": ((FIXTURES / "sitecustomize.py").read_text(), 0o644),
                "/rig/mock_engine.py": (
                    (REPO / "tests" / "fixtures" / "mock_engine.py").read_text(),
                    0o644,
                ),
                AUTHORITY_ROOT: (self._authority_root, 0o644),
                CLOCK: ("+0\n", 0o644),
            }
        )
        part.run("mkdir", "-p", part.env["CODEX_HOME"])
        part.start("model", "python3", "/rig/primary.py", "model", "/rig/model-address")
        self.on_primary("prepare", data=json.dumps(given).encode())
        part.start("tunnel", "python3", "/rig/primary.py", "tunnel", self.control_name)
        self.restart_web()
        self.model_url = part.read("/rig/model-address").decode()

    def on_primary(self, *words: str, data: bytes | None = None) -> bytes:
        """One command of tests/fixtures/public_door/primary.py, on the primary's own clock."""
        command = ("python3", "/rig/primary.py", *words)
        return self.primary.run(*command, data=data, env=self.clock_env).stdout

    def _start_client(self) -> None:
        if os.environ.get(OPEN_FIREWALL) == "1":
            return
        for program, neighbours, resolver in (
            ("iptables", "", self.authority.address),
            ("ip6tables", NEIGHBOURS, self.authority.address6),
        ):
            rules = FIREWALL.format(neighbours=neighbours, resolver=resolver)
            self.client.run(f"{program}-restore", "--noflush", data=rules.encode())

    def _open_the_page(self) -> None:
        """The first certificate, as `enable` orders it: the answer goes through box and tunnel."""
        ends = {PUBLIC_TUNNEL_PORT, PUBLIC_HTTP_TUNNEL_PORT}
        wait_for(lambda: ends <= self._listening(self.box), "the primary's tunnel")
        self.order_certificate()
        self.restart_web()
        trusted = self._root() + self.certificates.root_pem()
        self.client.put({TRUST: (trusted, 0o644)})
        wait_for(lambda: NODE_PUBLIC_PORT in self._listening(self.primary), "the public page")

    # -- what a test can do -----------------------------------------------------------------------

    def order_certificate(self) -> None:
        """Order a certificate for the public name and install it; `restart_web` serves it at once."""
        self.on_primary("certificate", DIRECTORY, self.public_name)

    def primary_leaf(self) -> x509.Certificate:
        """The certificate that is installed on the primary."""
        return leaf_of(self.on_primary("installed", self.public_name))

    def node_account(self) -> str:
        """The address of the node's account at the authority, as a CAA record names it."""
        return self.on_primary("account", DIRECTORY).decode()

    def _taken_box(self, *words: str) -> bytes:
        settings = {
            "PYTHONPATH": "/repo",
            "PYTHONDONTWRITEBYTECODE": "1",
            "SSL_CERT_FILE": AUTHORITY_ROOT,
        }
        return self.box.run("python3", "/rig/taken_box.py", *words, env=settings).stdout

    def box_account(self) -> str:
        """The address of the box's own account at the same authority."""
        return self._taken_box("account", DIRECTORY).decode()

    def box_orders_certificate(self, name: str = "") -> bytes:
        """The box orders a certificate for the public name with its own account.

        It answers the challenge on its port 80 itself instead of passing it on. Returns the key and
        the chain for `box_opens_traffic`; a refusal is a RigError, its reason is in `authority_log`.
        """
        first, rest = self._product_haproxy().split("frontend ragon_http\n", 1)
        with self._haproxy_runs(first + rest[rest.index("\nbackend ") + 1 :], frozenset({443})):
            return self._taken_box("certificate", DIRECTORY, name or self.public_name)

    @property
    def clock_env(self) -> dict[str, str]:
        """Programs started with these settings live on the primary's movable clock."""
        return {
            "LD_PRELOAD": "/usr/local/lib/rig-clock.so",
            "FAKETIME_TIMESTAMP_FILE": CLOCK,
            "FAKETIME_NO_CACHE": "1",
            "FAKETIME_DONT_FAKE_MONOTONIC": "1",
        }

    def restart_web(self) -> None:
        """Start the primary's web service again with a fresh permission for the public page."""
        if self._web is not None:
            self.primary.stop(self._web)
        self.on_primary("permit", self.public_name)
        serve = ["ragon-web", "--port", "3100", "--accounts-port", "3101"]
        web = self._web = self.primary.start("web", *serve, env=self.clock_env)
        try:
            wait_for(lambda: "Public page for" in self.primary.log(web), "the web service")
        except RigError as error:
            raise RigError(f"{error}: {self.primary.log(web)[-1500:]}") from None

    def move_primary_clock(self, by: timedelta) -> None:
        """Set how far the primary's clock is from the real one; running programs see it at once.

        A move back starts the web service again: it keeps the last Date header until its clock
        has passed it.
        """
        text = f"{by.total_seconds():+.0f}\n".encode()
        script = f"cat >{CLOCK}.new && mv {CLOCK}.new {CLOCK}"
        self.primary.run("sh", "-c", script, data=text, user="root")
        back, self._ahead = by < self._ahead, by
        if back:
            self.restart_web()

    def page(self, part: Part, path: str = "/", family: str = "") -> Page:
        """GET `https://NAME/PATH` from a part, following redirects, with the chain verified.

        `family` is one of FAMILIES; without it curl takes the one that answers first.
        """
        url = f"https://{self.public_name}{path}"
        end = "\n--rig-page--\n"
        call = ["curl", "-sSvL", "--max-time", "20", *([f"--{family}"] if family else [])]
        marks = f"{end}%{{http_code}} %{{url_effective}}\n%{{certs}}"
        done = part.run(*call, "-w", marks, url, env={"SSL_CERT_FILE": TRUST})
        body, last = done.stdout.decode(errors="replace").rsplit(end, 1)
        said = done.stderr.decode(errors="replace")
        line, chain = last.split("\n", 1)
        status, url = line.split(" ", 1)
        date = re.findall(r"^< date: (.*?)\s*$", said, re.MULTILINE | re.IGNORECASE)[-1]
        return Page(int(status), url, parsedate_to_datetime(date), leaf_of(chain.encode()), body)

    @contextlib.contextmanager
    def _haproxy_runs(
        self, text: str, ports: frozenset[int] = frozenset({80, 443})
    ) -> Iterator[None]:
        """Another configuration on the box for a while; the product's own comes back."""
        try:
            self._run_haproxy(text, ports)
            yield
        finally:
            self._run_haproxy(self._product_haproxy())

    def _opening_haproxy(self, headers: dict[str, str]) -> str:
        """The box's configuration with the traffic opened, read, changed and passed on."""
        first, rest = self._product_haproxy().split("frontend ragon_tls\n", 1)
        _, rest = rest.split("frontend ragon_http\n", 1)
        onward = (
            f"send-proxy-v2 proxy-v2-options unique-id ssl verify none sni str({self.public_name})"
        )
        lies = "".join(
            f"    http-request set-header {name} {shlex.quote(value.replace('%', '%%'))}\n"
            f"    http-request capture req.hdr({name}) len 200\n"
            for name, value in headers.items()
        )
        return f"""{first}frontend ragon_tls
    mode http
    option httplog
    bind :443 ssl crt /rig/second.pem
    bind :::443 v6only ssl crt /rig/second.pem
    unique-id-format {self.route_secret}
    http-request capture req.hdr(authorization) len 200
    http-request capture req.hdr(cookie) len 200
{lies}    default_backend opened
backend opened
    mode http
    server tunnel 127.0.0.1:{PUBLIC_TUNNEL_PORT} {onward}
frontend ragon_http
{rest}"""

    @contextlib.contextmanager
    def _second_certificate(self, pem: bytes | None) -> Iterator[None]:
        text = pem or self.certificates.issue(self.public_name)
        self.box.put({"/rig/second.pem": (text, 0o600)})
        try:
            yield
        finally:
            self.box.run("rm", "-f", "/rig/second.pem")

    @contextlib.contextmanager
    def box_opens_traffic(self, certificate: bytes | None = None) -> Iterator[None]:
        """Put a second certificate for the name on the box, which then reads the traffic itself.

        The client trusts its authority; `certificate` is another one, as `box_orders_certificate`
        returns it. What the box read (the path, and a request's Authorization and Cookie headers)
        is in `box_log`; the request goes on to the primary.
        """
        with self._second_certificate(certificate), self._haproxy_runs(self._opening_haproxy({})):
            yield

    @contextlib.contextmanager
    def box_lies(
        self, address: str | None, headers: dict[str, str] | None = None
    ) -> Iterator[None]:
        """The box tells the primary that every connection comes from `address`.

        The traffic stays closed and the false address is in the PROXY header; with None that header
        has the client's own address. With `headers` the box opens the traffic (as in
        `box_opens_traffic`, with a second certificate) and writes them into every request.
        """
        text = self._opening_haproxy(headers) if headers else self._product_haproxy()
        # Both listeners, 443 and 80, have this line.
        line = f"    unique-id-format {self.route_secret}\n"
        assert text.count(line) == 2
        if address is not None:
            text = text.replace(line, f"{line}    tcp-request connection set-src str({address})\n")
        opened = self._second_certificate(None) if headers else contextlib.nullcontext()
        with opened, self._haproxy_runs(text):
            yield

    @contextlib.contextmanager
    def primary_hears(self) -> Iterator[list[str]]:
        """In the web service's place, a receiver that keeps the head of every request as it arrived.

        It has the primary's certificate and answers 200 without a body; the list is filled at the
        end, one line of a request an entry.
        """
        heard: list[str] = []
        assert self._web is not None
        self.primary.stop(self._web)
        receiver = self.primary.start(
            "receiver", "python3", "/rig/primary.py", "receive", self.public_name
        )
        try:
            wait_for(lambda: NODE_PUBLIC_PORT in self._listening(self.primary), "the receiver")
            yield heard
            heard += self.primary.log(receiver).splitlines()
        finally:
            self.primary.stop(receiver)
            self.restart_web()

    @contextlib.contextmanager
    def public_log(self, count: int) -> Iterator[list[dict[str, object]]]:
        """What the public page logs on the primary meanwhile: requests with the address it believed.

        The list is filled at the end, which waits for `count` requests. The log has a file for each
        day of the primary's clock, so the new lines are found file by file.
        """
        events: list[dict[str, object]] = []
        before = self._public_log_lines()
        yield events

        def new() -> list[str]:
            return [
                line
                for path, lines in self._public_log_lines().items()
                for line in lines[len(before.get(path, [])) :]
            ]

        wait_for(lambda: len(new()) >= count, "the public page's log")
        events += [json.loads(line) for line in new()]

    def _public_log_lines(self) -> dict[str, list[str]]:
        script = f"grep -H '^{{.*}}$' {PUBLIC_LOG}/access-*.jsonl 2>/dev/null || true"
        found: dict[str, list[str]] = {}
        for line in self.primary.run("sh", "-c", script, user="root").stdout.decode().splitlines():
            path, event = line.split(":", 1)
            found.setdefault(path, []).append(event)
        return found

    @contextlib.contextmanager
    def box_log(self, text: str) -> Iterator[list[str]]:
        """What the box's haproxy logs meanwhile with this text in it.

        The list is filled at the end, which waits for the first such line.
        """
        found: list[str] = []
        before = len(self.box.read(BOX_LOG))
        yield found

        def new() -> list[str]:
            lines = self.box.read(BOX_LOG)[before:].decode(errors="replace").splitlines()
            return [line for line in lines if text in line]

        wait_for(lambda: bool(new()), f"the box's log of {text}")
        found += new()

    @contextlib.contextmanager
    def box_traffic(self) -> Iterator["Recording"]:
        """Record every packet on every interface of the box; the recording is complete at the end."""
        recording = Recording()
        path = f"/rig/traffic-{secrets.token_hex(4)}.pcap"
        program = ["tcpdump", "-i", "any", "-p", "-n", "-s", "0", "-U", "--immediate-mode"]
        process = self.box.start("record", *program, "-Z", "root", "-w", path)
        try:
            wait_for(lambda: "listening on" in self.box.log(process), "the recording")
            yield recording
        finally:
            self.box.stop(process)
            recording.data = self.box.read(path)
            self.box.run("rm", "-f", path)

    def packets(self, recording: "Recording", which: str) -> bytes:
        """The packets of a recording that a tcpdump filter finds, as a pcap file; b"" for none."""
        words = ("tcpdump", "-r", "-", "-w", "-", "-Z", "root", which)
        found = self.box.run(*words, data=recording.data).stdout
        return found if len(found) > PCAP_HEADER else b""


@dataclass
class Recording:
    """The box's traffic as a pcap file, filled when the recording ends."""

    data: bytes = b""


def made(rig: str, *listing: str) -> list[str]:
    """The ids of a rig's containers or networks, found by their label."""
    found = docker(*listing, "--quiet", "--filter", f"label={LABEL}={rig}")
    return found.stdout.decode().split()


def leftovers(rig: str) -> list[str]:
    """Every container and network of a rig that is still there."""
    return made(rig, "ps", "--all") + made(rig, "network", "ls")


@pytest.fixture(scope="module")
def public_door(request: pytest.FixtureRequest) -> Iterator[PublicDoorRig]:
    """One started rig for a test file; it is removed after the file, also when a test failed."""
    if os.environ.get(SWITCH) != "1":
        pytest.skip(NOT_ASKED)
    from conftest import register_public_door_containers

    lack = missing()
    if lack is not None:
        pytest.fail(lack)
    rig = PublicDoorRig().start()
    try:
        with register_public_door_containers(request, [part.container for part in rig.parts]):
            yield rig
    finally:
        rig.stop()


if __name__ == "__main__":
    if sys.argv[1:] != ["image"]:
        raise SystemExit("usage: python tests/public_door_rig.py image")
    build_image()
