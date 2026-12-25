"""Tests for primary and secondary plugin mirror serving (V18 serve, AUTH §5.9, Q4, R10)."""

import gzip
import hashlib
import io
import json
import shutil
import subprocess
import tarfile
import threading
import urllib.request
from http.server import HTTPServer
from pathlib import Path
from typing import Any, Final

import pytest

from dreamference.accounts import accounts_plugin_mirror
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_plugin_mirror import AccountsPluginMirror
from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.vllm_server.model_gate_service import ModelGateService

ISSUER: Final[str] = "https://spark-1.local:8000"
PASS_A: Final[str] = "Correct-Horse-Battery-Staple-91!"
PASS_B: Final[str] = "Tr0ub4dor-And-3-Extra-Entropy-92!"
HTTP_OK: Final[int] = 200
HTTP_UNAUTHORIZED: Final[int] = 401
HTTP_FORBIDDEN: Final[int] = 403
HTTP_NOT_FOUND: Final[int] = 404
HTTP_UNAVAILABLE: Final[int] = 503

pytestmark = pytest.mark.skipif(shutil.which("zstd") is None, reason="zstd not installed")


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _make_plugin_bundle(name: str, version: str = "1.0.0", skill_name: str = "check") -> bytes:
    """Create a deterministic ``.tar.gz`` plugin bundle with ``plugin.json`` and one ``SKILL.md``."""
    files = {
        ".codex-plugin/plugin.json": json.dumps(
            {
                "name": name,
                "version": version,
                "license": "MIT",
                "description": f"Plugin {name} description",
                "interface": {"displayName": name.title(), "category": "Developer Tools"},
            }
        ).encode(),
        f"skills/{skill_name}/SKILL.md": (
            f"---\nname: {skill_name}\ndescription: Run {skill_name}\n---\n# {skill_name}\n"
        ).encode(),
    }
    tar_buf = io.BytesIO()
    with tarfile.open(fileobj=tar_buf, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for rel_path, content in sorted(files.items()):
            info = tarfile.TarInfo(rel_path)
            info.size = len(content)
            info.mtime = 0
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(content))
    gz_buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=gz_buf, compresslevel=9, mtime=0) as gz:
        gz.write(tar_buf.getvalue())
    return gz_buf.getvalue()


def _write_mirror_archive(path: Path) -> dict[str, bytes]:
    """Write a verified ``plugins-mirror.tar.zst`` archive holding ``alpha`` and ``beta``."""
    alpha = _make_plugin_bundle("alpha", "1.2.0", "alpha-skill")
    beta = _make_plugin_bundle("beta", "2.0.0", "beta-skill")
    catalogue_entries = [
        {
            "name": "alpha",
            "version": "1.2.0",
            "license": "MIT",
            "path": "plugins/alpha/source.tar.gz",
            "source_path": "plugins/alpha/source.tar.gz",
            "sha256": _sha256(alpha),
            "display_name": "Alpha",
            "description": "Alpha workflow tool",
            "short_description": "Alpha workflow tool",
            "long_description": "Alpha long workflow tool",
            "developer_name": "Ragon Test",
            "category": "Developer Tools",
            "capabilities": ["Interactive"],
            "brand_color": "#224466",
            "default_prompts": ["Check alpha"],
            "keywords": ["alpha", "lint"],
            "installation_policy": "AVAILABLE",
            "authentication_policy": "ON_INSTALL",
            "skills": [{"name": "alpha-skill", "description": "Run alpha-skill"}],
            "mcp_servers": [{"key": "alpha-mcp"}],
        },
        {
            "name": "beta",
            "version": "2.0.0",
            "license": "Apache-2.0",
            "path": "plugins/beta/source.tar.gz",
            "source_path": "plugins/beta/source.tar.gz",
            "sha256": _sha256(beta),
            "display_name": "Beta",
            "description": "Beta deployment helper",
            "category": "Productivity",
            "keywords": ["deploy"],
            "skills": [{"name": "beta-skill", "description": "Run beta-skill"}],
            "mcp_servers": [],
        },
    ]
    cat_bytes = json.dumps({"schema": 1, "plugins": catalogue_entries}, indent=2).encode()
    files = {
        "catalogue.json": cat_bytes,
        "plugins/alpha/source.tar.gz": alpha,
        "plugins/beta/source.tar.gz": beta,
    }
    manifest = {
        "schema": 1,
        "pinned_date": "2026-12-18",
        "catalogue_sha256": _sha256(cat_bytes),
        "plugins": [
            {
                "name": e["name"],
                "version": e["version"],
                "license": e["license"],
                "path": e["path"],
                "sha256": e["sha256"],
            }
            for e in catalogue_entries
        ],
        "files": {k: _sha256(v) for k, v in sorted(files.items())},
    }
    tar_buf = io.BytesIO()
    with tarfile.open(fileobj=tar_buf, mode="w", format=tarfile.PAX_FORMAT) as tar:
        all_members = {"manifest.json": json.dumps(manifest).encode(), **files}
        for name, data in sorted(all_members.items()):
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mtime = 0
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    compressed = subprocess.check_output(["zstd", "-q", "-c"], input=tar_buf.getvalue())
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(compressed)
    return {"alpha": alpha, "beta": beta}


