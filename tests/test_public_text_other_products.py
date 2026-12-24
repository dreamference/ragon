"""R29 (owner 2026-12-01): other products are named in public text only in a sourced comparison.

The sourced comparison is `docs/compare/` (a source link beside every claim), the front page's
comparison section and its strings (each with a `comparison.sources.*` entry). Anywhere else in
public text (README, docs outside `docs/dev`, the site's strings and pages) a product name is
refused. Names that already stand outside the comparison are a ratchet, as in the code-quality
test: the count of a file may fall, never rise, and a file not listed holds none. The upstream
agent (Codex) and the engines Ragon is built on (SGLang, vLLM, MLX) are not "other products" here.
"""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OTHER_PRODUCTS = re.compile(
    r"Ollama|LM Studio|llama\.cpp|TensorRT-LLM|ChatGPT|OpenAI(?! Codex)|Gemini|Copilot|Cursor|Aider"
    r"|GPT4All|Open WebUI"
)
# The sourced comparison: names are allowed here.
COMPARISON = (
    "docs/compare/",
    "website/i18n/next/comparison/",
    "website/src/next/sections/comparison.html",
    "website/i18n/next/compare/",
    "website/src/next/sections/compare.html",
)
NOT_PUBLIC = ("docs/dev/", "docs/releases/")
# Names that stood outside the comparison when the rule landed (2026-12-01); only ever lowered.
BASELINE = {
    "README.md": 1,
    "docs/nodes/accounts.md": 4,
    "docs/extend/skills.md": 3,
    "docs/terminal/overview.md": 1,
    "website/i18n/en.json": 1,
}
LINK = "](http"
# The owner's tagline names two other products in its first sentence;
# it is the one allowed mention outside docs/compare/.
TAGLINE_FIRST = "Match Anthropic and OpenAI on hardware you own."
TAGLINE_SECOND = "Fully compatible with Claude and Codex."


def count_names(text: str) -> int:
    """Count the other-product names in a text, not counting the tagline's second sentence."""
    return len(
        OTHER_PRODUCTS.findall(
            text.replace(TAGLINE_FIRST.rstrip("."), "").replace(TAGLINE_SECOND, "")
        )
    )


def public_files() -> list[Path]:
    paths = [ROOT / "README.md", ROOT / "website" / "i18n" / "en.json"]
    paths += (ROOT / "docs").rglob("*.md")
    paths += (ROOT / "website" / "i18n" / "next").glob("*/en.json")
    paths += (ROOT / "website" / "src" / "next").rglob("*.html")
    paths += (ROOT / "website" / "src" / "next" / "pending").glob("*.json")
    rel = lambda p: p.relative_to(ROOT).as_posix()  # noqa: E731
    return sorted(p for p in set(paths) if not rel(p).startswith(NOT_PUBLIC))


def test_other_products_are_named_only_in_the_sourced_comparison():
    over = {}
    for path in public_files():
        name = path.relative_to(ROOT).as_posix()
        if name.startswith(COMPARISON):
            continue
        count = count_names(path.read_text(encoding="utf-8"))
        if count > BASELINE.get(name, 0):
            over[name] = f"{count} names, allowed {BASELINE.get(name, 0)}"
    assert over == {}, "name other products only in docs/compare/ with a source beside each claim"


def test_the_baseline_only_names_files_that_still_hold_names():
    for name, allowed in BASELINE.items():
        found = count_names((ROOT / name).read_text(encoding="utf-8"))
        assert 0 < found <= allowed, f"{name}: lower the baseline to {found}"


def test_every_claim_row_of_a_comparison_page_has_a_source_beside_it():
    for page in (ROOT / "docs" / "compare").glob("*.md"):
        for line in page.read_text(encoding="utf-8").splitlines():
            row = line.startswith("|") and not set(line.strip()) <= set("|- ")
            if row and not line.startswith("| Topic"):
                assert LINK in line, f"{page.name}: a claim without a source: {line[:60]}"


def test_the_front_page_comparison_strings_carry_their_sources():
    import json

    strings = json.loads(
        (ROOT / "website/i18n/next/comparison/en.json").read_text(encoding="utf-8")
    )
    named = {k.split(".")[1] for k in strings if k.startswith("comparison.") and k.count(".") == 2}
    named -= {"row", "sources", "headline", "ragon"}
    for product in named:
        assert any(k.startswith(f"comparison.sources.{product}") for k in strings), product


# Pairing a phone or browser with `ragon web` was removed in 0.9.11 (tracker #2287); nodes and
# messengers still pair, so only these phrases are refused.
PAIRED_WEB_DEVICE = re.compile(
    r"once paired|paired (phone|device|browser)|phone you have paired|device that is not paired",
    re.IGNORECASE,
)


def test_no_public_text_says_a_device_is_paired_to_reach_ragon_web():
    paths = public_files() + [ROOT / "SECURITY.md", ROOT / "docs" / "dev" / "node.md"]
    paths.append(ROOT / "website" / "i18n" / "pcm.json")
    found = {}
    for path in paths:
        hit = PAIRED_WEB_DEVICE.search(" ".join(path.read_text(encoding="utf-8").split()))
        if hit:
            found[path.relative_to(ROOT).as_posix()] = hit.group(0)
    assert found == {}, "other devices sign in to ragon web with a Ragon account"
