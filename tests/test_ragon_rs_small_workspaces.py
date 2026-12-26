"""The small Cargo workspaces that CI and scripts write around a few ragon-rs crates.

A runner without the Codex export writes a `Cargo.toml` of its own, so a crate that takes a version
with `workspace = true` finds only what that file gives. Cargo then refuses the whole build. These
tests follow the path dependencies from the members and compare, without running cargo.
"""

import re
import textwrap
import tomllib
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
RAGON_RS = ROOT / "ragon-rs"
HEREDOC = re.compile(r"cat > ragon-rs/Cargo\.toml <<'(\w+)'\n(.*?)\n\s*\1\n", re.S)
PRINTF = re.compile(r"printf '(\[workspace\].*?)' >", re.S)


def _written_workspaces() -> dict[str, dict]:
    found = {}
    for path in sorted((ROOT / ".github/workflows").glob("*.y*ml")):
        for match in HEREDOC.finditer(path.read_text(encoding="utf-8")):
            found[path.name] = tomllib.loads(textwrap.dedent(match[2]))
    script = ROOT / "scripts/advise_p1_gate.sh"
    for match in PRINTF.finditer(script.read_text(encoding="utf-8")):
        found[script.name] = tomllib.loads(match[1].replace("\\n", "\n"))
    return found


def _dependencies(manifest: dict, *, dev: bool) -> list[tuple[str, object]]:
    kinds = ["dependencies", "build-dependencies"] + ["dev-dependencies"] * dev
    tables = [manifest, *manifest.get("target", {}).values()]
    return [item for table in tables for kind in kinds for item in table.get(kind, {}).items()]


def _missing(workspace: dict, crates: Path) -> list[str]:
    """What a crate reachable from the members inherits and the workspace does not give."""
    root = workspace["workspace"]
    given = set(root.get("dependencies", {}))
    package = set(root.get("package", {}))
    excluded = {(crates / name).resolve() for name in root.get("exclude", [])}
    todo = [(crates / name).resolve() for name in root["members"]]
    seen, missing = set(), []
    while todo:
        crate = todo.pop()
        if crate in seen:
            continue
        seen.add(crate)
        manifest = tomllib.loads((crate / "Cargo.toml").read_text(encoding="utf-8"))
        outside = crate in excluded or "workspace" in manifest
        for name, spec in _dependencies(manifest, dev=not outside):
            if not isinstance(spec, dict):
                continue
            if spec.get("workspace") and (outside or name not in given):
                missing.append(f"{crate.name}: {name}")
            if "path" in spec:
                todo.append((crate / spec["path"]).resolve())
        for name, value in manifest["package"].items():
            if (
                isinstance(value, dict)
                and value.get("workspace")
                and (outside or name not in package)
            ):
                missing.append(f"{crate.name}: package.{name}")
    return sorted(missing)


def test_the_written_workspaces_are_found():
    assert set(_written_workspaces()) == {
        "advise_p1_gate.sh",
        "messengers-e2e.yml",
        "search-service-conformance.yml",
    }


@pytest.mark.parametrize("name", sorted(_written_workspaces()))
def test_a_written_workspace_gives_every_version_its_crates_inherit(name):
    assert _missing(_written_workspaces()[name], RAGON_RS) == []


def test_an_inherited_version_behind_two_path_dependencies_is_reported(tmp_path):
    manifests = {
        "web": '[package]\nname = "web"\n[dependencies]\nmid = { path = "../mid" }\n',
        "mid": '[package]\nname = "mid"\n[target."cfg(unix)".dependencies]\napps = { path = "../apps" }\n',
        "apps": (
            '[package]\nname = "apps"\nversion.workspace = true\n'
            "[dependencies]\nserde_json = { workspace = true }\ntoml = { workspace = true }\n"
        ),
    }
    for name, text in manifests.items():
        (tmp_path / name).mkdir()
        (tmp_path / name / "Cargo.toml").write_text(text, encoding="utf-8")
    workspace = {"workspace": {"members": ["web"], "dependencies": {"serde_json": "1"}}}
    assert _missing(workspace, tmp_path) == ["apps: package.version", "apps: toml"]
