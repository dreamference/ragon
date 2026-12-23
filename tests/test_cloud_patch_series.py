"""RS4/T16 proof pass: the Codex patch series for `ragon cloud` (spec 7.5 Patches, A8, D3)."""

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
PATCHES = ROOT / "codex-patches"
PATCH_0049 = next(PATCHES.glob("0049-*.patch"))
CLIENT_HTTP = "codex-rs/cloud-tasks-client/src/http.rs"
VENDOR = re.compile(r"chatgpt\.com|openai\.com|chat\.openai", re.IGNORECASE)


def _added(text: str) -> list[str]:
    return [ln[1:] for ln in text.splitlines() if ln.startswith("+") and not ln.startswith("+++")]


def test_patch_0006_is_gone_so_ragon_cloud_is_shown():
    assert not list(PATCHES.glob("0006-*"))


def test_patch_numbers_are_unique():
    numbers = [p.name[:4] for p in PATCHES.glob("[0-9][0-9][0-9][0-9]-*.patch")]
    assert len(numbers) == len(set(numbers))


def _outside_change(text: str) -> tuple[list[str], list[str], list[str]]:
    """What a patch does outside the cloud-tasks crate: its files, hunks and changed lines."""
    sections = re.split(r"^(?=diff --git )", text, flags=re.MULTILINE)
    outside = [s for s in sections if s and not s.startswith("diff --git a/codex-rs/cloud-tasks/")]
    lines = [line for section in outside for line in section.splitlines()]
    return (
        [line for line in lines if line.startswith(("diff ", "--- ", "+++ "))],
        [line.partition(" @@ ")[2] for line in lines if line.startswith("@@ ")],
        [line for line in lines if re.match(r"[+-](?!\+\+ |-- )", line)],
    )


# Outside its crate 0049 only moves the client's log out of the user's checkout (#878).
LOGGER_CHANGE = (
    [
        f"diff --git a/{CLIENT_HTTP} b/{CLIENT_HTTP}",
        f"--- a/{CLIENT_HTTP}",
        f"+++ b/{CLIENT_HTTP}",
    ],
    ["fn append_error_log(message: &str) {"],
    [
        '-        .open("error.log")',
        '+        .open(std::env::var("CODEX_HOME").unwrap_or_default() + "/cloud-tasks.log")',
    ],
)


def test_0049_touches_only_the_cloud_tasks_crates_and_names_no_vendor_host():
    text = PATCH_0049.read_text(encoding="utf-8")
    assert "diff --git a/codex-rs/cloud-tasks/" in text
    assert _outside_change(text) == LOGGER_CHANGE
    assert not [ln for ln in _added(text) if VENDOR.search(ln)]


@pytest.mark.parametrize("path", [CLIENT_HTTP, "codex-rs/core/src/lib.rs"])
def test_a_second_section_outside_the_crate_is_seen(path):
    header = f"diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n"
    second = header + "@@ -1,1 +1,2 @@ fn other() {\n     {\n+    more();\n"
    assert _outside_change(PATCH_0049.read_text(encoding="utf-8") + second) != LOGGER_CHANGE


def test_0049_defaults_to_loopback_and_asks_the_airgapped_validator():
    added = "\n".join(_added(PATCH_0049.read_text(encoding="utf-8")))
    assert "http://127.0.0.1:" in added and "/backend-api" in added
    assert "ragon_airgapped::validate_cloud_tasks_base_url" in added
    assert "ragon_airgapped::normalize_cloud_tasks_base_url" in added


def test_the_launcher_points_cloud_tasks_at_its_own_gate():
    source = (ROOT / "ragon-rs/src/auth/mod.rs").read_text(encoding="utf-8")
    assert 'CLOUD_TASKS_ENV: &str = "CODEX_CLOUD_TASKS_BASE_URL"' in source
    assert '(CLOUD_TASKS_ENV, format!("{gate}/backend-api"))' in source
