"""Embed the release table into the fit check scripts and write the two release assets.

specs/DREAMFERENCE_FIT_CARD.md §5 and §10 (row R5). The release workflow runs

    fit_embed.py --release X.Y.Z --out dist     writes dist/fit.sh and dist/fit.ps1

It reads release/fit-table.json, stamps the release version into it and embeds it, so the table
in the published scripts is the release's own and names the release it ships in.
Nothing is fetched: the scripts carry their table (no network command, §6.1).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any, Final

REPO_ROOT = Path(__file__).resolve().parent.parent
SH_SOURCE = REPO_ROOT / "scripts" / "fit" / "fit.sh"
PS1_SOURCE = REPO_ROOT / "scripts" / "fit" / "fit.ps1"
TABLE_PATH = REPO_ROOT / "release" / "fit-table.json"

SINGLE_QUOTE: Final = "'"
HERE_STRING_END: Final = "\n'@"
ID_KEY: Final = "id"
FAMILY_KEY: Final = "family"
# Keep this grammar aligned with release.yml.
RELEASE_RE: Final = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+(?:\.[0-9]+)?(?:-[0-9A-Za-z.]+)?")

SH_BLOCK = re.compile(r"(# --- fit-table begin ---\n).*?(\n# --- fit-table end ---)", re.S)
CACHE_BLOCK = re.compile(r"(# --- cache-check begin ---\n).*?(\n# --- cache-check end ---)", re.S)
PS1_BLOCK = re.compile(
    r"(# ---- fit-table begin ----\n\$FitTableJson = @'\n).*?(\n'@\n# ---- fit-table end ----)",
    re.S,
)


def _dump(value: object) -> str:
    return json.dumps(value, ensure_ascii=True)


def sh_layout(table: dict[str, Any]) -> str:
    """Render the table in the one-record-per-line layout fit.sh reads (no jq, grep and sed).

    Args:
        table: The parsed release table.

    Returns:
        The text that goes between fit.sh's marker lines.
    """
    lines = [f'{{"schema": {_dump(table["schema"])}, "release": {_dump(table["release"])},']
    lines.append(f'"rules": {_dump(table["rules"])},')
    lines.append('"families": [')
    families = [
        _dump({"id": f["id"], **{k: v for k, v in f.items() if k != ID_KEY}})
        for f in table["families"]
    ]
    lines.append(",\n".join(families))
    lines.append("],")
    lines.append('"rows": [')
    rows = [
        _dump({"family": r["family"], **{k: v for k, v in r.items() if k != FAMILY_KEY}})
        for r in table["rows"]
    ]
    lines.append(",\n".join(rows))
    lines.append("]}")
    return "\n".join(lines)


def ps1_layout(table: dict[str, Any]) -> str:
    """Render the table as indented JSON for fit.ps1's here-string.

    Args:
        table: The parsed release table.

    Returns:
        The text that goes between fit.ps1's marker lines.
    """
    return json.dumps(table, indent=2, ensure_ascii=True)


def embed(source: str, block: re.Pattern[str], text: str) -> str:
    """Replace the text between a script's marker lines.

    Args:
        source: The script's text.
        block: The pattern of its two marker lines (groups 1 and 2 are kept).
        text: The new table text.

    Returns:
        The script with the table replaced.

    Raises:
        ValueError: If the markers are not there exactly once.
    """
    if len(block.findall(source)) != 1:
        raise ValueError("the fit-table marker lines are not there exactly once")
    return block.sub(lambda m: m.group(1) + text + m.group(2), source)


def cache_check() -> str:
    """Embed the release's default download pins and the loader's offline checkpoint check."""
    sys.path.insert(0, str(REPO_ROOT))
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_MODEL_ALIAS,
        ModelMatrixRegistry,
    )
    from scripts.fit_table import HEADROOM_GB, HOSTED_ASSET_BYTES, TARGET_MODEL_GB

    registry = ModelMatrixRegistry
    alias = DEFAULT_MODEL_ALIAS
    repo = registry.resolve_hf_repo(alias)
    revision = registry.pinned_revision(alias)
    if not revision:
        return "MODEL = None"
    recipe = registry.get_launch_overrides(alias)
    draft = recipe.get("speculative_config") or {}
    companions = [
        (asset["repo"], asset.get("revision")) for asset in registry.get_engine_assets(alias)
    ]
    if draft.get("model"):
        companions.append((draft["model"], draft.get("revision")))
    assets = []
    for name, pin in dict.fromkeys(companions):
        source = registry.get_release_source(name)
        if source is None or (pin and source["revision"] != pin):
            return "MODEL = None"
        for asset in source["files"].values():
            filename = asset["url"].rsplit("/", 1)[-1]
            assets.append(
                (registry.resolve_hf_repo(name), asset["sha256"], HOSTED_ASSET_BYTES[filename])
            )
    model = (alias, repo, revision, int(TARGET_MODEL_GB * 1e9), int(HEADROOM_GB * 1e9), assets)
    check = REPO_ROOT / "dreamference" / "hardware" / "checkpoint_files.py"
    return f"{check.read_text(encoding='utf-8')}\nMODEL = {model!r}"


def windows_cache_budget() -> dict[str, Any]:
    """Describe the pinned flat model folders created by Windows model sync."""
    from dreamference.hardware.model_matrix_registry import (
        DEFAULT_MODEL_ALIAS,
        ModelMatrixRegistry,
    )
    from scripts.fit_table import HEADROOM_GB, HOSTED_ASSET_BYTES, TARGET_MODEL_GB

    registry = ModelMatrixRegistry
    target = registry.resolve_hf_repo(DEFAULT_MODEL_ALIAS)
    models = []
    draft = registry.get_speculative_draft_repo(DEFAULT_MODEL_ALIAS)
    pins = {
        target: registry.pinned_revision(DEFAULT_MODEL_ALIAS),
        **{
            asset["repo"]: asset["revision"]
            for asset in registry.get_engine_assets(DEFAULT_MODEL_ALIAS)
        },
    }
    if draft:
        pins[draft] = registry.pinned_revision(draft)
    for repo, revision in pins.items():
        source = registry.get_release_source(repo)
        if not revision or (repo != target and (not source or source["revision"] != revision)):
            return {}
        files = [
            {
                "name": name,
                "hash": asset["sha256"],
                "bytes": HOSTED_ASSET_BYTES[asset["url"].rsplit("/", 1)[-1]],
            }
            for name, asset in (source["files"].items() if repo != target and source else ())
        ]
        models.append(
            {
                "repo": repo,
                "revision": revision,
                "bytes": sum(f["bytes"] for f in files) if files else int(TARGET_MODEL_GB * 1e9),
                "files": files,
            }
        )
    return {"working_bytes": int(HEADROOM_GB * 1e9), "models": models}


def build_assets(table_path: Path, release: str, out: Path) -> list[Path]:
    """Write fit.sh and fit.ps1 with the release table embedded.

    Args:
        table_path: The release table, normally release/fit-table.json.
        release: The release version stamped into the embedded table.
        out: The directory the two assets are written to.

    Returns:
        The two written paths.

    Raises:
        ValueError: If the table is missing or unreadable, the release version is invalid, or a script
            cannot hold the table.
    """
    if not RELEASE_RE.fullmatch(release):
        raise ValueError(
            f"invalid release {release!r}, expected X.Y.Z with an optional fourth component and suffix"
        )
    if not table_path.is_file():
        raise ValueError(f"the release table {table_path} does not exist")
    table = {**json.loads(table_path.read_text(encoding="utf-8")), "release": release}
    sh_text = sh_layout(table)
    if SINGLE_QUOTE in sh_text:
        raise ValueError("the table holds a single quote, which fit.sh's quoting cannot carry")
    cache_source = cache_check()
    ps1_text = ps1_layout({**table, "windows_cache_budget": windows_cache_budget()})
    if HERE_STRING_END in ps1_text:
        raise ValueError("the table holds a line that ends fit.ps1's here-string")
    out.mkdir(parents=True, exist_ok=True)
    sh_out, ps1_out = out / "fit.sh", out / "fit.ps1"
    sh_source = embed(SH_SOURCE.read_text(encoding="utf-8"), SH_BLOCK, sh_text)
    sh_out.write_text(
        embed(sh_source, CACHE_BLOCK, cache_source),
        encoding="utf-8",
        newline="\n",
    )
    ps1_out.write_text(
        embed(PS1_SOURCE.read_text(encoding="utf-8"), PS1_BLOCK, ps1_text),
        encoding="utf-8",
        newline="\n",
    )
    sh_out.chmod(0o755)
    return [sh_out, ps1_out]


def main(argv: list[str] | None = None) -> int:
    """Command line entry.

    Args:
        argv: Arguments, or None for sys.argv.

    Returns:
        The exit status.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--release", required=True)
    parser.add_argument("--table", type=Path, default=TABLE_PATH)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    for stream in (sys.stdout, sys.stderr):
        # A Windows console or pipe defaults to cp1252, which has no emoji.
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")
    try:
        paths = build_assets(args.table, args.release, args.out)
    except (ValueError, OSError, json.JSONDecodeError) as error:
        sys.stderr.write(f"❌ {error}\n")
        return 1
    for path in paths:
        sys.stdout.write(f"✅ {path}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
