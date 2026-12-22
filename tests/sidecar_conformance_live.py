"""Run SC11 against disposable Linux web, search and Forgejo processes."""

import argparse
import getpass
import json
import socket
import subprocess
import time
from dataclasses import dataclass
from ipaddress import IPv4Address
from pathlib import Path
from tempfile import TemporaryDirectory

import psutil
import sidecar_conformance as sc

from dreamference.forge.forge_app_ini import WORK_DIR, ForgeAppIni
from dreamference.forge.forge_settings import CONTAINER_HTTP_PORT, CONTAINER_SSH_PORT, ROLE_RECORD

ROOT = Path(__file__).resolve().parents[1]
DATA = sc.load()
ROLES = ("web", "search", "forge")
MIB = 1024**2


@dataclass
class Service:
    name: str
    home: Path
    memory: int
    command: list[str]
    env: tuple[str, ...] = ()
    pid: int = 0
    generation: int = 0

    @property
    def unit(self) -> str:
        return f"sc11-{self.home.parent.name}-{self.name}-{self.generation}.service"

    @property
    def web_token_file(self) -> Path:
        return self.home / "ragon/web/token"

    def start(self) -> None:
        self.home.mkdir(exist_ok=True)
        self.generation += 1
        subprocess.run(
            [
                "systemd-run",
                "--user",
                "--quiet",
                "--collect",
                f"--unit={self.unit}",
                "--property=Type=exec",
                f"--property=MemoryMax={self.memory}",
                "--property=MemorySwapMax=0",
                f"--property=WorkingDirectory={self.home}",
                "--property=Nice=10",
                "--property=RuntimeMaxSec=180",
                "/usr/bin/env",
                "-i",
                "PATH=/usr/bin:/bin",
                f"HOME={self.home}",
                f"XDG_CONFIG_HOME={self.home / 'config'}",
                f"XDG_DATA_HOME={self.home / 'data'}",
                f"XDG_CACHE_HOME={self.home / 'cache'}",
                f"HF_HOME={self.home / 'model-cache'}",
                *self.env,
                *self.command,
            ],
            check=True,
        )
        self.pid = int(
            subprocess.check_output(
                ["systemctl", "--user", "show", "-p", "MainPID", "--value", self.unit],
                text=True,
            ).strip()
        )
        assert self.pid > 0, f"{self.name} did not start"

    def stop(self) -> None:
        if self.generation == 0:
            return
        subprocess.run(["systemctl", "--user", "stop", self.unit], check=False, capture_output=True)

    def listeners(self) -> list[tuple[str, int]]:
        return [
            (conn.laddr.ip, conn.laddr.port)
            for conn in psutil.Process(self.pid).net_connections(kind="tcp")
            if conn.status == psutil.CONN_LISTEN
        ]

    def ready_port(self, expected: int | None = None) -> int:
        for _ in range(120):
            try:
                ports = {port for _, port in self.listeners()}
            except psutil.NoSuchProcess:
                break
            if expected in ports:
                return expected
            auth_ready = self.name != "web" or self.web_token_file.is_file()
            if expected is None and len(ports) == 1 and auth_ready:
                return ports.pop()
            time.sleep(0.25)
        raise AssertionError(f"{self.name} did not open its HTTP listener")


def base(port: int) -> str:
    return f"http://{sc.LOOPBACK}:{port}"


def forge_settings(home: Path, web_port: int, ssh_port: int) -> Path:
    config = ForgeAppIni.render(sc.LOOPBACK, ROLE_RECORD, ForgeAppIni.new_secrets())
    # Use the shipped settings with disposable paths and loopback ports for the native binary.
    config = (
        config.replace(WORK_DIR, str(home))
        .replace("RUN_USER = git", f"RUN_USER = {getpass.getuser()}")
        .replace(f"{sc.LOOPBACK}.local", sc.LOOPBACK)
        .replace(str(IPv4Address(0)), sc.LOOPBACK)
        .replace(f"HTTP_PORT = {CONTAINER_HTTP_PORT}", f"HTTP_PORT = {web_port}")
        .replace(f"SSH_LISTEN_PORT = {CONTAINER_SSH_PORT}", f"SSH_LISTEN_PORT = {ssh_port}")
        .replace(f"SSH_PORT = {CONTAINER_SSH_PORT}", f"SSH_PORT = {ssh_port}")
    )
    path = ForgeAppIni.path(home)
    path.parent.mkdir(parents=True)
    path.write_text(config)
    return path


def replay(port: int, cases: list[dict]) -> None:
    for case in cases:
        errors = sc.case_errors(case, *sc.request_full(base(port), case))
        assert not errors, f"{case['name']}: {errors}"


