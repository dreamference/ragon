"""RS4/T16 proof pass: the Codex patch series for `ragon cloud` (spec 7.5 Patches, A8, D3)."""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PATCHES = ROOT / "codex-patches"
PATCH_0049 = next(PATCHES.glob("0049-*.patch"))
VENDOR = re.compile(r"chatgpt\.com|openai\.com|chat\.openai", re.IGNORECASE)


def _added(text: str) -> list[str]:
    return [ln[1:] for ln in text.splitlines() if ln.startswith("+") and not ln.startswith("+++")]


def test_patch_0006_is_gone_so_ragon_cloud_is_shown():
    assert not list(PATCHES.glob("0006-*"))


def test_patch_numbers_are_unique():
    numbers = [p.name[:4] for p in PATCHES.glob("[0-9][0-9][0-9][0-9]-*.patch")]
    assert len(numbers) == len(set(numbers))


def test_0049_touches_only_the_cloud_tasks_crates_and_names_no_vendor_host():
    text = PATCH_0049.read_text(encoding="utf-8")
    files = re.findall(r"^diff --git a/(\S+)", text, re.MULTILINE)
    # Outside the crate itself only the client's logger, which wrote into the user's checkout (#878).
    outside = [f for f in files if not f.startswith("codex-rs/cloud-tasks/")]
    assert files and set(outside) <= {"codex-rs/cloud-tasks-client/src/http.rs"}
    assert not [ln for ln in _added(text) if VENDOR.search(ln)]


def test_0049_defaults_to_loopback_and_asks_the_airgapped_validator():
    added = "\n".join(_added(PATCH_0049.read_text(encoding="utf-8")))
    assert "http://127.0.0.1:" in added and "/backend-api" in added
    assert "ragon_airgapped::validate_cloud_tasks_base_url" in added
    assert "ragon_airgapped::normalize_cloud_tasks_base_url" in added


def test_the_launcher_points_cloud_tasks_at_its_own_gate():
    source = (ROOT / "ragon-rs/src/auth/mod.rs").read_text(encoding="utf-8")
    assert 'CLOUD_TASKS_ENV: &str = "CODEX_CLOUD_TASKS_BASE_URL"' in source
    assert '(CLOUD_TASKS_ENV, format!("{gate}/backend-api"))' in source
