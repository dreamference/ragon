"""R29 (owner 2026-12-01): other products are named in public text only in a sourced comparison.

The sourced comparison is `docs/compare/` (a source link beside every claim), the front page's
comparison section and its strings (each with a `comparison.sources.*` entry). Anywhere else in
public text (README, docs outside `docs/dev`, the site's strings and pages) a product name is
refused. Names that already stand outside the comparison are a ratchet, as in the code-quality
test: the count of a file may fall, never rise, and a file not listed holds none. The upstream
agent (Codex) and the engines Ragon is built on (SGLang, vLLM, MLX) are not "other products" here.
"""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Final

import pytest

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
    "docs/nodes/accounts.md": 4,
    "docs/extend/skills.md": 3,
    "website/i18n/en.json": 1,
}
LINK = "](http"
# The owner's product sentence and headline name other products; they are the one allowed mention
# outside docs/compare/.
TAGLINE: Final = (
    "Match Anthropic and OpenAI on hardware you own",
    "Fully compatible with Claude and Codex.",
)


def count_names(text: str) -> int:
    """Count the other-product names in a text, not counting the tagline."""
    for phrase in TAGLINE:
        text = text.replace(phrase, "")
    return len(OTHER_PRODUCTS.findall(text))


# The README copies the front page's two comparison sections, each between these markers. Names are
# allowed in their tables and source lists only, and each product keeps the sources the site gives.
README_COMPARISON = re.compile(r"<!-- comparison:begin -->.*?<!-- comparison:end -->", re.S)
README_SECTIONS = ("compare", "comparison")
SITE_ROOT = "https://ragon.dreamference.ai"
LICENSE_URL = "https://github.com/dreamference/ragon/blob/main/LICENSE"


def _site_section(name: str) -> str:
    """Return a front-page section's HTML with its English strings filled in."""
    strings = json.loads((ROOT / f"website/i18n/next/{name}/en.json").read_text(encoding="utf-8"))
    page = (ROOT / f"website/src/next/sections/{name}.html").read_text(encoding="utf-8")
    return re.sub(r"\{\{([^}]+)\}\}", lambda match: strings[match[1]], page)


def _site_links(html: str) -> tuple[str, ...]:
    """Return the link targets of a piece of the site, as the README writes them."""
    links = re.findall(r'href="([^"]+)"', html)
    return tuple(
        "LICENSE" if link == LICENSE_URL else SITE_ROOT + link if link[0] == "/" else link
        for link in links
    )


def _site_sources(html: str) -> dict[tuple[str, str], tuple[str, ...]]:
    """Map (row, product) of the section's table, and ("", product) of its list, to the sources."""
    rows = [
        re.findall(r"<t[hd][^>]*>(.*?)</t[hd]>", row) for row in re.findall("<tr>.*?</tr>", html)
    ]
    sources = {
        (row[0], product): _site_links(cell)
        for row in rows[1:]
        for product, cell in zip(rows[0][1:], row[1:], strict=True)
    }
    for item in re.findall(r"<li>(.*?)</li>", html):
        sources["", item.split(":")[0]] = _site_links(item)
    return sources


def _readme_sources(block: str) -> dict[tuple[str, str], tuple[str, ...]]:
    """Map a README comparison block's cells and source list to their links, as `_site_sources`."""
    links = lambda text: tuple(re.findall(r"\]\(([^)]+)\)", text))  # noqa: E731
    lines = block.splitlines()
    rows = [
        [cell.strip() for cell in line.strip("|").split("|")]
        for line in lines
        if line.startswith("|") and not set(line) <= set("|- ")
    ]
    sources = {
        (row[0], product): links(cell)
        for row in rows[1:]
        for product, cell in zip(rows[0][1:], row[1:], strict=True)
    }
    for line in lines:
        if line.startswith("- "):
            sources["", line[2:].split(":")[0]] = links(line)
    return sources


