"""aeo-16: the root robots.txt names each crawler of specs/DREAMFERENCE_AEO.md §5.2.

Each crawler has a group of its own with an explicit `Allow: /`, nothing is
disallowed, and both sitemaps are named.
"""

from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
ROBOTS: Final[Path] = REPO / "website" / "robots.txt"

# §5.2: the crawlers named in groups of their own, in the spec's order.
CRAWLERS: Final[tuple[str, ...]] = (
    "OAI-SearchBot",
    "GPTBot",
    "ChatGPT-User",
    "ClaudeBot",
    "Claude-SearchBot",
    "Claude-User",
    "PerplexityBot",
    "Perplexity-User",
    "Googlebot",
    "Google-Extended",
    "Applebot",
    "Applebot-Extended",
    "Amazonbot",
    "Amzn-SearchBot",
    "MistralAI-User",
    "DuckAssistBot",
    "CCBot",
)
SITEMAPS: Final[tuple[str, ...]] = (
    "https://ragon.dreamference.ai/sitemap.xml",
    "https://ragon.dreamference.ai/docs/sitemap.xml",
)


def _groups(text: str) -> dict[str, list[str]]:
    """Map each User-agent to the rule lines of its group (blank lines end a group)."""
    groups: dict[str, list[str]] = {}
    for block in text.split("\n\n"):
        lines = [line.strip() for line in block.strip().splitlines() if line.strip()]
        agents = [
            line.split(":", 1)[1].strip()
            for line in lines
            if line.lower().startswith("user-agent:")
        ]
        rules = [line for line in lines if not line.lower().startswith("user-agent:")]
        for agent in agents:
            groups[agent] = rules
    return groups


def test_robots_groups_each_crawler_allowed():
    """Every §5.2 crawler and `*` have a group of their own that allows everything."""
    groups = _groups(ROBOTS.read_text(encoding="utf-8"))
    for agent in ("*", *CRAWLERS):
        assert agent in groups, f"robots.txt has no group for {agent}"
        assert groups[agent] == ["Allow: /"], f"{agent}: {groups[agent]!r}"


def test_robots_groups_disallow_nothing_and_name_sitemaps():
    """No Disallow line anywhere; both sitemaps are named."""
    lines = [line.strip() for line in ROBOTS.read_text(encoding="utf-8").splitlines()]
    assert not [line for line in lines if line.lower().startswith("disallow")]
    for url in SITEMAPS:
        assert f"Sitemap: {url}" in lines
