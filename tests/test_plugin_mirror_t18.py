"""Conformance test T18 (S26, Q4, R10, V18): build, verify, serve and consume the plugin mirror.

Exercises the full offline pipeline on a machine with vendor hosts unreachable:
1. Build ``plugins-mirror.tar.zst`` via ``scripts/plugin_mirror.py`` (permissive SPDX allowlist,
   checksum verification, URL-free catalogue) and run ``verify`` offline.
2. Serve the verified mirror merged with a node-local plugin bundle on an HTTPS primary
   (``ModelGateTls`` + ``AccountsService`` + ``AccountsPluginMirror``), and forward through a
   secondary (``AccountsSecondary`` pinned to the primary's CA).
3. With every non-loopback connection blocked at ``socket.create_connection``, verify catalogue
   listing, featured IDs, search, skill content, unauthenticated HMAC-ticket bundle download and
   extraction, per-account install/uninstall, ``git clone`` of ``/ragon/v1/plugins.git``,
   secondary empty-list fallback when the primary is down, and launcher/patch invariants.
"""

import gzip
import hashlib
import importlib.util
import io
import json
import shutil
import socket
import ssl
import subprocess
import tarfile
import threading
import urllib.error
import urllib.request
from http.server import HTTPServer
from pathlib import Path
from typing import Any, Final

import pytest

from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_plugin_mirror import AccountsPluginMirror
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls

REPO_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
MIRROR_SCRIPT: Final[Path] = REPO_ROOT / "scripts" / "plugin_mirror.py"
ISSUER: Final[str] = "https://127.0.0.1"
PASS_ALICE: Final[str] = "Correct-Horse-Battery-Staple-91!"
CATALOGUE_URL: Final[str] = "https://vendor.invalid/catalogue.json"
VENDOR_HOSTS: Final[frozenset[str]] = frozenset({"vendor.invalid"})
PINNED_DATE: Final[str] = "2026-12-18"
HTTP_OK: Final[int] = 200
HTTP_UNAUTHORIZED: Final[int] = 401
HTTP_UNAVAILABLE: Final[int] = 503
EXPECTED_PLUGIN_COUNT: Final[int] = 3
LOOPBACK_HOSTS: Final[frozenset[str]] = frozenset({"127.0.0.1", "localhost", "::1"})

pytestmark = pytest.mark.skipif(
    shutil.which("zstd") is None or shutil.which("git") is None,
    reason="zstd and git are required for T18",
)


def _load_mirror_module() -> Any:
    spec = importlib.util.spec_from_file_location("plugin_mirror_t18", MIRROR_SCRIPT)
    if spec is None or spec.loader is None:
        raise RuntimeError("Could not load scripts/plugin_mirror.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _plugin_bundle(name: str, version: str, skill: str, mcp_name: str | None = None) -> bytes:
    """Build a deterministic ``.tar.gz`` plugin archive with ``plugin.json``, skill and optional MCP."""
    manifest: dict[str, Any] = {
        "name": name,
        "version": version,
        "license": "MIT",
        "description": f"{name} mirrored workflow plugin",
        "interface": {
            "displayName": name.replace("-", " ").title(),
            "category": "Developer Tools",
            "capabilities": ["Interactive"],
        },
    }
    files: dict[str, bytes] = {
        ".codex-plugin/plugin.json": json.dumps(manifest).encode(),
        f"skills/{skill}/SKILL.md": (
            f"---\nname: {skill}\ndescription: Execute {skill}\n---\n# {skill}\n"
        ).encode(),
    }
    if mcp_name:
        files[".mcp.json"] = json.dumps(
            {"mcpServers": {mcp_name: {"command": "echo", "args": [mcp_name]}}}
        ).encode()
    tar_buf = io.BytesIO()
    with tarfile.open(fileobj=tar_buf, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for rel_path, body in sorted(files.items()):
            info = tarfile.TarInfo(rel_path)
            info.size = len(body)
            info.mtime = 0
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(body))
    gz_buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=gz_buf, compresslevel=9, mtime=0) as gz:
        gz.write(tar_buf.getvalue())
    return gz_buf.getvalue()


