"""The README links the published site and describes the default DGX Spark launch."""

import json
import re
from pathlib import Path

import pytest

from dreamference.hardware.gpu_platform import PLATFORM_ENV, PLATFORM_GB10
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    ModelMatrixRegistry,
)

ROOT = Path(__file__).resolve().parent.parent


def _site_url() -> str:
    """Return mkdocs.yml's site_url (a regex: the file holds tags safe_load rejects)."""
    match = re.search(
        r"^site_url:\s*(\S+)\s*$", (ROOT / "mkdocs.yml").read_text(encoding="utf-8"), re.M
    )
    assert match
    return match.group(1)


def test_readme_links_the_pages_site_from_mkdocs_site_url() -> None:
    """README.md contains mkdocs.yml's exact site_url, under the badges and in the install section."""
    site_url = _site_url()
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert site_url
    assert f"**Documentation:** [ragon.dreamference.ai]({site_url})" in readme
    assert f"Read the docs: [ragon.dreamference.ai]({site_url})" in readme
    assert "github.com/dreamference/ragon" in (ROOT / "docs" / "index.md").read_text(
        encoding="utf-8"
    )


def test_dgx_spark_conversations_match_the_default_launch(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_GB10)
    recipe = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    default = recipe["sessions"] if recipe["kv_pages"] else recipe["flat_sessions"]
    paged = recipe["sessions"]

    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    (spark,) = [row for row in readme.splitlines() if row.startswith("| **NVIDIA DGX Spark**")]
    assert spark.split("|")[5].strip() == f"{default} by default, {paged} measured with paging"

    overview = (ROOT / "docs" / "models" / "overview.md").read_text(encoding="utf-8")
    (bullet,) = re.findall(
        r"^- \*\*[^\n]*conversations at once[^\n]*DGX Spark[^\n]*\n(?:  [^\n]+\n)+", overview, re.M
    )
    assert f"**{default} conversations at once by default**" in bullet
    assert "DREAMFERENCE_RAGON_PAGING=1" in bullet and f"{paged} paged conversations" in bullet

    fit = json.loads((ROOT / "release" / "fit-table.json").read_text(encoding="utf-8"))
    (cell,) = [
        row["conversations"]
        for row in fit["rows"]
        if (row.get("conversations") or {})
        .get("source", "")
        .endswith("nvidia-gb10-conversations.md")
    ]
    assert (cell["default_without_paging"], cell["value"]) == (default, paged)
