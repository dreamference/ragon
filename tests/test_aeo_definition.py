"""Check the website's localized product definitions."""

import json
from pathlib import Path
from typing import Final

from test_aeo import REPO

WEBSITE_SOURCE: Final[Path] = REPO / "website" / "src"
# The website still carries the sentence that the approved one replaced in the README and the docs.
# The site job moves it and this constant goes: then the website is checked against DEFINITION.
WEBSITE_DEFINITION: Final[str] = (
    "An open-source Codex fork that runs entirely on your DGX Spark, "
    "Apple silicon Mac or AMD Ryzen AI Max PC."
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
    assert definitions["en"] == WEBSITE_DEFINITION
    for code, sentence in definitions.items():
        assert isinstance(sentence, str) and sentence.strip(), code
        assert "DGX Spark" in sentence, code
        if code != "en":
            assert "Ragon" in sentence, code
