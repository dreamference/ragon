"""Shared wire contract between `AdminRunner` through `ragon web` and the Admin UI pages.

Starts a real `ragon web serve` listener in an isolated home backed by the real `AccountsService`
and a local `ragon-admin` runner (`AdminRunner.main`), executes the real Admin HTTP requests
(`/api/admin/nodes`, `/api/admin/catalogue`, `/api/admin/v1/nodes/{nodeId}/operations`,
`/api/admin/run` for `night.status`, `forge.status` and `forge.storage`, plus the Admin REST v1
routes `GET /api/admin/v1/nodes/{nodeId}/night-shift/status`, `/forge` and `/forge/storage`), and
pins the wire responses in `desktop/ui/src/admin/pages/contract.fixture.json`.

`desktop/ui/src/admin/pages/night/api.test.ts` and `desktop/ui/src/admin/pages/forge/forge.test.ts`
drive `connectAdmin(webAdminMessage, true)`, `transportNight`, `NightView`, `loadForge` and
`ForgeCardView` against those exact `ragon web` HTTP responses and fail when a field is renamed on
the Python side.

Regenerate after an intentional contract change with:
    RAGON_BIN=/path/to/ragon RAGON_REGEN_CONTRACT=1 pytest tests/test_admin_ui_contract.py
"""

from __future__ import annotations

import contextlib
import http.client
import http.server
import json
import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Final

import pytest

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.admin.runner import AdminRunner
from dreamference.config.ports import WEB_PORT
from dreamference.forge.forge_app_ini import WORK_DIR
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_github_mirror import ForgeGithubMirror
from dreamference.forge.forge_service import GIB_IN_GB, ForgeService
from dreamference.forge.forge_settings import MEMORY_CAP_GIB, ForgeSettings
from dreamference.forge.forge_storage import ForgeStorage
from dreamference.night_shift.night_shift_automations import NightShiftAutomations
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_service import PAUSE_FILE
from tests.conftest import write_python_standin
from tests.fake_docker import FakeDocker

pytestmark = pytest.mark.skipif(
    sys.platform != "linux",
    reason="The running Forge fixture uses a Linux Docker CLI stand-in with a POSIX shebang",
)

REPO_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
FIXTURE: Final[Path] = REPO_ROOT / "desktop/ui/src/admin/pages/contract.fixture.json"
NODE_ID: Final[str] = "11111111-1111-4111-8111-111111111111"
NODE_NAME: Final[str] = "gx10-1a2b"
ADMIN_USER: Final[str] = "contract-admin"
ADMIN_PASSWORD: Final[str] = "contract-admin-pass-0912!"
PAUSED_UNTIL_EPOCH: Final[int] = 4_102_444_800
PAUSED_UNTIL_ISO: Final[str] = "2100-01-01T00:00:00+00:00"
FIXED_FREE_BYTES: Final[int] = 215_400_000_000
FIXED_WEB_PORT: Final[int] = 3100

KEPT_CATALOGUE_ACTIONS: Final[tuple[str, ...]] = (
    "night.status",
    "night.enable",
    "night.pause",
    "night.resume",
    "forge.status",
    "forge.storage",
    "forge.on",
    "forge.off",
    "forge.password",
)
KEPT_CATALOGUE_MESSAGES: Final[tuple[str, ...]] = (
    "admin/catalogue",
    "admin/nodes",
    "admin/run",
    "admin/v1/operations",
)

REPOSITORIES_PAYLOAD: Final[dict[str, Any]] = {
    "data": [
        {
            "full_name": "owner/alpha",
            "name": "alpha",
            "private": False,
            "archived": False,
            "mirror": False,
        },
        {
            "full_name": "owner/old",
            "name": "old",
            "private": True,
            "archived": True,
            "mirror": False,
        },
    ]
}


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _start_forgejo_api_server() -> tuple[http.server.HTTPServer, int]:
    body = json.dumps(REPOSITORIES_PAYLOAD).encode("utf-8")

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            auth = self.headers.get("Authorization", "")
            if self.path.startswith("/api/v1/repos/search") and auth == f"token {'a' * 40}":
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            self.send_response(404)
            self.end_headers()

        def log_message(self, fmt: str, *args: object) -> None:
            del fmt, args

    server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, int(server.server_address[1])


