"""Run SC11 against a disposable supervised node with offline upstreams."""

import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager, redirect_stdout
from io import StringIO
from ipaddress import IPv6Address
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import TYPE_CHECKING, Any, Final

import psutil
import sidecar_conformance as sc
from test_vllm_server_review import _gb10_manager

from dreamference.forge.forge_app_ini import ForgeAppIni
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_settings import CONTAINER_HTTP_PORT, CONTAINER_SSH_PORT, ROLE_RECORD
from dreamference.hardware import model_disk_check
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    QWEN38_RAGON_GB10_LAUNCH,
    ModelMatrixRegistry,
)
from dreamference.vllm_server.ragon_serve_launch_builder import RagonServeLaunchBuilder
from dreamference.vllm_server.vllm_server_manager import (
    RAGON_SERVE_HOST_RESERVE_GB,
    HostMountSources,
    VLLMServerManager,
)

if TYPE_CHECKING:
    from pytest import MonkeyPatch

ROOT: Final = Path(__file__).resolve().parents[1]
DESCRIPTORS: Final = ROOT / "ragon-rs/supervisor/sidecars"
DATA: Final = sc.load()
ROLES: Final = ("web", "search", "forge")
FORGE_CAP_BYTES: Final = 1024**3
FORGE_LINE: Final = "the forge, ragon-forge"
# The stand-in ragon-serve plan and load peak, in GB. A session costs more than half the Forge's
# cap, so giving one up always makes room for it.
WEIGHTS_GB: Final = 30.0
SESSION_GB: Final = 1.0
# What a DGX Spark's default start asks for; the recipe's own ten sessions are its paged layout.
DEFAULT_SESSIONS: Final[int] = QWEN38_RAGON_GB10_LAUNCH["flat_sessions"]
TRANSIENT_GB: Final = 5.0
GIT_CASE: Final = {
    "name": "git through web",
    "method": "GET",
    "path": "/forge/nobody/nothing.git/info/refs?service=git-upload-pack",
    "json": False,
    "status": 401,
}


def base(port: int) -> str:
    return f"http://{sc.LOOPBACK}:{port}"


def replay(port: int, cases: list[dict]) -> None:
    for case in cases:
        errors = sc.case_errors(case, *sc.request_full(base(port), case))
        assert not errors, f"{case['name']}: {errors}"


def free_ports() -> dict[str, int]:
    with ExitStack() as stack:
        ports = {}
        for name in (*ROLES, "accounts", "ssh", "engine"):
            listener = stack.enter_context(socket.socket())
            listener.bind((sc.LOOPBACK, 0))
            ports[name] = listener.getsockname()[1]
        return ports


def docker(*args: str, check: bool = True) -> str:
    result = subprocess.run(
        ["docker", *args], check=check, capture_output=True, text=True, timeout=30
    )
    return result.stdout.strip()