def _primary_setup(
    tmp_path: Path, airgapped_state: list[bool] | None = None
) -> tuple[AccountsOauth, str, str, Path, Path]:
    """Create a primary ``AccountsOauth`` with two signed-in accounts and a verified mirror."""
    state_dir = tmp_path / "accounts"
    store = AccountsStore(
        state_dir / "accounts.db", primary_name="spark-1", audit_sink=lambda _: None
    )
    signer = AccountsJwt(state_dir / "signing-key.pem", ISSUER, "node-p1", "spark-1")
    oauth = AccountsOauth(store, signer)
    archive = tmp_path / "ragon" / "plugins-mirror.tar.zst"
    local_dir = tmp_path / "ragon" / "plugins-local"
    flag = airgapped_state if airgapped_state is not None else [False]
    oauth.plugins = AccountsPluginMirror(
        oauth,
        archive_path=archive,
        local_index_dir=local_dir,
        airgapped=lambda: flag[0],
    )
    user_a = store.create_user("t-alice", PASS_A)
    user_b = store.create_user("t-bob", PASS_B)
    tok_a = oauth.new_session(user_a, "codex-cli", "box-a")["access_token"]
    tok_b = oauth.new_session(user_b, "codex-cli", "box-b")["access_token"]
    return oauth, tok_a, tok_b, archive, local_dir


def test_gate_routes_plugin_paths_to_accounts_service() -> None:
    """Confirm ``ModelGateService`` forwards all plugin mirror prefixes to the accounts service."""
    for path in (
        "/backend-api/ps/plugins/list?scope=GLOBAL",
        "/backend-api/ps/plugins/alpha",
        "/backend-api/plugins/featured?platform=codex",
        "/ragon/v1/plugins.git/info/refs",
    ):
        assert ModelGateService.is_account_route(path), path