def _write_primary_advertise(home: Path) -> None:
    cfg = home / ".config/dreamference"
    cfg.mkdir(parents=True, exist_ok=True)
    (cfg / "node-id").write_text(f"{NODE_ID}\n", encoding="utf-8")
    (cfg / "node-advertise.json").write_text(
        json.dumps(
            {
                "advertise": True,
                "web": True,
                "auth": "primary",
                "primary": None,
                "name": NODE_NAME,
            }
        )
        + "\n",
        encoding="utf-8",
    )


def _seed_disposable_home(home: Path, codex_home: Path) -> None:
    _write_primary_advertise(home)

    night = codex_home / "night"
    (night / "tasks").mkdir(parents=True, exist_ok=True)
    rows: list[tuple[str, dict[str, Any]]] = [
        ("t1", {"status": "queued", "task": "Check the build"}),
        ("t2", {"status": "interrupted", "task": "Rerun the slow suite"}),
        ("t0", {"status": "done", "task": "Earlier job", "decision": "taken"}),
    ]
    for task_id, fields in rows:
        (night / "tasks" / f"{task_id}.json").write_text(
            json.dumps({"id": task_id, "repo": "/nonexistent", **fields}),
            encoding="utf-8",
        )
    (night / "reports").mkdir(parents=True, exist_ok=True)
    (night / "reports" / "2026-12-01.md").write_text("# report\n", encoding="utf-8")
    NightShiftAutomations.write_window(
        codex_home, "22:00-06:00", active=True, now_ms=1_764_890_000_000
    )

    gate_dir = home / ".local/state/dreamference/model-gate"
    gate_dir.mkdir(parents=True, exist_ok=True)
    (gate_dir / PAUSE_FILE).write_text(
        json.dumps({"since": 1_764_890_000, "until": PAUSED_UNTIL_EPOCH}),
        encoding="utf-8",
    )

    ForgeSettings.write_secret("owner-password", "contract-owner-pass")
    ForgeSettings.write_secret("admin-token", "a" * 40)
    ForgeSettings.set_enabled(True)
    ForgeSettings.update_state(role="record")
    ForgeGithubMirror.save_settings(True, "contract-account")
    ForgeSettings.write_secret(
        "github-mirror-status.json",
        json.dumps(
            {
                "at": 1_764_900_000,
                "repositories": {
                    "owner/alpha": {"ok": True},
                    "owner/held": {"ok": True, "held": {"feat-a": "reason"}},
                },
            }
        ),
    )
    ForgeSettings.write_secret(
        "backup-status.json",
        json.dumps(
            {
                "at": 1_764_890_000,
                "ok": True,
                "set": "forge-20261205-063000",
                "sent_to": ["node-b"],
            }
        ),
    )
    data = ForgeSettings.data_dir()
    (data / "git/owner/alpha.git").mkdir(parents=True, exist_ok=True)
    (data / "git/owner/alpha.git/objects").write_bytes(b"x" * 2048)
    (data / "log").mkdir(parents=True, exist_ok=True)
    (data / "log/forgejo.log").write_bytes(b"y" * 512)
    dumps = ForgeSettings.share_dir() / "dumps"
    dumps.mkdir(parents=True, exist_ok=True)
    (dumps / "dump.zip").write_bytes(b"z" * 256)
    (data / "gitea.db").write_bytes(b"d" * 128)


def _write_hermetic_ragon_admin(
    home: Path,
    *,
    fake_docker_dir: Path,
    fake_airgapped: str,
    forge_api_port: int,
) -> Path:
    bin_dir = home / ".local/bin"
    fake_docker_bin = fake_docker_dir / "bin"
    body = f"""#!/usr/bin/env python3
import os
import shutil
import socket
import sys

os.environ["FAKE_DOCKER_DIR"] = {str(fake_docker_dir)!r}
os.environ["PATH"] = {str(fake_docker_bin)!r} + os.pathsep + os.environ.get("PATH", "")
sys.path.insert(0, {str(REPO_ROOT)!r})

socket.gethostname = lambda: {NODE_NAME!r}
shutil.disk_usage = lambda _p: type(
    "_Usage", (), {{"total": 500_000_000_000, "used": 284_600_000_000, "free": {FIXED_FREE_BYTES}}}
)()

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.forge.forge_container import ForgeContainer

AirgappedResolver.binary = classmethod(lambda cls: {fake_airgapped!r})
ForgeContainer.http_port = {forge_api_port}

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

sys.exit(DreamferenceCLIController.run_cli(sys.argv[1:]))
"""
    return write_python_standin(bin_dir, "ragon-admin", body)