class Node:
    """A supervisor and its services under a temporary home and private Docker network."""

    def __init__(self, home: Path, binaries: argparse.Namespace) -> None:
        self.home = home
        self.binaries = binaries
        self.ports = free_ports()
        self.state = home / "node"
        self.descriptors = home / "sidecars"
        self.forge_name = f"sc11-{home.name}"
        self.env = {
            "PATH": os.defpath,
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_DATA_HOME": str(home / "data"),
            "XDG_CACHE_HOME": str(home / "cache"),
            "HF_HOME": str(home / "model-cache"),
            "DREAMFERENCE_VLLM_HOST": base(self.ports["engine"]),
            "DREAMFERENCE_SEARXNG_URL": base(self.ports["search"]),
        }
        self.state.mkdir()
        self.descriptors.mkdir()

    def prepare(self, low_shares: bool) -> None:
        forge_data = self.home / "forge"
        ForgeAppIni.write(forge_data, "sc11", ROLE_RECORD)

        class FixtureForge(ForgeContainer):
            name = self.forge_name
            network = self.forge_name
            http_port = self.ports["forge"]
            ssh_port = self.ports["ssh"]

        forge_program, *forge_args = FixtureForge.run_arguments(forge_data, [])
        # Keep the real container addresses, ports, memory options and image. A missing or
        # misdirected publication must fail before any HTTP contract can pass.
        commands = {
            "web": (
                self.binaries.web,
                ["serve", "--port", "{port:http}", "--accounts-port", "{port:accounts}"],
                {"http": self.ports["web"], "accounts": self.ports["accounts"]},
            ),
            "search": (self.binaries.search, None, {"http": self.ports["search"]}),
            "forge": (
                shutil.which(forge_program, path=self.env["PATH"]),
                forge_args,
                {"http": self.ports["forge"], "ssh": self.ports["ssh"]},
            ),
        }
        settings: dict[str, dict] = {}
        for role, (program, args, ports) in commands.items():
            assert program, f"{role}: program missing"
            descriptor = json.loads((DESCRIPTORS / f"{role}.json").read_text())
            descriptor["program"] = str(program)
            if args is not None:
                descriptor["args"] = args
            if role == "forge":
                descriptor["env"] = {}
            # This fixture stays on loopback with its own ports. The supervisor refuses a descriptor
            # that advertises a loopback port, or an advertised fixed port that moved.
            for port in descriptor["ports"]:
                port["bind"] = "loopback"
                port.pop("advertise", None)
            (self.descriptors / f"{role}.json").write_text(json.dumps(descriptor))
            settings[role] = {"ports": ports}
            if low_shares:
                if role == "forge":
                    settings[role]["enabled"] = False
                else:
                    settings[role]["share_mb"] = 1
        (self.home / "sidecars.json").write_text(json.dumps(settings))
        shutil.copyfile(DESCRIPTORS / "policy.json", self.descriptors / "policy.json")

    def command(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [
                str(self.binaries.supervisor),
                "server",
                *args,
                "--state-dir",
                str(self.state),
                *([] if args[0] == "sidecar" else ["--port", str(self.ports["engine"])]),
            ],
            env=self.env,
            cwd=self.home,
            capture_output=True,
            text=True,
            timeout=12,
        )

    @contextmanager
    def run(self, low_shares: bool = False) -> Iterator[None]:
        self.prepare(low_shares)
        docker("network", "create", self.forge_name)
        try:
            with (self.home / "launcher.log").open("w") as log:
                process = subprocess.Popen(
                    [
                        str(self.binaries.supervisor),
                        "server",
                        "run",
                        "--state-dir",
                        str(self.state),
                        "--sidecars-dir",
                        str(self.descriptors),
                        "--port",
                        str(self.ports["engine"]),
                        "--",
                        str(self.binaries.engine),
                        "--port",
                        str(self.ports["engine"]),
                    ],
                    env=self.env,
                    cwd=self.home,
                    stdout=log,
                    stderr=log,
                )
            try:
                yield
            except (AssertionError, subprocess.SubprocessError):
                for card in self.cards().values():
                    print(card["line"], file=sys.stderr)
                raise
            finally:
                (self.state / "stop").touch()
                try:
                    process.wait(timeout=25)
                except subprocess.TimeoutExpired:
                    process.terminate()
                    process.wait(timeout=10)
        finally:
            docker("rm", "-f", self.forge_name, check=False)
            docker("network", "rm", self.forge_name)

    def cards(self) -> dict[str, dict]:
        try:
            cards = json.loads((self.state / "sidecars-state.json").read_text())
        except FileNotFoundError:
            return {}
        return {card["id"]: card for card in cards}

    def wait_for(
        self, role: str, state: str, reason: str | None = None, *, sampled: bool = False
    ) -> dict:
        deadline = time.monotonic() + 40
        card: dict = {}
        while time.monotonic() < deadline:
            card = self.cards().get(role, {})
            if (
                card.get("state") == state
                and (reason is None or card.get("reason") == reason)
                and (not sampled or card.get("memoryBytes") is not None)
            ):
                return card
            time.sleep(0.25)
        raise AssertionError(f"{role}: expected {state} ({reason}), got {card.get('line')}")

    def status(self, stopped: str | None = None) -> None:
        result = self.command("status")
        assert result.returncode == 0 and "state: healthy" in result.stdout, (
            f"C4: node not ready: {result.stdout}"
        )
        lines = result.stdout.splitlines()
        for role in ROLES:
            expected = "stopped (stop request)" if stopped == role else "running"
            assert any(
                line.startswith("sidecar: ") and f"({role}): {expected}" in line for line in lines
            ), f"C4: wrong {role} status: {result.stdout}"

    def caller(self, role: str, query: str = "sc11") -> subprocess.CompletedProcess[str]:
        if role == "web":
            argv = [str(self.binaries.web), "ask", "--port", str(self.ports["web"]), "sc11"]
        else:
            argv = [str(self.binaries.search_client), "--json", query]
        return subprocess.run(
            argv, env=self.env, cwd=self.home, capture_output=True, text=True, timeout=12
        )


