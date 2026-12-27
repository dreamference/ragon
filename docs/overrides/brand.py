"""Make the product site's shared assets available in standalone documentation builds."""

from __future__ import annotations

import json
import os
import tomllib
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from mkdocs.structure.files import Files

ROOT: Final = Path(__file__).resolve().parents[2]
FONTS: Final = ROOT / "desktop/ui/src/fonts"
SPARK_ADVISOR: Final = "terminal/advisor/"


def on_config(config: Any) -> None:
    """Read the release label and the languages used in the site navigation."""
    path = Path(os.environ.get("DREAMFERENCE_CONFIG_PATH") or ROOT / "dreamference.toml")
    settings = tomllib.loads(path.read_text(encoding="utf-8-sig")) if path.is_file() else {}
    features = settings.get("features")
    config.extra["advisor_out_of_preview"] = (
        isinstance(features, dict) and features.get("advisor_out_of_preview") is True
    )
    config.extra["product_languages"] = json.loads(
        (ROOT / "website/src/languages.json").read_text(encoding="utf-8")
    )


def on_files(files: Files, config: Any) -> None:
    """Ship original assets so both builds use exactly the same design tokens and type."""
    from mkdocs.structure.files import File

    for target, source in (
        ("stylesheets/tokens.css", ROOT / "website/src/next/css/tokens.css"),
        ("assets/inter-latin-wght-normal.woff2", FONTS / "inter-latin-wght-normal.woff2"),
        ("assets/OFL-Inter.txt", FONTS / "OFL-Inter.txt"),
    ):
        files.append(File.generated(config, target, abs_src_path=str(source)))


_MARKDOWN_COPIES: Final[dict[str, str]] = {}


def on_page_markdown(markdown: str, page: Any, config: Any, files: Files) -> str:
    """Remember each page's Markdown source so the build can publish it beside the page."""
    folder = page.file.dest_uri.removesuffix("index.html")
    if folder == SPARK_ADVISOR and not config.extra["advisor_out_of_preview"]:
        markdown = markdown.replace("# Advisor\n", "# Advisor (preview)\n", 1)
    _MARKDOWN_COPIES[folder] = markdown
    return markdown


def on_post_build(config: Any) -> None:
    """Write ``<page>/index.md`` beside every page: the text the page's Copy as Markdown button copies."""
    site = Path(config["site_dir"])
    for folder, markdown in _MARKDOWN_COPIES.items():
        target = site / folder / "index.md"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(markdown, encoding="utf-8")