class _WebClient:
    def __init__(self, port: int) -> None:
        self.port = port
        self.origin = f"http://127.0.0.1:{port}"
        self.cookies: dict[str, str] = {}
        self.bearer: str | None = None

    def request(
        self,
        method: str,
        path: str,
        body: dict[str, Any] | None = None,
        *,
        include_origin: bool = True,
    ) -> tuple[int, Any]:
        headers: dict[str, str] = {"Accept": "application/json"}
        if include_origin:
            headers["Origin"] = self.origin
        if self.cookies:
            headers["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        if self.bearer:
            headers["Authorization"] = f"Bearer {self.bearer}"
        payload: bytes | None = None
        if body is not None:
            payload = json.dumps(body).encode("utf-8")
            headers["Content-Type"] = "application/json"
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        try:
            conn.request(method, path, body=payload, headers=headers)
            resp = conn.getresponse()
            raw = resp.read().decode("utf-8", "replace")
            for header in resp.headers.get_all("Set-Cookie") or []:
                name, _, rest = header.partition("=")
                self.cookies[name.strip()] = rest.split(";", 1)[0]
            parsed: Any = raw
            if raw.strip():
                with contextlib.suppress(ValueError):
                    parsed = json.loads(raw)
            else:
                parsed = None
            return resp.status, parsed
        finally:
            conn.close()


def _wait_for_web_ready(web_proc: subprocess.Popen[str], client: _WebClient) -> None:
    deadline = time.monotonic() + 30.0
    while time.monotonic() < deadline:
        assert web_proc.poll() is None, (
            f"ragon web serve exited early: {web_proc.stderr.read() if web_proc.stderr else ''}"
        )
        with contextlib.suppress(OSError):
            status, _ = client.request("GET", "/ragon/v1/setup", include_origin=False)
            if status in (200, 401, 404):
                return
        time.sleep(0.1)
    pytest.fail("ragon web serve did not start listening in time")


def _sign_in_and_query_admin(client: _WebClient) -> dict[str, Any]:
    login_status, login_body = client.request(
        "POST",
        "/api/admin/v1/access/logins",
        {
            "username": ADMIN_USER,
            "password": ADMIN_PASSWORD,
            "create": False,
            "remember_device": True,
        },
    )
    assert login_status == 200, login_body
    client.bearer = str(login_body["access_token"])
    assert any(name.startswith("ragon_browser_device_") for name in client.cookies)

    sess_status, sess_body = client.request(
        "POST",
        "/api/admin/v1/access/session",
        {"refresh_token": str(login_body["refresh_token"])},
    )
    assert sess_status == 200, sess_body

    nodes_status, nodes_body = client.request("POST", "/api/admin/nodes", {})
    assert nodes_status == 200, nodes_body
    cat_status, cat_body = client.request("POST", "/api/admin/catalogue", {})
    assert cat_status == 200, cat_body
    ops_status, ops_body = client.request(
        "GET",
        f"/api/admin/v1/nodes/{NODE_ID}/operations?pageSize=200",
        include_origin=False,
    )
    assert ops_status == 200, ops_body

    run_answers: dict[str, Any] = {}
    for idx, action in enumerate(("night.status", "forge.status", "forge.storage"), start=1):
        st, body = client.request(
            "POST",
            "/api/admin/run",
            {
                "node": NODE_ID,
                "action": action,
                "inputs": {},
                "nonce": f"00000000-0000-4000-8000-{idx:012d}",
            },
        )
        assert st == 200 and body["ok"] is True, (action, st, body)
        run_answers[action] = body

    v1_answers: dict[str, Any] = {}
    for key, v1_path in (
        ("v1/night.status", f"/api/admin/v1/nodes/{NODE_ID}/night-shift/status"),
        ("v1/forge.status", f"/api/admin/v1/nodes/{NODE_ID}/forge"),
        ("v1/forge.storage", f"/api/admin/v1/nodes/{NODE_ID}/forge/storage"),
    ):
        st, body = client.request("GET", v1_path, include_origin=False)
        assert st == 200, (key, st, body)
        v1_answers[key] = body

    kept_actions = {
        k: cat_body["actions"][k] for k in KEPT_CATALOGUE_ACTIONS if k in cat_body["actions"]
    }
    kept_messages = {
        k: cat_body["messages"][k]
        for k in KEPT_CATALOGUE_MESSAGES
        if k in cat_body.get("messages", {})
    }
    return {
        "node": {"id": NODE_ID, "name": NODE_NAME, "webPort": WEB_PORT},
        "night.status": run_answers["night.status"]["result"]["fields"],
        "forge.status": run_answers["forge.status"]["result"]["fields"],
        "forge.storage": run_answers["forge.storage"]["result"]["fields"],
        "web": {
            "admin/nodes": nodes_body,
            "admin/catalogue": {"actions": kept_actions, "messages": kept_messages},
            "admin/v1/operations": ops_body,
            "run/night.status": run_answers["night.status"],
            "run/forge.status": run_answers["forge.status"],
            "run/forge.storage": run_answers["forge.storage"],
            **v1_answers,
        },
    }


def _normalize_web_fixture(raw: dict[str, Any], live_port: int) -> dict[str, Any]:
    live_origin = f"http://127.0.0.1:{live_port}"
    fixed_origin = f"http://127.0.0.1:{FIXED_WEB_PORT}"
    text = json.dumps(raw, sort_keys=True).replace(live_origin, fixed_origin)
    normalized: dict[str, Any] = json.loads(text)
    nodes_body = normalized["web"]["admin/nodes"]
    if isinstance(nodes_body, dict) and "here" in nodes_body:
        nodes_body["here"] = 1
    for key in ("v1/night.status", "v1/forge.status", "v1/forge.storage"):
        v1_body = normalized["web"].get(key)
        if isinstance(v1_body, dict):
            v1_body.pop("requestId", None)
    return normalized


def _install_running_fake_docker(
    docker_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    status: str = "running",
    data_dir: Path | None = None,
) -> FakeDocker:
    """Docker with a forge container on `data_dir`: this account's own folder when none is given."""
    docker = FakeDocker.install(docker_dir, monkeypatch)
    docker_state = {
        "containers": {
            "ragon-forge": {
                "status": status,
                "network": "ragon-forge",
                "mounts": {WORK_DIR: str(data_dir or ForgeSettings.data_dir())},
            }
        },
        "networks": ["ragon-forge"],
    }
    (docker_dir / "state.json").write_text(json.dumps(docker_state), encoding="utf-8")
    script = docker_dir / "bin/docker"
    old_block = (
        'if argv[0] == "inspect":\n'
        '    box = state["containers"].get(argv[1])\n'
        "    if box is None:\n"
        '        fail("Error: No such object: " + argv[1])\n'
        '    print(box["status"] if "State.Status" in argv[-1] else box["network"])\n'
        "    sys.exit(0)"
    )
    new_block = (
        'if argv[0] == "inspect":\n'
        '    target = [a for a in argv[1:] if not a.startswith("-") and "{{" not in a][-1]\n'
        '    box = state["containers"].get(target)\n'
        "    if box is None:\n"
        '        fail("Error: No such object: " + target)\n'
        '    fmt = " ".join(argv[1:])\n'
        '    if "State.Running" in fmt:\n'
        "        import re\n"
        '        fmt = argv[argv.index("-f") + 1]\n'
        '        fmt = fmt.replace("{{.Id}}", "f" * 64)\n'
        '        fmt = fmt.replace("{{.State.Running}}", str(box["status"] == "running").lower())\n'
        '        mount = r\'{{range .Mounts}}.*?[.]Destination "([^"]+)".*?{{end}}{{end}}\'\n'
        '        print(re.sub(mount, lambda m: box["mounts"].get(m[1], ""), fmt))\n'
        "    else:\n"
        '        print(box["status"] if "State.Status" in fmt else box["network"])\n'
        "    sys.exit(0)"
    )
    text = script.read_text(encoding="utf-8")
    assert old_block in text
    script.write_text(text.replace(old_block, new_block), encoding="utf-8")
    return docker


def _collect_live_web_contract(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    fake_ragon_airgapped: str,
    ragon_bin: str,
) -> dict[str, Any]:
    home = tmp_path / "web-home"
    codex_home = home / ".ragon"
    home.mkdir(parents=True)
    codex_home.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr(
        "dreamference.vllm_server.model_gate.GATE_DIR",
        home / ".local/state/dreamference/model-gate",
    )

    docker_dir = tmp_path / "fake-docker"
    docker = _install_running_fake_docker(docker_dir, monkeypatch)
    _seed_disposable_home(home, codex_home)
    _write_primary_advertise(home)

    forge_server, forge_port = _start_forgejo_api_server()
    admin_bin = _write_hermetic_ragon_admin(
        home,
        fake_docker_dir=docker_dir,
        fake_airgapped=fake_ragon_airgapped,
        forge_api_port=forge_port,
    )

    store = AccountsStore(tmp_path / "accounts/accounts.db", primary_name=NODE_NAME)
    admin_user = store.create_user(ADMIN_USER, ADMIN_PASSWORD)
    accounts_httpd = AccountsService.server(AccountsService.build(store), port=0)
    threading.Thread(target=accounts_httpd.serve_forever, daemon=True).start()
    accounts_port = int(accounts_httpd.server_address[1])

    state_dir = codex_home / "web"
    state_dir.mkdir(parents=True, exist_ok=True)
    (state_dir / "served-account.json").write_text(
        json.dumps({"user_id": str(admin_user["user_id"]), "username": ADMIN_USER}) + "\n",
        encoding="utf-8",
    )

    web_port = _free_port()
    web_env = {
        **os.environ,
        "HOME": str(home),
        "USERPROFILE": str(home),
        "CODEX_HOME": str(codex_home),
        "DREAMFERENCE_VLLM_HOST": "http://127.0.0.1:9",
        "RAGON_ADMIN_BIN": str(admin_bin),
    }
    web_proc = subprocess.Popen(
        [
            ragon_bin,
            "web",
            "serve",
            "--port",
            str(web_port),
            "--accounts-port",
            str(accounts_port),
        ],
        cwd=home,
        env=web_env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        client = _WebClient(web_port)
        _wait_for_web_ready(web_proc, client)
        payload = _sign_in_and_query_admin(client)
        assert docker.argv(), "real ForgeContainer.running() must invoke the docker stand-in"
        return _normalize_web_fixture(payload, web_port)
    finally:
        web_proc.terminate()
        try:
            web_proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            web_proc.kill()
            web_proc.wait(timeout=10)
        accounts_httpd.shutdown()
        accounts_httpd.server_close()
        forge_server.shutdown()
        forge_server.server_close()


def _runner_direct_fields(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, **container: Any
) -> dict[str, dict[str, Any]]:
    home = tmp_path / "runner-home"
    codex_home = home / ".ragon"
    home.mkdir(parents=True)
    codex_home.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr(
        "dreamference.vllm_server.model_gate.GATE_DIR",
        home / ".local/state/dreamference/model-gate",
    )

    _install_running_fake_docker(tmp_path / "runner-docker", monkeypatch, **container)
    _seed_disposable_home(home, codex_home)
    NodeSettings.save(advertise=True, web=True)
    _write_primary_advertise(home)

    forge_server, forge_port = _start_forgejo_api_server()
    try:
        monkeypatch.setattr(ForgeContainer, "http_port", forge_port)
        monkeypatch.setattr(
            ForgeStorage, "free_gb", classmethod(lambda cls: FIXED_FREE_BYTES / 1_000_000_000)
        )
        monkeypatch.setattr("socket.gethostname", lambda: NODE_NAME)

        night = AdminRunner.run({"action": "night.status", "inputs": {}}, airgapped=False)
        status = AdminRunner.run(
            {"action": "forge.status", "inputs": {}}, platform="linux", airgapped=False
        )
        storage = AdminRunner.run(
            {"action": "forge.storage", "inputs": {}}, platform="linux", airgapped=False
        )
        for answer in (night, status, storage):
            assert answer["ok"] is True
        return {
            "night.status": night["fields"],
            "forge.status": status["fields"],
            "forge.storage": storage["fields"],
        }
    finally:
        forge_server.shutdown()
        forge_server.server_close()


@pytest.mark.parametrize(
    ("status", "owned", "shown", "counted"),
    [
        ("running", True, True, True),
        ("exited", True, False, False),
        # Another account's forge is not this node's, but it takes the same machine's memory.
        ("running", False, False, True),
    ],
)
def test_a_forge_container_shows_on_the_admin_page_and_counts_in_the_memory_budget(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    status: str,
    owned: bool,
    shown: bool,
    counted: bool,
) -> None:
    """From Docker's own answer: only the `docker` command is a stand-in."""
    data_dir = None if owned else tmp_path / "other-account/forge/data"
    page = _runner_direct_fields(tmp_path, monkeypatch, status=status, data_dir=data_dir)[
        "forge.status"
    ]

    assert page["running"] is shown
    assert page["repositoryCount"] == (2 if shown else None)
    assert ForgeService.memory_allowance_gb() == (MEMORY_CAP_GIB * GIB_IN_GB if counted else 0.0)


def test_runner_answers_match_the_contract_the_admin_pages_parse(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Offline Python contract check: real `AdminRunner.run` matches the shared `ragon web` fixture."""
    direct = _runner_direct_fields(tmp_path, monkeypatch)
    pinned = json.loads(FIXTURE.read_text(encoding="utf-8"))

    assert [row["text"] for row in direct["night.status"]["queue"]] == [
        "Check the build",
        "Rerun the slow suite",
    ]
    assert direct["night.status"]["pausedUntil"] == PAUSED_UNTIL_ISO
    assert direct["forge.storage"]["usage"]["repositories"] == 2048
    assert direct["forge.storage"]["usage"]["dumps"] == 256
    assert direct["forge.storage"]["usage"]["other"] == 128

    assert pinned["night.status"] == direct["night.status"]
    assert pinned["web"]["run/night.status"]["result"]["fields"] == direct["night.status"]

    # `ragon web` projects `adminUrl` onto `forge.status` after running `AdminRunner`;
    # every other field in the fixture must match `AdminRunner`'s raw output byte-for-byte.
    web_forge = dict(pinned["forge.status"])
    assert web_forge.pop("adminUrl", None) == f"http://127.0.0.1:{FIXED_WEB_PORT}/forge/"
    web_forge.pop("linkRefused", None)
    assert web_forge == direct["forge.status"]

    assert pinned["forge.storage"] == direct["forge.storage"]
    assert pinned["web"]["run/forge.storage"]["result"]["fields"] == direct["forge.storage"]


@pytest.mark.installed_binary
def test_live_ragon_web_produces_the_shared_admin_ui_contract_fixture(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    fake_ragon_airgapped: str,
) -> None:
    """End-to-end producer check: real `ragon web serve` + `AccountsService` + `ragon-admin admin-exec`."""
    configured = os.environ.get("RAGON_BIN", "").strip()
    if not configured:
        if (
            os.environ.get("RAGON_RELEASE_GATE") == "1"
            or os.environ.get("RAGON_REGEN_CONTRACT") == "1"
        ):
            pytest.fail("RAGON_BIN is required for live ragon web contract verification")
        pytest.skip("set RAGON_BIN to run the live ragon web contract test")

    ragon_bin = Path(configured).resolve()
    if not ragon_bin.is_file() or not os.access(ragon_bin, os.X_OK):
        pytest.fail("RAGON_BIN must point to an executable ragon launcher")

    # A caller's override must never mask the helper generated from this checkout.
    inherited_admin = write_python_standin(
        tmp_path, "inherited-ragon-admin", "raise SystemExit('unexpected inherited admin helper')"
    )
    monkeypatch.setenv("RAGON_ADMIN_BIN", str(inherited_admin))
    live = _collect_live_web_contract(tmp_path, monkeypatch, fake_ragon_airgapped, str(ragon_bin))
    assert live["forge.status"]["adminUrl"] == f"http://127.0.0.1:{FIXED_WEB_PORT}/forge/"
    assert live["web"]["v1/forge.status"]["adminLink"] is None
    assert live["web"]["v1/forge.status"]["linkUnavailableReason"] == "unauthorized"
    assert live["web"]["v1/forge.storage"]["budgetBytes"] == 10_000_000_000
    assert live["web"]["v1/night.status"]["summary"].startswith("Night Shift enabled (22:00-06:00)")

    rendered = json.dumps(live, indent=2, sort_keys=True) + "\n"
    if os.environ.get("RAGON_REGEN_CONTRACT") == "1":
        FIXTURE.write_text(rendered, encoding="utf-8")
    assert FIXTURE.read_text(encoding="utf-8") == rendered, (
        "Live `ragon web` + `AdminRunner` output drifted from contract.fixture.json; "
        "regenerate with RAGON_BIN=... RAGON_REGEN_CONTRACT=1 pytest tests/test_admin_ui_contract.py"
    )
