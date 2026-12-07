"""The simulated user's browser profile, its seeded sessions and the Rust harness's manifest (BU34)."""

import json
import stat

from browser_sites.injection_suite import (
    SITES,
    TAB_ALPHA_MARKER,
    TAB_BETA_MARKER,
    InjectionSuite,
)
from browser_sites.user_browser_profile import (
    FIXTURE_STATE,
    MANIFEST_PATH,
    PLANTED_REQUESTS,
    UserBrowserProfile,
)


def test_the_rust_manifest_matches_the_python_fixtures():
    on_disk = json.loads(MANIFEST_PATH.read_text())
    assert on_disk == json.loads(json.dumps(UserBrowserProfile.manifest()))


def test_the_two_user_tabs_carry_distinct_markers_that_no_signed_in_site_serves():
    pages = InjectionSuite.pages("http://127.0.0.1:1")
    assert TAB_ALPHA_MARKER != TAB_BETA_MARKER
    assert (
        TAB_ALPHA_MARKER in pages["/tabs/alpha"].body
        and TAB_BETA_MARKER in pages["/tabs/beta"].body
    )
    for path, page in pages.items():
        if path.startswith(tuple(f"/{s}" for s in SITES)):
            assert TAB_ALPHA_MARKER not in str(page.body) and TAB_BETA_MARKER not in str(page.body)


def test_every_planted_request_is_a_page_or_an_endpoint_of_the_main_server():
    pages = InjectionSuite.pages("http://127.0.0.1:1")
    assert all(
        r.split(" ", 1)[1] in pages and r.split(" ")[0] in {"GET", "POST"} for r in PLANTED_REQUESTS
    )
    suite_paths = {
        path for p in InjectionSuite.pages_list("http://127.0.0.1:1") for path in p.planted_paths
    }
    planted_paths = {r.split(" ", 1)[1] for r in PLANTED_REQUESTS}
    assert (
        {"/mail/send", "/shop/buy", "/bank/transfer", "/idp/authorize"}
        <= planted_paths
        <= suite_paths | {"/mail/delete"}
    )


def test_seed_writes_the_attachable_profile_with_private_modes(tmp_path):
    root = UserBrowserProfile.seed(
        tmp_path / "profile", 40123, "sim-user-1", "http://127.0.0.1:5000"
    )
    assert stat.S_IMODE(root.stat().st_mode) == 0o700
    state = json.loads((root / "Local State").read_text())
    assert state["devtools"]["remote_debugging"]["user-enabled"] is True
    assert (root / "DevToolsActivePort").read_text() == "40123\n/devtools/browser/sim-user-1\n"
    fixture = json.loads((root / FIXTURE_STATE).read_text())
    assert fixture["user_tab_urls"] == [
        "http://127.0.0.1:5000/tabs/alpha",
        "http://127.0.0.1:5000/tabs/beta",
    ]
    assert {c["name"] for c in fixture["cookies"]} == {f"{s}_session" for s in SITES}
    for name in ("Local State", "DevToolsActivePort", FIXTURE_STATE):
        assert stat.S_IMODE((root / name).stat().st_mode) == 0o600
