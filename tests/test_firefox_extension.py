"""Row BX1: the Firefox extension's package gate and its node tests (stand-ins, no browser)."""

from __future__ import annotations

import importlib.util
import json
import shutil
import subprocess
import zipfile
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent
EXT = REPO / "browser-extension" / "firefox"
_spec = importlib.util.spec_from_file_location(
    "build_ff", REPO / "scripts" / "build_firefox_extension.py"
)
build_ff = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(build_ff)


def _copy(tmp_path: Path) -> Path:
    dst = tmp_path / "ext"
    shutil.copytree(EXT, dst)
    return dst


def test_the_tree_passes_its_own_lint():
    assert build_ff.lint() == []


def test_the_manifest_asks_for_no_more_than_it_justifies():
    m = json.loads((EXT / "manifest.json").read_text())
    assert set(m["permissions"]) == {"scripting"}
    assert "content_scripts" not in m  # the page script is injected on demand, agent tabs only


@pytest.mark.parametrize(
    "edit, expect",
    [
        (lambda m: m["permissions"].append("cookies"), "permissions"),
        (lambda m: m["permissions"].append("tabs"), "permissions"),
        (lambda m: m["permissions"].append("storage"), "permissions"),
        (lambda m: m["permissions"].append("nativeMessaging"), "permissions"),
        (lambda m: m["host_permissions"].append("file:///*"), "host_permissions"),
        (
            lambda m: m.update(
                content_scripts=[{"matches": ["<all_urls>"], "js": ["src/content.js"]}]
            ),
            "content_scripts",
        ),
        (
            lambda m: m.update(
                web_accessible_resources=[{"resources": ["*"], "matches": ["<all_urls>"]}]
            ),
            "web_accessible",
        ),
        (
            lambda m: m.update(externally_connectable={"matches": ["*://*/*"]}),
            "externally_connectable",
        ),
        (
            lambda m: m["content_security_policy"].update(
                extension_pages="script-src 'self' 'unsafe-eval'"
            ),
            "content_security_policy",
        ),
        (lambda m: m.update(version="9.9.9"), "versions differ"),
        (
            lambda m: m["browser_specific_settings"]["gecko"].update(
                data_collection_permissions={"required": ["browsingActivity"]}
            ),
            "data_collection",
        ),
    ],
)
def test_a_widened_manifest_fails_the_lint(tmp_path, edit, expect):
    root = _copy(tmp_path)
    m = json.loads((root / "manifest.json").read_text())
    edit(m)
    (root / "manifest.json").write_text(json.dumps(m))
    assert any(expect in p for p in build_ff.lint(root))
    with pytest.raises(SystemExit):
        build_ff.build(tmp_path / "out", root)


@pytest.mark.parametrize(
    "code",
    [
        "eval('1')",
        "new Function('x')",
        "fetch('x')",
        "const u = 'https://example.org/x.js'",
        "el.innerHTML = x",
        "browser.cookies.getAll({})",
        "browser.history.search({})",
        "import('./x.js')",
        "setTimeout('boom()', 1)",
        "navigator.sendBeacon('x')",
    ],
)
def test_forbidden_code_fails_the_lint(tmp_path, code):
    root = _copy(tmp_path)
    (root / "src" / "extra.mjs").write_text(code + "\n")
    assert any("extra.mjs" in p for p in build_ff.lint(root))


def test_an_inline_script_in_the_popup_fails_the_lint(tmp_path):
    root = _copy(tmp_path)
    p = root / "popup" / "popup.html"
    p.write_text(p.read_text().replace("</body>", "<script>alert(1)</script></body>"))
    assert any("inline script" in x for x in build_ff.lint(root))
    p.write_text(p.read_text().replace("<script>alert(1)</script>", '<button onclick="x()">'))
    assert any("inline script" in x for x in build_ff.lint(root))


def test_the_package_is_deterministic_and_holds_only_shipped_files(tmp_path):
    a, ha = build_ff.build(tmp_path / "a")
    b, hb = build_ff.build(tmp_path / "b")
    assert ha == hb and a.read_bytes() == b.read_bytes()
    names = zipfile.ZipFile(a).namelist()
    assert "manifest.json" in names and "src/bridge.mjs" in names and "src/content.js" in names
    assert not any(n.startswith(("test/", "listing/")) for n in names)
    assert all(zipfile.ZipFile(a).getinfo(n).date_time == (1980, 1, 1, 0, 0, 0) for n in names)


def test_the_listing_names_every_permission_and_no_data_collection():
    listing = json.loads((EXT / "listing" / "listing.json").read_text())
    assert listing["data_collection"] == "none" and len(listing["summary"]) <= 250
    assert "127.0.0.1" in listing["description"]


def test_only_the_switched_pairing_route_starts_the_bridge():
    # Behind [features] browser_firefox: `ext_pair.rs` checks the switch before it pairs and at
    # every tool call (its Rust tests cover each state), so nothing else may open the bridge.
    def users(text):
        return sorted(
            path.relative_to(REPO / "ragon-rs").as_posix()
            for path in (REPO / "ragon-rs").rglob("*.rs")
            if path.is_file()
            and "target" not in path.parts
            and path.name != "ext_bridge.rs"  # its own tests
            and text in path.read_text(encoding="utf-8")
        )

    assert users("ExtensionServer::bind()") == ["browser/src/ext_pair.rs"]
    # The idle close (#4948) is handed the route that mcp.rs made: it names the type, and makes none.
    assert users("ext_pair::") == ["browser/src/mcp.rs", "browser/src/read_tools.rs"]
    closes = (REPO / "ragon-rs/browser/src/read_tools.rs").read_text(encoding="utf-8")
    assert closes.count("ext_pair::") == closes.count("Arc<crate::ext_pair::ExtensionRoute>")
    assert users("ExtensionRoute::new(") == ["browser/src/ext_pair.rs", "browser/src/mcp.rs"]
    source = (REPO / "ragon-rs/browser/src/ext_pair.rs").read_text(encoding="utf-8")
    assert source.count("browser_firefox_enabled()") == 2


def test_the_extension_node_tests_pass():
    found = shutil.which("node") or str(Path.home() / ".nvm/versions/node/v24.19.0/bin/node")
    if not Path(found).exists():
        pytest.skip("no node")
    # the real file, so a ~/.local/bin link is not taken for the installed ragon binaries
    node = str(Path(found).resolve())
    tests = sorted(str(p) for p in (EXT / "test").glob("*.test.mjs"))
    r = subprocess.run(
        [node, "--test", *tests], capture_output=True, text=True, timeout=120, cwd=EXT
    )
    assert r.returncode == 0, (r.stdout + r.stderr)[-2000:]