def _build_verified_archive(mirror_mod: Any, archive_path: Path, work_dir: Path) -> None:
    """Build and verify ``plugins-mirror.tar.zst`` via ``scripts/plugin_mirror.py``."""
    alpha_tgz = _plugin_bundle("alpha-lint", "1.4.0", "lint-review", mcp_name="alpha_mcp")
    bravo_tgz = _plugin_bundle("bravo-docs", "2.1.0", "doc-check")
    closed_tgz = _plugin_bundle("closed-vendor", "9.9.0", "secret")
    catalogue = json.dumps(
        {
            "plugins": [
                {
                    "name": "alpha-lint",
                    "version": "1.4.0",
                    "license": "MIT",
                    "source_url": "https://vendor.invalid/alpha-lint.tgz",
                    "sha256": _sha256(alpha_tgz),
                },
                {
                    "name": "bravo-docs",
                    "version": "2.1.0",
                    "license": "Apache-2.0",
                    "source_url": "https://vendor.invalid/bravo-docs.tgz",
                    "sha256": _sha256(bravo_tgz),
                },
                {
                    "name": "closed-vendor",
                    "version": "9.9.0",
                    "license": "Proprietary",
                    "source_url": "https://vendor.invalid/closed.tgz",
                    "sha256": _sha256(closed_tgz),
                },
            ]
        }
    ).encode()
    payloads = {
        CATALOGUE_URL: catalogue,
        "https://vendor.invalid/alpha-lint.tgz": alpha_tgz,
        "https://vendor.invalid/bravo-docs.tgz": bravo_tgz,
    }

    def fake_transport(url: str) -> Any:
        return mirror_mod.Response(status=HTTP_OK, stream=io.BytesIO(payloads[url]))

    work_dir.mkdir(parents=True, exist_ok=True)
    note_path = work_dir / "vendor-egress.txt"
    built = mirror_mod.build(
        CATALOGUE_URL,
        _sha256(catalogue),
        PINNED_DATE,
        archive_path.parent,
        note_path,
        VENDOR_HOSTS,
        transport=fake_transport,
    )
    assert built == archive_path
    assert mirror_mod.verify(archive_path) == []
    assert not (archive_path.parent / "vendor-egress.txt").exists()


def _https_json(
    url: str,
    context: ssl.SSLContext,
    method: str = "GET",
    token: str | None = None,
    payload: bytes | None = None,
) -> tuple[int, Any]:
    headers: dict[str, str] = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if payload is not None:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=payload, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, context=context, timeout=10) as resp:
            return resp.status, json.loads(resp.read().decode())
    except urllib.error.HTTPError as err:
        raw = err.read().decode(errors="replace")
        body = json.loads(raw) if raw.startswith("{") else {"raw": raw}
        return err.code, body


def _https_bytes(url: str, context: ssl.SSLContext) -> tuple[int, bytes]:
    req = urllib.request.Request(url, method="GET")
    try:
        with urllib.request.urlopen(req, context=context, timeout=10) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as err:
        return err.code, err.read()


def _assert_catalogue_and_bundle_flow(base: str, client_ctx: ssl.SSLContext, token: str) -> None:
    """Exercise featured list, catalogue list, search, detail, skill, and ticketed bundle download."""
    status, featured = _https_json(
        f"{base}/backend-api/plugins/featured?platform=codex", client_ctx, token=token
    )
    assert status == HTTP_OK
    assert set(featured) == {"alpha-lint", "bravo-docs", "local-ops"}
    assert "closed-vendor" not in featured

    status, listing = _https_json(
        f"{base}/backend-api/ps/plugins/list?limit=10", client_ctx, token=token
    )
    assert status == HTTP_OK
    assert len(listing["plugins"]) == EXPECTED_PLUGIN_COUNT
    by_id = {item["id"]: item for item in listing["plugins"]}
    assert by_id["alpha-lint"]["release"]["version"] == "1.4.0"
    assert by_id["local-ops"]["release"]["display_name"] == "Local Ops"

    status, found = _https_json(
        f"{base}/backend-api/ps/plugins/search?q=alpha", client_ctx, token=token
    )
    assert status == HTTP_OK
    assert [item["id"] for item in found["plugins"]] == ["alpha-lint"]

    status, detail = _https_json(
        f"{base}/backend-api/ps/plugins/alpha-lint?includeDownloadUrls=true",
        client_ctx,
        token=token,
    )
    assert status == HTTP_OK
    dl_url = detail["release"]["bundle_download_url"]
    assert dl_url.startswith(f"{base}/backend-api/ps/plugins/alpha-lint/bundle/")

    status, skill_doc = _https_json(
        f"{base}/backend-api/ps/plugins/alpha-lint/skills/lint-review", client_ctx, token=token
    )
    assert status == HTTP_OK
    assert "# lint-review" in skill_doc["skill_md_contents"]

    dl_status, bundle_bytes = _https_bytes(dl_url, client_ctx)
    assert dl_status == HTTP_OK
    with tarfile.open(fileobj=io.BytesIO(bundle_bytes), mode="r:gz") as tar:
        members = {member.name for member in tar.getmembers()}
    assert ".codex-plugin/plugin.json" in members
    assert "skills/lint-review/SKILL.md" in members

    forged = f"{base}/backend-api/ps/plugins/alpha-lint/bundle/9999999999-{'0' * 32}.tar.gz"
    forged_status, _ = _https_bytes(forged, client_ctx)
    assert forged_status == HTTP_UNAUTHORIZED