def check_forge_ports(node: Node) -> None:
    bindings = json.loads(
        docker("inspect", "-f", "{{json .NetworkSettings.Ports}}", node.forge_name)
    )
    expected = {
        f"{CONTAINER_HTTP_PORT}/tcp": [
            {"HostIp": sc.LOOPBACK, "HostPort": str(node.ports["forge"])}
        ],
        f"{CONTAINER_SSH_PORT}/tcp": [{"HostIp": sc.LOOPBACK, "HostPort": str(node.ports["ssh"])}],
    }
    assert {key: value for key, value in bindings.items() if value} == expected, (
        f"C2: unexpected Forge host port publications: {bindings}"
    )


def check_live(node: Node) -> None:
    for role in ROLES:
        node.wait_for(role, "running")
    check_forge_ports(node)
    policy = json.loads((DESCRIPTORS / "policy.json").read_text())["sidecars"]
    for role in ("web", "search"):
        card = node.wait_for(role, "running", sampled=True)
        assert f" of {policy[role]['share_mb']} MiB" in card["line"], (
            f"C3: unexpected {role} memory share: {card['line']}"
        )
        pid = card["pid"]
        listeners = {
            conn.laddr
            for conn in psutil.Process(pid).net_connections(kind="tcp")
            if conn.status == psutil.CONN_LISTEN
        }
        expected = {(sc.LOOPBACK, node.ports[role])}
        if role == "web" and socket.has_ipv6:
            expected.add((str(IPv6Address(1)), node.ports[role]))
        assert (sc.LOOPBACK, node.ports[role]) in listeners and listeners <= expected, (
            f"C2: unexpected {role} listeners: {listeners}"
        )
    print("C2: production web/search listeners and Forge host publications passed", flush=True)

    for role in ROLES:
        cases = DATA["web"]["cases"] if role == "web" else DATA["sidecars"][role]["cases"]
        replay(node.ports[role], cases)
    with socket.create_connection((sc.LOOPBACK, node.ports["ssh"]), timeout=5) as conn:
        assert conn.recv(64).decode("ascii").startswith(DATA["ssh"]["forge"]["banner_prefix"])
    print("C1: recorded web, search and Forge HTTP contracts and Forge SSH passed", flush=True)

    memory, swap = docker(
        "inspect", "-f", "{{.HostConfig.Memory}} {{.HostConfig.MemorySwap}}", node.forge_name
    ).split()
    assert int(memory) == int(swap) == FORGE_CAP_BYTES, f"C3: Forge memory={memory} swap={swap}"
    forge_pid = docker("inspect", "-f", "{{.State.Pid}}", node.forge_name)
    _, _, cgroup = Path(f"/proc/{forge_pid}/cgroup").read_text().strip().partition("::")
    assert cgroup, "C3: the Forge container needs cgroup v2"
    effective_cap = Path("/sys/fs/cgroup") / cgroup.lstrip("/") / "memory.max"
    assert effective_cap.read_text().strip() == memory, "C3: unexpected Forge kernel memory cap"
    check_engine_allowance(node, forge_running=True)

    assert not (node.home / "model-cache").exists(), "C5: unexpected model cache"
    print("C5: all three served requests without a model cache", flush=True)


class PastMemoryGateError(Exception):
    """The probe passed the pre-load check; nothing was downloaded or started."""


@contextmanager
def node_manager(
    node: Node, available_gb: float
) -> Iterator[tuple[VLLMServerManager, "MonkeyPatch"]]:
    """A server manager on a stand-in GB10 that reads this node's real Forge container."""
    # Match the disposable node without substituting the cap or container state.
    from pytest import MonkeyPatch

    from dreamference.forge.forge_settings import ForgeSettings

    with MonkeyPatch.context() as mp:
        mp.setenv("HOME", str(node.home))
        mp.setenv("XDG_CONFIG_HOME", str(node.home / ".config"))
        mp.setattr(ForgeContainer, "name", node.forge_name)
        ForgeSettings.update_state(role=ROLE_RECORD)
        manager = _gb10_manager(mp, available=available_gb, side=None, transient=TRANSIENT_GB)
        mp.setattr(HostMountSources, "prepare", lambda: None)
        mp.setattr(model_disk_check, "check_model_disk", lambda _model: None)
        stand_in_weights(node, mp)
        yield manager, mp


