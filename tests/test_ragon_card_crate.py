"""The speed card's crate (specs/DREAMFERENCE_FIT_CARD.md §7.3-§7.6, §9, row R8).

Protocol, tier/facts sharing, card rendering, 20-card rotation and identifier isolation are tested
in Rust (`ragon-rs/card/`, `cargo test -p ragon-card` against a loopback mock server); this module
checks the manifest, dependency alignment with the Codex workspace, `release/fit-table.json` sync,
shipped prompt files, and absence of identity or DNS calls.
"""

from __future__ import annotations

import re
import tomllib
from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
CRATE: Final[Path] = REPO / "ragon-rs" / "card"
PROMPTS: Final[tuple[str, ...]] = (
    "warmup.txt",
    "first_token_2k.txt",
    "reading_8k.txt",
    "writing.txt",
    "stream_1_2k.txt",
    "stream_2_2k.txt",
    "stream_3_2k.txt",
    "stream_4_2k.txt",
)


def test_the_crate_is_named_ragon_card() -> None:
    """Checks package and library names match §9 (`cargo test -p ragon-card`)."""
    manifest = tomllib.loads((CRATE / "Cargo.toml").read_text(encoding="utf-8"))
    assert manifest["package"]["name"] == "ragon-card"
    assert manifest["lib"]["name"] == "ragon_card"


def test_the_crate_has_no_heavy_http_client_or_async_runtime() -> None:
    """Checks loopback HTTP uses std sockets rather than reqwest/tokio/hyper/ureq."""
    manifest = (CRATE / "Cargo.toml").read_text(encoding="utf-8")
    for name in ("reqwest", "tokio", "hyper", "ureq"):
        assert f"\n{name} =" not in manifest, name


def test_the_crates_versions_match_the_codex_workspace() -> None:
    """Checks every dependency version matches `codex/codex-rs/Cargo.toml`."""
    workspace = REPO / "codex" / "codex-rs" / "Cargo.toml"
    if not workspace.exists():
        return
    manifest = tomllib.loads((CRATE / "Cargo.toml").read_text(encoding="utf-8"))
    pinned = workspace.read_text(encoding="utf-8")
    for section in ("dependencies", "dev-dependencies"):
        for name, spec in manifest.get(section, {}).items():
            version = spec if isinstance(spec, str) else spec["version"]
            found = re.search(rf'^{name} = (?:"([^"]+)"|\{{ version = "([^"]+)")', pinned, re.M)
            assert found, name
            assert (found.group(1) or found.group(2)).lstrip("=") == version.lstrip("="), name


def test_embedded_fit_table_is_byte_identical_to_release_table() -> None:
    """Checks `ragon-rs/card/fit-table.json` stays in sync with `release/fit-table.json`."""
    assert (CRATE / "fit-table.json").read_bytes() == (
        REPO / "release" / "fit-table.json"
    ).read_bytes()


def test_shipped_prompts_exist_and_carry_no_identifiers() -> None:
    """Checks `ragon-rs/card/prompts/` ships all §7.3 prompts without paths or host strings."""
    prompts_dir = CRATE / "prompts"
    seen_2k: set[str] = set()
    for name in PROMPTS:
        text = (prompts_dir / name).read_text(encoding="utf-8")
        assert len(text.strip()) >= 40, name
        assert "/home/" not in text and "/Users/" not in text, name
        assert "puffin" not in text.lower(), name
        if name.startswith("stream_"):
            seen_2k.add(text)
    assert len(seen_2k) == 4


def test_sources_read_no_identity_and_make_no_dns_lookup() -> None:
    """Checks Rust sources never read host/user/serial/total-memory APIs or resolve DNS."""
    code_lines = [
        line
        for p in (CRATE / "src").glob("*.rs")
        for line in p.read_text(encoding="utf-8").splitlines()
        if not line.lstrip().startswith("//")
    ]
    sources = "\n".join(code_lines)
    for banned in (
        "ToSocketAddrs",
        "system_profiler",
        "IOPlatformSerialNumber",
        "Win32_BIOS",
        "Win32_ComputerSystem",
        "TotalPhysicalMemory",
        "whoami",
        "gethostname",
    ):
        assert banned not in sources, banned