def _assert_install_and_git_clone(
    primary_url: str,
    secondary_url: str,
    client_ctx: ssl.SSLContext,
    token: str,
    ca_file: Path,
    clone_dir: Path,
) -> None:
    """Exercise secondary->primary install/uninstall state and git clone of plugins.git."""
    status, _ = _https_json(
        f"{secondary_url}/backend-api/ps/plugins/alpha-lint/install",
        client_ctx,
        method="POST",
        token=token,
        payload=b"{}",
    )
    assert status == HTTP_OK
    status, installed = _https_json(
        f"{primary_url}/backend-api/ps/plugins/installed", client_ctx, token=token
    )
    assert status == HTTP_OK
    assert [item["id"] for item in installed["plugins"]] == ["alpha-lint"]

    status, _ = _https_json(
        f"{secondary_url}/backend-api/ps/plugins/alpha-lint/uninstall",
        client_ctx,
        method="POST",
        token=token,
        payload=b"{}",
    )
    assert status == HTTP_OK
    status, after_uninstall = _https_json(
        f"{primary_url}/backend-api/ps/plugins/installed", client_ctx, token=token
    )
    assert status == HTTP_OK
    assert after_uninstall["plugins"] == []

    subprocess.run(
        [
            "git",
            "-c",
            f"http.sslCAInfo={ca_file}",
            "-c",
            f"http.extraHeader=Authorization: Bearer {token}",
            "clone",
            "-q",
            f"{primary_url}/ragon/v1/plugins.git",
            str(clone_dir),
        ],
        check=True,
    )
    assert (clone_dir / ".agents" / "plugins" / "marketplace.json").is_file()
    assert (clone_dir / "plugins" / "alpha-lint" / ".codex-plugin" / "plugin.json").is_file()
    assert not (clone_dir / "plugins" / "closed-vendor").exists()


