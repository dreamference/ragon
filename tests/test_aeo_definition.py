"""Check the website's localized product definitions."""

import json
from pathlib import Path
from typing import Final

from test_aeo import DEFINITION, REPO

WEBSITE_SOURCE: Final[Path] = REPO / "website" / "src"
PRODUCT_NAMES: Final[tuple[str, ...]] = (
    "Claude",
    "Codex",
    "Anthropic",
    "OpenAI",
    "DGX Spark",
    "Mac",
    "AMD Ryzen AI Max",
)


def test_definition_languages_match_supported_languages() -> None:
    """Each supported language has one definition with the product and hardware names."""
    languages = json.loads((WEBSITE_SOURCE / "languages.json").read_text(encoding="utf-8"))
    entries = json.loads(
        (WEBSITE_SOURCE / "definition.json").read_text(encoding="utf-8"),
        object_pairs_hook=list,
    )
    definitions = dict(entries)

    assert len(entries) == len(definitions) == len(languages) == 20
    assert definitions.keys() == {language["code"] for language in languages}
    assert definitions["en"] == DEFINITION
    for code, sentence in definitions.items():
        assert isinstance(sentence, str) and sentence.strip(), code
        assert all(name in sentence for name in PRODUCT_NAMES), code
        if code != "en":
            assert "Ragon" in sentence, code
