"""Make the product site's shared assets available in standalone documentation builds."""

import json
from pathlib import Path
from typing import Any, Final

from mkdocs.structure.files import File, Files

ROOT: Final = Path(__file__).resolve().parents[2]
FONTS: Final = ROOT / "desktop/ui/src/fonts"


def on_config(config: Any) -> None:
    """Expose the site's supported languages to the product navigation."""
    config.extra["product_languages"] = json.loads(
        (ROOT / "website/src/languages.json").read_text(encoding="utf-8")
    )


def on_files(files: Files, config: Any) -> None:
    """Ship original assets so both builds use exactly the same design tokens and type."""
    for target, source in (
        ("stylesheets/tokens.css", ROOT / "website/src/next/css/tokens.css"),
        ("assets/inter-latin-wght-normal.woff2", FONTS / "inter-latin-wght-normal.woff2"),
        ("assets/OFL-Inter.txt", FONTS / "OFL-Inter.txt"),
    ):
        files.append(File.generated(config, target, abs_src_path=str(source)))