def stand_in_weights(node: Node, mp: "MonkeyPatch") -> None:
    """Puts whole checkpoints of a few bytes into the node's own cache for what a start asks for.

    An air-gapped node downloads nothing and refuses a start whose weights are not on it; the
    probes stop before any weight is read. The refusal and the check of the cache stay the real ones.
    """
    hub = node.home / "hub"
    mp.setenv("HF_HUB_CACHE", str(hub))
    is_complete = ModelDownloader.is_model_complete

    def present(model: str, revision: str | None = None, tokenizer: bool = True) -> bool:
        repo = ModelMatrixRegistry.resolve_hf_repo(model) or model
        folder = hub / ("models--" + repo.replace("/", "--"))
        release = ModelMatrixRegistry.get_release_source(model)
        if release:  # the pinned files, each a hard link to its blob
            snapshot = folder / "snapshots" / release["revision"]
            files = {
                name: folder / "blobs" / pin["sha256"] for name, pin in release["files"].items()
            }
        else:  # a Hub checkpoint, at the commit the start names
            commit = revision or "stand-in"
            snapshot = folder / "snapshots" / commit
            files = dict.fromkeys(("config.json", "model.safetensors", "tokenizer.json"))
            (folder / "refs").mkdir(parents=True, exist_ok=True)
            (folder / "refs" / "main").write_text(commit)
        snapshot.mkdir(parents=True, exist_ok=True)
        for name, blob in files.items():
            if blob is None:
                (snapshot / name).write_text("{}")
            elif not (snapshot / name).exists():
                blob.parent.mkdir(parents=True, exist_ok=True)
                blob.write_text("{}")
                (snapshot / name).hardlink_to(blob)
        return is_complete(model, revision, tokenizer)

    mp.setattr(ModelDownloader, "is_model_complete", present)


def check_engine_allowance(node: Node, *, forge_running: bool) -> None:
    check_vllm_allowance(node, forge_running=forge_running)
    check_ragon_serve_allowance(node, forge_running=forge_running)


def check_vllm_allowance(node: Node, *, forge_running: bool) -> None:
    # Feed the production pre-load gate a memory boundary where the arena and load peak
    # fit alone. Still use the real Docker inspect and the real Forge role reader.
    def stop_before_download(*args: object, **kwargs: object) -> None:
        raise PastMemoryGateError

    with node_manager(node, 69.5) as (manager, mp), redirect_stdout(StringIO()) as output:
        mp.setattr("dreamference.hardware.download_model", stop_before_download)
        try:
            manager.start_server(model="qwen2.5-coder-32b", background=False, gate=False)
        except SystemExit as error:
            assert forge_running and error.code == 1 and FORGE_LINE in output.getvalue(), (
                "C3: pre-load refusal did not account for the live Forge cap"
            )
        except PastMemoryGateError:
            assert not forge_running, "C3: the pre-load gate ignored the live Forge cap"
        else:
            raise AssertionError("C3: the pre-load probe escaped the download boundary")


def ragon_serve_start(node: Node, sessions_that_fit: int) -> tuple[int | None, str]:
    """Starts the default engine where that many sessions fit only without the Forge's cap.

    Returns:
        tuple[int | None, str]: The sessions it would start with (None: refused), and its output.
    """

    def plan(_image: str, _model: str, recipe: dict[str, Any]) -> dict[str, int]:
        # The engine needs a GPU to answer --plan-only. Its answer here costs SESSION_GB a session.
        # Like the engine it counts the sessions of the layout the launch asks for.
        sessions = RagonServeLaunchBuilder.sessions_and_batch(recipe)[0]
        planned = (WEIGHTS_GB + SESSION_GB * sessions) * 1e9
        return {
            "sessions": sessions,
            "batch": sessions,
            "max_context": 262144,
            "planned_bytes": int(planned),
        }

    started: list[int] = []

    def stop_before_launch(*, ragon_sessions: int | None, **_launch: object) -> None:
        started.append(ragon_sessions or DEFAULT_SESSIONS)
        raise PastMemoryGateError

    available_gb = (
        WEIGHTS_GB
        + SESSION_GB * sessions_that_fit
        + RAGON_SERVE_HOST_RESERVE_GB
        + TRANSIENT_GB
        + FORGE_CAP_BYTES / 1e9 / 2
    )
    with node_manager(node, available_gb) as (manager, mp), redirect_stdout(StringIO()) as output:
        mp.setattr(manager, "ragon_serve_plan", plan)
        # The stand-in is a GB10, whatever graphics carve-out the machine running this check has.
        mp.setattr(manager, "platform_plan_of", lambda _recipe: None)
        mp.setattr("dreamference.hardware.download_model", lambda *_args, **_kwargs: True)
        mp.setattr("dreamference.hardware.download_recipe_companions", lambda *_a, **_k: None)
        mp.setattr(manager, "build_launch_command", stop_before_launch)
        try:
            manager.start_server(background=False, gate=False)
        except SystemExit as error:
            assert error.code == 1, f"C3: the default start failed: {error}"
            return None, output.getvalue()
        except PastMemoryGateError:
            return started[0], output.getvalue()
    raise AssertionError("C3: the ragon-serve probe escaped the launch boundary")