def test_local_plugin_file_limit_is_checked_before_open(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Keep a bundle at the file limit and skip an oversized file before opening it."""
    oauth, _, _, _, local_dir = _primary_setup(tmp_path)
    local_dir.mkdir(parents=True)
    bundle = _make_plugin_bundle("small")
    (local_dir / "small.tar.gz").write_bytes(bundle)
    oversized = local_dir / "oversized.tar.gz"
    oversized.write_bytes(bundle + b"\0")
    monkeypatch.setattr(accounts_plugin_mirror, "MAX_MEMBER_BYTES", len(bundle))
    real_open = Path.open

    def checked_open(path: Path, *args: Any, **kwargs: Any) -> Any:
        assert path != oversized
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(Path, "open", checked_open)
    snapshot = oauth.plugins.snapshot()
    assert snapshot is not None
    assert set(snapshot[1]) == {"small"}


def test_local_plugin_read_is_bounded_after_size_check(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Read at most the file limit plus one byte if the file grows before it opens."""
    oauth, _, _, _, local_dir = _primary_setup(tmp_path)
    local_dir.mkdir(parents=True)
    path = local_dir / "growing.tar.gz"
    bundle = _make_plugin_bundle("growing")
    path.write_bytes(bundle)
    monkeypatch.setattr(accounts_plugin_mirror, "MAX_MEMBER_BYTES", len(bundle))
    real_open = Path.open

    class GrowingFile(io.BytesIO):
        def read(self, size: int = -1) -> bytes:
            assert 0 < size <= len(bundle) + 1 - self.tell()
            return super().read(size)

    def open_after_growth(candidate: Path, *args: Any, **kwargs: Any) -> Any:
        if candidate == path:
            return GrowingFile(bundle + b"\0" * 8)
        return real_open(candidate, *args, **kwargs)

    monkeypatch.setattr(Path, "open", open_after_growth)
    snapshot = oauth.plugins.snapshot()
    assert snapshot is not None
    assert snapshot[1] == {}


def test_snapshot_bundle_budget_covers_mirror_and_local_plugins(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Charge the merged snapshot, credit local overrides and skip over-budget candidates."""
    oauth, _, _, archive, local_dir = _primary_setup(tmp_path)
    archived = _write_mirror_archive(archive)
    local_dir.mkdir()
    replacement = _make_plugin_bundle("alpha", "9.0.0")
    small = _make_plugin_bundle("z-small")
    (local_dir / "alpha.tar.gz").write_bytes(replacement)
    (local_dir / "large.tar.gz").write_bytes(_make_plugin_bundle("large") + b"\0" * 128)
    (local_dir / "z-small.tar.gz").write_bytes(small)
    budget = len(archived["beta"]) + len(replacement) + len(small)
    monkeypatch.setattr(accounts_plugin_mirror, "MAX_SNAPSHOT_BUNDLE_BYTES", budget)

    snapshot = oauth.plugins.snapshot()
    assert snapshot is not None
    assert {name: item["bundle"] for name, item in snapshot[1].items()} == {
        "alpha": replacement,
        "beta": archived["beta"],
        "z-small": small,
    }
    assert oauth.plugins.snapshot() == snapshot


def test_snapshot_rejects_mirror_over_bundle_budget(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Reject a verified mirror whose bundles alone exceed the snapshot budget."""
    oauth, _, _, archive, _ = _primary_setup(tmp_path)
    archived = _write_mirror_archive(archive)
    budget = sum(len(bundle) for bundle in archived.values()) - 1
    monkeypatch.setattr(accounts_plugin_mirror, "MAX_SNAPSHOT_BUNDLE_BYTES", budget)

    assert oauth.plugins.snapshot() is None


def test_catalogue_list_search_suggested_featured_and_local_merge(tmp_path: Path) -> None:
    """Verify Codex directory listing, search, suggested, featured and local index merging."""
    oauth, tok_a, _, archive, local_dir = _primary_setup(tmp_path)
    _write_mirror_archive(archive)
    local_dir.mkdir(parents=True)
    (local_dir / "local-tool.tar.gz").write_bytes(_make_plugin_bundle("local-tool", "0.3.0"))

    auth = {"authorization": f"Bearer {tok_a}", "host": "spark-1.local:8000"}

    status, _, unauth_body = oauth.handle(
        "GET", "/backend-api/ps/plugins/list?scope=GLOBAL", {}, b""
    )
    assert status == HTTP_UNAUTHORIZED and "error" in unauth_body

    status, _, listed = oauth.handle("GET", "/backend-api/ps/plugins/list?scope=GLOBAL", auth, b"")
    assert status == HTTP_OK
    ids = [item["id"] for item in listed["plugins"]]
    assert ids == ["alpha", "beta", "local-tool"]
    alpha_item = listed["plugins"][0]
    assert alpha_item["scope"] == "GLOBAL"
    assert alpha_item["installation_policy"] == "AVAILABLE"
    assert alpha_item["authentication_policy"] == "ON_INSTALL"
    assert alpha_item["status"] == "AVAILABLE"
    assert alpha_item["release"]["bundle_download_url"] is None
    assert alpha_item["release"]["skills"][0]["name"] == "alpha-skill"
    assert alpha_item["release"]["mcp_servers"] == [{"key": "alpha-mcp"}]

    status, _, ws_list = oauth.handle(
        "GET", "/backend-api/ps/plugins/list?scope=WORKSPACE", auth, b""
    )
    assert status == HTTP_OK and ws_list["plugins"] == []

    status, _, page1 = oauth.handle(
        "GET", "/backend-api/ps/plugins/list?scope=GLOBAL&limit=2", auth, b""
    )
    assert [p["id"] for p in page1["plugins"]] == ["alpha", "beta"]
    assert page1["pagination"]["next_page_token"] == "2"
    status, _, page2 = oauth.handle(
        "GET", "/backend-api/ps/plugins/list?scope=GLOBAL&limit=2&pageToken=2", auth, b""
    )
    assert [p["id"] for p in page2["plugins"]] == ["local-tool"]
    assert page2["pagination"]["next_page_token"] is None

    status, _, searched = oauth.handle(
        "GET", "/backend-api/ps/plugins/search?q=deploy&scope=GLOBAL&limit=10", auth, b""
    )
    assert status == HTTP_OK and [p["id"] for p in searched["plugins"]] == ["beta"]

    status, _, suggested = oauth.handle(
        "GET", "/backend-api/ps/plugins/suggested/codex?scope=GLOBAL", auth, b""
    )
    assert status == HTTP_OK and suggested["enabled"] is True
    assert suggested["plugins"][0] == {"id": "alpha", "name": "alpha", "display_name": "Alpha"}

    status, _, featured = oauth.handle(
        "GET", "/backend-api/plugins/featured?platform=codex", auth, b""
    )
    assert status == HTTP_OK and featured == ["alpha", "beta", "local-tool"]


def test_detail_ticket_bundle_skill_and_per_user_install_isolation(tmp_path: Path) -> None:
    """Verify signed bundle download URLs work without auth headers and installs stay per-account."""
    oauth, tok_a, tok_b, archive, _ = _primary_setup(tmp_path)
    bundles = _write_mirror_archive(archive)
    auth_a = {"authorization": f"Bearer {tok_a}", "host": "spark-1.local:8000"}
    auth_b = {"authorization": f"Bearer {tok_b}", "host": "spark-1.local:8000"}

    status, _, detail = oauth.handle(
        "GET", "/backend-api/ps/plugins/alpha?includeDownloadUrls=true", auth_a, b""
    )
    assert status == HTTP_OK
    bundle_url = detail["release"]["bundle_download_url"]
    assert bundle_url.startswith("https://spark-1.local:8000/backend-api/ps/plugins/alpha/bundle/")
    bundle_path = "/" + bundle_url.split("://", 1)[1].split("/", 1)[1]

    # Unmodified Codex downloads bundle_download_url without sending Authorization.
    status, bundle_headers, raw_bundle = oauth.handle("GET", bundle_path, {}, b"")
    assert status == HTTP_OK
    assert bundle_headers["Content-Type"] == "application/gzip"
    assert raw_bundle == bundles["alpha"]

    # Forged ticket or wrong plugin id is refused with 401.
    forged = "/backend-api/ps/plugins/alpha/bundle/9999999999-" + ("0" * 32) + ".tar.gz"
    assert oauth.handle("GET", forged, {}, b"")[0] == HTTP_UNAUTHORIZED
    cross_plugin = bundle_path.replace("/alpha/", "/beta/")
    assert oauth.handle("GET", cross_plugin, {}, b"")[0] == HTTP_UNAUTHORIZED

    # Skill markdown read.
    status, _, skill_doc = oauth.handle(
        "GET", "/backend-api/ps/plugins/alpha/skills/alpha-skill", auth_a, b""
    )
    assert status == HTTP_OK and "# alpha-skill" in skill_doc["skill_md_contents"]

    # Install for account A does not appear in account B's installed list.
    status, _, mut = oauth.handle(
        "POST", "/backend-api/ps/plugins/alpha/install?includeAppsNeedingAuth=true", auth_a, b""
    )
    assert status == HTTP_OK and mut == {
        "id": "alpha",
        "enabled": True,
        "app_ids_needing_auth": [],
    }
    status, _, inst_a = oauth.handle(
        "GET", "/backend-api/ps/plugins/installed?includeDownloadUrls=true", auth_a, b""
    )
    assert status == HTTP_OK and len(inst_a["plugins"]) == 1
    assert inst_a["plugins"][0]["id"] == "alpha"
    assert inst_a["plugins"][0]["enabled"] is True
    assert inst_a["plugins"][0]["release"]["bundle_download_url"].startswith(
        "https://spark-1.local:8000/"
    )
    status, _, inst_b = oauth.handle("GET", "/backend-api/ps/plugins/installed", auth_b, b"")
    assert status == HTTP_OK and inst_b["plugins"] == []

    # Uninstall clears account A's installed list.
    status, _, uninst = oauth.handle("POST", "/backend-api/ps/plugins/alpha/uninstall", auth_a, b"")
    assert status == HTTP_OK and uninst["id"] == "alpha" and uninst["enabled"] is False
    status, _, inst_after = oauth.handle("GET", "/backend-api/ps/plugins/installed", auth_a, b"")
    assert status == HTTP_OK and inst_after["plugins"] == []


@pytest.mark.skipif(shutil.which("git") is None, reason="git not installed")
def test_git_repository_needs_sign_in_and_keeps_one_cached_snapshot(tmp_path: Path) -> None:
    """Refuse ``plugins.git`` without a caller and prune repositories of earlier snapshots."""
    oauth, tok_a, _, archive, local_dir = _primary_setup(tmp_path)
    _write_mirror_archive(archive)
    refs = "/ragon/v1/plugins.git/info/refs"
    for route in (refs, "/ragon/v1/plugins.git", "/ragon/v1/plugins.git/HEAD"):
        status, _, body = oauth.handle("GET", route, {}, b"")
        assert status == HTTP_UNAUTHORIZED and "error" in body, route
    auth = {"authorization": f"Bearer {tok_a}", "host": "spark-1.local:8000"}
    assert oauth.handle("GET", refs, auth, b"")[0] == HTTP_OK
    cache_root = oauth.plugins.git.cache_root
    first = sorted(path.name for path in cache_root.glob("*.git"))
    assert len(first) == 1
    local_dir.mkdir(parents=True)
    (local_dir / "local-tool.tar.gz").write_bytes(_make_plugin_bundle("local-tool", "0.3.0"))
    assert oauth.handle("GET", refs, auth, b"")[0] == HTTP_OK
    second = sorted(path.name for path in cache_root.glob("*.git"))
    assert len(second) == 1 and second != first


def test_missing_airgap_reader_withholds_mirrored_plugins(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Serve the mirror with a readable off policy, then withhold it if the reader disappears."""
    oauth, tok_a, _, archive, local_dir = _primary_setup(tmp_path)
    oauth.plugins = AccountsPluginMirror(oauth, archive_path=archive, local_index_dir=local_dir)
    _write_mirror_archive(archive)
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", "off")
    auth = {"authorization": f"Bearer {tok_a}"}
    listing = "/backend-api/ps/plugins/list?scope=GLOBAL"

    status, _, listed = oauth.handle("GET", listing, auth, b"")
    assert status == HTTP_OK
    assert [item["id"] for item in listed["plugins"]] == ["alpha", "beta"]

    monkeypatch.setattr(
        AirgappedResolver, "binary", classmethod(lambda cls: str(tmp_path / "missing-ragon"))
    )
    status, _, listed = oauth.handle("GET", listing, auth, b"")
    assert status == HTTP_OK
    assert listed["plugins"] == []
    assert oauth.handle("GET", "/backend-api/ps/plugins/alpha", auth, b"")[0] == HTTP_FORBIDDEN
    assert oauth.handle("GET", "/ragon/v1/plugins.git/HEAD", auth, b"")[0] == HTTP_FORBIDDEN


def test_airgap_and_tampered_archive_fail_closed(tmp_path: Path) -> None:
    """Verify ``/airgapped on`` hides catalogues/blocks installs and tampered archives fail closed."""
    airgapped_flag = [True]
    oauth, tok_a, _, archive, _ = _primary_setup(tmp_path, airgapped_flag)
    _write_mirror_archive(archive)
    auth = {"authorization": f"Bearer {tok_a}"}

    status, _, listed = oauth.handle("GET", "/backend-api/ps/plugins/list?scope=GLOBAL", auth, b"")
    assert status == HTTP_OK and listed["plugins"] == []
    status, _, feat = oauth.handle("GET", "/backend-api/plugins/featured", auth, b"")
    assert status == HTTP_OK and feat == []
    assert oauth.handle("GET", "/backend-api/ps/plugins/alpha", auth, b"")[0] == HTTP_FORBIDDEN
    assert (
        oauth.handle("POST", "/backend-api/ps/plugins/alpha/install", auth, b"")[0]
        == HTTP_FORBIDDEN
    )
    assert oauth.handle("GET", "/ragon/v1/plugins.git/HEAD", auth, b"")[0] == HTTP_FORBIDDEN

    # Turn airgap off, then corrupt the archive on disk -> fail closed (503).
    airgapped_flag[0] = False
    archive.write_bytes(b"corrupted-zstd-payload")
    status, _, err = oauth.handle("GET", "/backend-api/ps/plugins/list?scope=GLOBAL", auth, b"")
    assert status == HTTP_UNAVAILABLE and err["error"]["code"] == "mirror_damaged"


@pytest.mark.skipif(shutil.which("git") is None, reason="git not installed")
def test_http_accounts_service_serves_dumb_git_clone_and_secondary_forwards(
    tmp_path: Path,
) -> None:
    """Serve ``/ragon/v1/plugins.git`` and binary bundles over HTTP and through a secondary."""
    oauth, tok_a, _, archive, _ = _primary_setup(tmp_path)
    bundles = _write_mirror_archive(archive)

    server = HTTPServer(("127.0.0.1", 0), AccountsService.handler_class(oauth))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        git_url = f"http://127.0.0.1:{port}/ragon/v1/plugins.git"
        # With the system config of Git for Windows (it names a credential helper) the refused clone
        # never ends, and its children hold the pipes beyond the timeout (tracker #2763).
        git_env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(tmp_path),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_TERMINAL_PROMPT": "0",
        }
        refused = subprocess.run(
            ["git", "clone", "-q", git_url, str(tmp_path / "refused")],
            check=False,
            capture_output=True,
            timeout=20,
            env=git_env,
        )
        assert refused.returncode != 0 and not (tmp_path / "refused" / "plugins").exists()
        cloned = tmp_path / "cloned-plugins"
        subprocess.run(
            [
                "git",
                "-c",
                f"http.extraHeader=Authorization: Bearer {tok_a}",
                "clone",
                "-q",
                git_url,
                str(cloned),
            ],
            check=True,
            timeout=20,
            env=git_env,
        )
        assert (cloned / ".agents/plugins/marketplace.json").is_file()
        assert (cloned / "plugins/alpha/.codex-plugin/plugin.json").is_file()
        assert (cloned / "plugins/beta/skills/beta-skill/SKILL.md").is_file()

        # Secondary forwarding over HTTP transport (both JSON and binary bundle).
        def local_transport(
            method: str, url: str, headers: dict[str, str], body: bytes
        ) -> tuple[int, Any]:
            target = f"http://127.0.0.1:{port}" + "/" + url.split("://", 1)[1].split("/", 1)[1]
            req = urllib.request.Request(target, data=body or None, headers=headers, method=method)
            with urllib.request.urlopen(req, timeout=5) as resp:
                ctype = resp.headers.get_content_type()
                raw = resp.read()
            if ctype != "application/json":
                return resp.status, {":binary": raw, "content_type": ctype}
            return resp.status, json.loads(raw)

        secondary = AccountsSecondary("https://spark-1.local:8000", transport=local_transport)
        sec_headers = {"authorization": f"Bearer {tok_a}", "host": "spark-2.local:8000"}
        status, _, sec_detail = secondary.handle(
            "GET", "/backend-api/ps/plugins/alpha?includeDownloadUrls=true", sec_headers, b""
        )
        assert status == HTTP_OK
        dl_url = sec_detail["release"]["bundle_download_url"]
        assert dl_url.startswith("https://spark-2.local:8000/backend-api/ps/plugins/alpha/bundle/")
        dl_path = "/" + dl_url.split("://", 1)[1].split("/", 1)[1]
        status, dl_headers, dl_bytes = secondary.handle("GET", dl_path, {}, b"")
        assert status == HTTP_OK
        assert dl_headers["Content-Type"] == "application/gzip"
        assert dl_bytes == bundles["alpha"]

        # Primary unreachable on secondary -> spec §3.2 V18 empty lists for reads, 503 for install.
        def down_transport(_m: str, _u: str, _h: dict[str, str], _b: bytes) -> tuple[int, Any]:
            raise OSError("primary down")

        down_sec = AccountsSecondary("https://spark-1.local:8000", transport=down_transport)
        assert down_sec.handle(
            "GET", "/backend-api/ps/plugins/list?scope=GLOBAL", sec_headers, b""
        ) == (
            HTTP_OK,
            {},
            {"plugins": [], "pagination": {"next_page_token": None}},
        )
        assert down_sec.handle("GET", "/backend-api/plugins/featured", sec_headers, b"") == (
            HTTP_OK,
            {},
            [],
        )
        assert (
            down_sec.handle("POST", "/backend-api/ps/plugins/alpha/install", sec_headers, b"")[0]
            == HTTP_UNAVAILABLE
        )
    finally:
        server.shutdown()
        server.server_close()


def test_a_page_query_of_thousands_of_digits_is_refused_not_a_server_error() -> None:
    huge = "9" * 5000
    assert AccountsPluginMirror._paginate([], {"pageToken": [huge]}) is None
    assert AccountsPluginMirror._paginate([], {"limit": [huge]}) is None


def test_a_half_copied_local_bundle_is_skipped_not_a_server_error(tmp_path: Path) -> None:
    """A truncated `.tar.gz` in the local index (a copy under way) must not break every route."""
    oauth, tok_a, _, archive, local_dir = _primary_setup(tmp_path)
    _write_mirror_archive(archive)
    local_dir.mkdir(parents=True)
    whole = _make_plugin_bundle("local-tool", "0.3.0")
    (local_dir / "local-tool.tar.gz").write_bytes(whole)
    (local_dir / "half.tar.gz").write_bytes(whole[: len(whole) // 2])

    auth = {"authorization": f"Bearer {tok_a}", "host": "spark-1.local:8000"}
    status, _, listed = oauth.handle("GET", "/backend-api/ps/plugins/list?scope=GLOBAL", auth, b"")
    assert status == HTTP_OK
    assert [item["id"] for item in listed["plugins"]] == ["alpha", "beta", "local-tool"]


def test_one_unpackable_local_bundle_does_not_take_the_git_mirror_down(tmp_path: Path) -> None:
    """A local bundle with a symlink member is left out of the Git repository, not a 500."""
    oauth, tok_a, _, archive, local_dir = _primary_setup(tmp_path)
    _write_mirror_archive(archive)
    local_dir.mkdir(parents=True)
    plain = io.BytesIO()
    with tarfile.open(fileobj=plain, mode="w:gz") as tar:
        manifest = json.dumps({"version": "1"}).encode()
        info = tarfile.TarInfo(".codex-plugin/plugin.json")
        info.size = len(manifest)
        tar.addfile(info, io.BytesIO(manifest))
        link = tarfile.TarInfo("link")
        link.type = tarfile.SYMTYPE
        link.linkname = "/etc/passwd"
        tar.addfile(link)
    (local_dir / "linked.tar.gz").write_bytes(plain.getvalue())

    auth = {"authorization": f"Bearer {tok_a}", "host": "spark-1.local:8000"}
    status, _, _ = oauth.handle("GET", "/ragon/v1/plugins.git/info/refs", auth, b"")
    assert status == HTTP_OK
