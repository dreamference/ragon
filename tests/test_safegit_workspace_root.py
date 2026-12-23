"""safegit declares its own workspace root so a path-dependant crate builds outside the Codex workspace."""

import tomllib
from pathlib import Path

CARGO = Path(__file__).resolve().parents[1] / "ragon-rs" / "safegit" / "Cargo.toml"


def test_safegit_is_its_own_workspace_root_with_no_dependencies():
    manifest = tomllib.loads(CARGO.read_text())
    assert manifest["workspace"] == {}
    assert manifest["package"]["name"] == "ragon-safegit"
    assert not manifest.get("dependencies"), "safegit is std only"