def check_ragon_serve_allowance(node: Node, *, forge_running: bool) -> None:
    every, _ = ragon_serve_start(node, DEFAULT_SESSIONS)
    one, output = ragon_serve_start(node, 1)
    if not forge_running:
        assert (every, one) == (DEFAULT_SESSIONS, 1), (
            f"C3: ragon-serve started {every} and {one} sessions without a Forge"
        )
        return
    assert every == DEFAULT_SESSIONS - 1, (
        f"C3: the default ragon-serve plan ignored the live Forge cap: {every} sessions"
    )
    assert one is None, f"C3: the session fit ignored the live Forge cap: {one} sessions"
    assert "Not enough memory to start ragon-serve." in output and FORGE_LINE in output, (
        f"C3: the ragon-serve refusal did not name the Forge: {output}"
    )


def health(node: Node, role: str) -> None:
    if role == "web":
        token = (node.home / "ragon/web/token").read_text().strip()
        case = {"method": "GET", "path": "/healthz", "status": 200, "equals_at": {"ok": True}}
        response = sc.request_full(
            base(node.ports[role]), case, {"Authorization": f"Bearer {token}"}
        )
        assert not sc.case_errors(case, *response), "web health check failed"
    else:
        cases = DATA["sidecars"][role]["cases"]
        replay(node.ports[role], [next(case for case in cases if case["name"] == "health")])


def assert_closed(node: Node, role: str) -> None:
    try:
        with socket.create_connection((sc.LOOPBACK, node.ports[role]), timeout=1):
            raise AssertionError(f"C4: {role} still accepts connections after stop")
    except ConnectionRefusedError:
        pass


def check_outages(node: Node) -> None:
    node.status()
    replay(node.ports["web"], [GIT_CASE])
    search = node.caller("search")
    assert search.returncode == 0, f"search caller baseline failed: {search.stdout}"
    for role in ("forge", "search", "web"):
        node.command("sidecar", "stop", role).check_returncode()
        stopped = node.wait_for(role, "stopped", "stopped (stop request)")
        assert stopped["pid"] is None, f"C4: {role} still has a process"
        node.status(stopped=role)
        assert_closed(node, role)
        for sibling in ROLES:
            if sibling != role:
                health(node, sibling)
        if role == "forge":
            assert_closed(node, "ssh")
            replay(node.ports["web"], [{**GIT_CASE, "status": 404, "text_has": ["No forge here"]}])
            check_engine_allowance(node, forge_running=False)
        elif role == "search":
            # Use a fresh query so a cached answer cannot hide the outage.
            result = node.caller(role, "sc11 outage")
            assert result.returncode == 1 and "is unreachable" in result.stdout, (
                f"C4: search caller did not report unavailability: {result.stdout}"
            )
        else:
            result = node.caller(role)
            assert result.returncode == 1 and "ragon web is not answering" in result.stderr, (
                f"C4: web caller did not report unavailability: {result.stderr}"
            )
        node.command("sidecar", "start", role).check_returncode()
        node.wait_for(role, "running")
    node.status()
    print("C4: the node stayed ready and all three callers reported their outage", flush=True)


def check_memory_enforcement(node: Node) -> None:
    # Force both native processes over small policy shares, without allocating load on the host.
    pids = {role: node.wait_for(role, "running")["pid"] for role in ("web", "search")}
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        cards = node.cards()
        if all(
            cards[role]["state"] == "running"
            and cards[role]["pid"] != pid
            and "restarted: over its memory share" in cards[role]["line"]
            for role, pid in pids.items()
        ):
            assert node.command("status").returncode == 0, "C3: memory restarts took the node down"
            print("C3: production share enforcement and engine allowance passed", flush=True)
            return
        time.sleep(0.25)
    raise AssertionError("C3: the supervisor did not restart both over-share sidecars")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    for role in ("web", "search", "supervisor", "engine", "search-client"):
        parser.add_argument(f"--{role}", required=True, type=lambda s: Path(s).resolve(strict=True))
    args = parser.parse_args()
    with TemporaryDirectory(prefix="live-") as directory:
        node = Node(Path(directory), args)
        with node.run():
            check_live(node)
            check_outages(node)
    with TemporaryDirectory(prefix="memory-") as directory:
        node = Node(Path(directory), args)
        with node.run(low_shares=True):
            check_memory_enforcement(node)


if __name__ == "__main__":
    main()