def health(service: Service, port: int) -> None:
    if service.name != "web":
        cases = DATA["sidecars"][service.name]["cases"]
        replay(port, [next(case for case in cases if case["name"] == "health")])
        return
    token = service.web_token_file.read_text().strip()
    case = {"method": "GET", "path": "/healthz", "status": 200, "equals_at": {"ok": True}}
    response = sc.request_full(base(port), case, {"Authorization": f"Bearer {token}"})
    assert not sc.case_errors(case, *response), "web health check failed"


def assert_closed(name: str, port: int) -> None:
    try:
        with socket.create_connection((sc.LOOPBACK, port), timeout=1):
            raise AssertionError(f"{name} still accepts connections after stop")
    except ConnectionRefusedError:
        pass


def check_live(
    services: dict[str, Service], ports: dict[str, int], forge_ssh: int, policy: dict
) -> None:
    # C2 and C3. Inspect the running processes and their effective kernel limits.
    for name, service in services.items():
        expected = {ports[name], forge_ssh} if name == "forge" else {ports[name]}
        assert set(service.listeners()) == {(sc.LOOPBACK, port) for port in expected}, (
            f"{name}: unexpected TCP listeners"
        )
        _, _, cgroup = Path(f"/proc/{service.pid}/cgroup").read_text().strip().partition("::")
        cap = (Path("/sys/fs/cgroup") / cgroup.lstrip("/") / "memory.max").read_text().strip()
        assert cap == str(policy[name]["share_mb"] * MIB), f"{name}: memory.max={cap}"
    print("C2-C3: loopback listeners and kernel memory caps passed")

    # C1. Replay the same recorded HTTP contracts and verify the actual Forgejo SSH listener.
    for name in services:
        cases = DATA["web"]["cases"] if name == "web" else DATA["sidecars"][name]["cases"]
        replay(ports[name], cases)
    with socket.create_connection((sc.LOOPBACK, forge_ssh), timeout=5) as conn:
        assert conn.recv(64).decode("ascii").startswith(DATA["ssh"]["forge"]["banner_prefix"])
    print("C1: web, search and forge HTTP contracts and forge SSH passed")

    # C5 applies to model-bearing sidecars. These three answer from a fresh home without models.
    for service in services.values():
        assert not (service.home / "model-cache").exists(), service.name
    print("C5: all three served requests without a model cache")


def check_outages(
    services: dict[str, Service], ports: dict[str, int], forge_http: int, forge_ssh: int
) -> None:
    # C4. Stop each process in turn. Its siblings stay healthy and the live proxy reports
    # the forge outage to a git client instead of dropping the web server.
    git_case = {
        "method": "GET",
        "path": "/forge/nobody/nothing.git/info/refs?service=git-upload-pack",
        "json": False,
        "status": 401,
    }
    replay(ports["web"], [git_case])
    for name in ("forge", "search", "web"):
        service = services[name]
        service.stop()
        assert_closed(name, ports[name])
        for other in services.values():
            if other is not service:
                health(other, ports[other.name])
        if name == "forge":
            assert_closed(name, forge_ssh)
            replay(
                ports["web"],
                [{**git_case, "status": 502, "text_has": ["The forge is not answering"]}],
            )
        if name != "web":
            service.start()
            ports[name] = service.ready_port(forge_http if name == "forge" else None)
            health(service, ports[name])
    print("C4: each outage isolated, with the forge error still served by web")


def run(home: Path, binaries: argparse.Namespace) -> None:
    policy = json.loads((ROOT / "ragon-rs/supervisor/sidecars/policy.json").read_text())["sidecars"]
    services = {
        name: Service(name, home / name, policy[name]["share_mb"] * MIB, []) for name in ROLES
    }
    web, search, forge = (services[name] for name in ROLES)
    with socket.socket() as http, socket.socket() as ssh:
        for sock in (http, ssh):
            sock.bind((sc.LOOPBACK, 0))
        forge_http, forge_ssh = (sock.getsockname()[1] for sock in (http, ssh))
        config = forge_settings(forge.home, forge_http, forge_ssh)
    forge.command = [str(binaries.forge), "web", "--config", str(config)]
    web.command = [str(binaries.web)]
    web.env = (f"SC11_FORGE_URL={base(forge_http)}",)
    search.command = [str(binaries.search)]
    ports: dict[str, int] = {}
    try:
        for service in services.values():
            service.start()
            name = service.name
            ports[name] = service.ready_port(forge_http if name == "forge" else None)
            health(service, ports[name])

        check_live(services, ports, forge_ssh, policy)
        check_outages(services, ports, forge_http, forge_ssh)
    finally:
        for service in services.values():
            service.stop()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for role in ROLES:
        parser.add_argument(f"--{role}", required=True, type=lambda s: Path(s).resolve(strict=True))
    with TemporaryDirectory(prefix="live-") as directory:
        run(Path(directory), parser.parse_args())