def test_t18_build_verify_and_serve_primary_and_secondary_with_vendor_unreachable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """T18 end-to-end: build, verify offline, serve over HTTPS primary & secondary with zero vendor egress."""
    mirror_mod = _load_mirror_module()
    archive_path = tmp_path / "ragon" / "plugins-mirror.tar.zst"
    _build_verified_archive(mirror_mod, archive_path, tmp_path / "build-notes")

    local_dir = tmp_path / "ragon" / "plugins-local"
    local_dir.mkdir(parents=True)
    (local_dir / "local-ops.tar.gz").write_bytes(_plugin_bundle("local-ops", "0.3.0", "ops-run"))

    tls_dir = ModelGateTls.ensure(tmp_path / "tls", ["localhost", "127.0.0.1"])
    ca_file = tls_dir / CA_CERT

    state_dir = tmp_path / "accounts"
    store = AccountsStore(
        state_dir / "accounts.db", primary_name="spark-1", audit_sink=lambda _: None
    )
    signer = AccountsJwt(state_dir / "signing-key.pem", ISSUER, "node-p1", "spark-1")
    oauth = AccountsOauth(store, signer)
    oauth.plugins = AccountsPluginMirror(
        oauth,
        archive_path=archive_path,
        local_index_dir=local_dir,
        airgapped=lambda: False,
    )
    alice = store.create_user("t-alice", PASS_ALICE)
    token = oauth.new_session(alice, "codex-cli", "client-1")["access_token"]

    primary_srv = HTTPServer(("127.0.0.1", 0), AccountsService.handler_class(oauth))
    server_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    server_ctx.load_cert_chain(tls_dir / SERVER_CERT, tls_dir / SERVER_KEY)
    primary_srv.socket = server_ctx.wrap_socket(primary_srv.socket, server_side=True)
    primary_url = f"https://127.0.0.1:{primary_srv.server_address[1]}"
    threading.Thread(target=primary_srv.serve_forever, daemon=True).start()

    secondary = AccountsSecondary(primary_url, ca_file=ca_file)
    secondary_srv = HTTPServer(("127.0.0.1", 0), AccountsService.handler_class(secondary))
    sec_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    sec_ctx.load_cert_chain(tls_dir / SERVER_CERT, tls_dir / SERVER_KEY)
    secondary_srv.socket = sec_ctx.wrap_socket(secondary_srv.socket, server_side=True)
    secondary_url = f"https://127.0.0.1:{secondary_srv.server_address[1]}"
    threading.Thread(target=secondary_srv.serve_forever, daemon=True).start()

    real_connect = socket.create_connection

    def loopback_only_connect(address: Any, *args: Any, **kwargs: Any) -> socket.socket:
        host = str(address[0])
        if host not in LOOPBACK_HOSTS:
            raise ConnectionRefusedError(f"T18 egress guard blocked external connection to {host}")
        return real_connect(address, *args, **kwargs)

    monkeypatch.setattr(socket, "create_connection", loopback_only_connect)

    client_ctx = ssl.create_default_context(cafile=str(ca_file))
    client_ctx.check_hostname = False

    try:
        _assert_catalogue_and_bundle_flow(primary_url, client_ctx, token)
        _assert_catalogue_and_bundle_flow(secondary_url, client_ctx, token)
        _assert_install_and_git_clone(
            primary_url, secondary_url, client_ctx, token, ca_file, tmp_path / "cloned-plugins"
        )
    finally:
        secondary_srv.shutdown()
        secondary_srv.server_close()
        primary_srv.shutdown()
        primary_srv.server_close()


def test_t18_secondary_returns_empty_catalogue_when_primary_is_down() -> None:
    """Spec §3.2 V18: an unreachable primary yields empty plugin lists on GET and 503 on mutations."""
    secondary = AccountsSecondary(
        "https://primary.invalid:8000",
        transport=lambda *_args: (_ for _ in ()).throw(OSError("down")),
    )
    for route, expected in (
        (
            "/backend-api/ps/plugins/list?limit=5",
            {"plugins": [], "pagination": {"next_page_token": None}},
        ),
        (
            "/backend-api/ps/plugins/search?query=x",
            {"plugins": [], "pagination": {"next_page_token": None}},
        ),
        (
            "/backend-api/ps/plugins/installed",
            {"plugins": [], "pagination": {"next_page_token": None}},
        ),
        ("/backend-api/ps/plugins/suggested/codex", {"enabled": False, "plugins": []}),
        ("/backend-api/plugins/featured", []),
    ):
        status, _, body = secondary.handle("GET", route, {"authorization": "Bearer tok"}, b"")
        assert (status, body) == (HTTP_OK, expected), route

    status, _, _ = secondary.handle(
        "POST", "/backend-api/ps/plugins/alpha-lint/install", {"authorization": "Bearer tok"}, b"{}"
    )
    assert status == HTTP_UNAVAILABLE


def test_t18_launcher_lifts_remote_plugin_keeps_sharing_closed_and_gates_airgap() -> None:
    """Verify launcher, forwarder, and patch invariants enabling the primary's plugin mirror."""
    plugins_rs = (REPO_ROOT / "ragon-rs" / "src" / "plugins.rs").read_text(encoding="utf-8")
    assert 'pub const VENDOR_FEATURES: [&str; 1] = ["plugin_sharing"];' in plugins_rs
    assert 'pub const REMOTE_OFF_AT_ON: &str = "features.remote_plugin=false";' in plugins_rs

    patch_0015 = (REPO_ROOT / "codex-patches" / "0015-no-vendor-network.patch").read_text(
        encoding="utf-8"
    )
    assert 'if config.chatgpt_base_url.contains("chatgpt.com") {' in patch_0015
    assert "no startup sync of OpenAI's curated plugins" in patch_0015

    forward_rs = (REPO_ROOT / "ragon-rs" / "web" / "src" / "accounts_forward.rs").read_text(
        encoding="utf-8"
    )
    for prefix in (
        '"/backend-api/plugins/featured"',
        '"/backend-api/ps/plugins"',
        '"/ragon/v1/plugins.git"',
    ):
        assert prefix in forward_rs, prefix