def readme_comparison_problems(readme: str) -> list[str]:
    """Return what the README's comparison blocks do not source as the site's sections do."""
    blocks = README_COMPARISON.findall(readme)
    if len(blocks) != len(README_SECTIONS):
        return [f"{len(blocks)} comparison blocks, not {len(README_SECTIONS)}"]
    problems = []
    for name, block in zip(README_SECTIONS, blocks, strict=True):
        site = _site_section(name)
        headline = re.findall(r"<h2[^>]*>(.*?)</h2>", site)
        if re.findall(r"^#+ (.+)$", block, re.M) != headline:
            problems.append(f"{name}: the block holds more or less than the section {headline}")
        expected, found = _site_sources(site), _readme_sources(block)
        problems += [
            f"{name}: {product} {row or 'sources'}: {found.get((row, product))}"
            f" instead of {expected.get((row, product))}"
            for row, product in sorted(expected.keys() | found.keys())
            if expected.get((row, product)) != found.get((row, product))
        ]
    return problems


def outside_the_comparison(readme: str) -> str:
    """Return the README without the tables and source lists of its comparison blocks."""
    return README_COMPARISON.sub(
        lambda match: "\n".join(
            line for line in match[0].splitlines() if not line.startswith(("|", "- "))
        ),
        readme,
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
        text = path.read_text(encoding="utf-8")
        if name == "README.md":
            text = outside_the_comparison(text)
        count = count_names(text)
        if count > BASELINE.get(name, 0):
            over[name] = f"{count} names, allowed {BASELINE.get(name, 0)}"
    assert over == {}, "name other products only in docs/compare/ with a source beside each claim"


def test_the_readme_comparison_keeps_the_site_s_source_of_every_product():
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert readme_comparison_problems(readme) == []


@pytest.mark.parametrize(
    ("old", "new", "product"),
    [
        (
            "- LM Studio: [lmstudio.ai](https://lmstudio.ai)",
            "- LM Studio: lmstudio.ai",
            "LM Studio",
        ),
        ("(https://lmstudio.ai)", "(https://ollama.com)", "LM Studio"),
        ("; [ollama.com](https://ollama.com)", "", "Ollama"),
        (" [Source](https://code.claude.com/docs/en/costs)", "", "Claude Code"),
        ("| Ollama | LM Studio |", "| Ollama | GPT4All |", "GPT4All"),
    ],
)
def test_the_readme_comparison_refuses_a_product_without_its_source(old, new, product):
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert readme.count(old) == 1
    problems = readme_comparison_problems(readme.replace(old, new))
    assert any(product in problem for problem in problems)


def test_the_readme_comparison_refuses_a_removed_source_line():
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    without = re.sub(r"^- LM Studio: .*\n", "", readme, flags=re.M)
    assert without != readme
    assert any("LM Studio" in problem for problem in readme_comparison_problems(without))


def test_the_readme_exception_ends_with_the_comparison_sections():
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    end = "<!-- comparison:end -->"
    assert count_names(outside_the_comparison(readme)) == 0
    prose = readme.replace(end, f"Ollama phones home.\n\n{end}", 1)
    assert count_names(outside_the_comparison(prose)) == 1
    widened = readme.replace(end, "", 1).replace("## FAQ", f"## FAQ\n\n{end}", 1)
    assert readme_comparison_problems(widened)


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


# One computer that controls another from the desktop app does pair with it, and the app's list is called that.
PAIRS_FOR_REMOTE_CONTROL = "docs/nodes/remote-sessions.md"


def test_no_public_text_says_a_device_is_paired_to_reach_ragon_web():
    paths = public_files() + [ROOT / "SECURITY.md", ROOT / "docs" / "dev" / "node.md"]
    paths.append(ROOT / "website" / "i18n" / "pcm.json")
    found = {}
    for path in paths:
        if path == ROOT / PAIRS_FOR_REMOTE_CONTROL:
            continue
        hit = PAIRED_WEB_DEVICE.search(" ".join(path.read_text(encoding="utf-8").split()))
        if hit:
            found[path.relative_to(ROOT).as_posix()] = hit.group(0)
    assert found == {}, "other devices sign in to ragon web with a Ragon account"
