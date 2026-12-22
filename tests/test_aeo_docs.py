"""Check the documentation pages from the AEO plan."""

import re
from datetime import date

import pytest

from test_aeo import DEFINITION, REPO


def test_compare_ollama_sources_and_navigation() -> None:
    """Each comparison row cites both projects and the page is in the docs nav."""
    page = (REPO / "docs" / "compare" / "ollama.md").read_text(encoding="utf-8")
    assert "# Ragon and Ollama: what is the difference?" in page.splitlines()
    assert f"\n\n{DEFINITION} " in page

    dates = re.search(
        r"^Sources checked on (\d{4}-\d{2}-\d{2})\. Next review due (\d{4}-\d{2}-\d{2})\.$",
        page,
        re.MULTILINE,
    )
    assert dates, "Specify when the sources were read and when the page is due for review"
    assert date.fromisoformat(dates[1]) < date.fromisoformat(dates[2])

    table_header = "| Topic | Ragon | Ollama |"
    table_separator = "| --- | --- | --- |"
    rows = [
        line
        for line in page.splitlines()
        if line.startswith("|") and line not in {table_header, table_separator}
    ]
    assert rows, "The comparison table must contain factual rows"
    for row in rows:
        _, ragon, ollama = (cell.strip() for cell in row.strip("|").split("|"))
        assert re.search(r"\]\(https://ragon\.dreamference\.ai/docs/[^\s)]*\)", ragon), row
        assert re.search(r"\]\(https://(?:docs\.)?ollama\.com/[^\s)]*\)", ollama), row

    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    assert "- Ollama: compare/ollama.md" in [line.strip() for line in nav.splitlines()]


@pytest.mark.parametrize(
    ("slug", "name", "host"),
    (
        ("lm-studio", "LM Studio", r"lmstudio\.ai"),
        ("llama-cpp", "llama.cpp", r"github\.com/ggml-org/llama\.cpp"),
    ),
)
def test_compare_runtime_sources_and_navigation(slug: str, name: str, host: str) -> None:
    """Each comparison row cites both projects, the sources are dated and the page is in the nav."""
    page = (REPO / "docs" / "compare" / f"{slug}.md").read_text(encoding="utf-8")
    assert f"\n\n{DEFINITION} " in page
    assert f"## What {name} does well" in page
    assert "## Which should you pick" in page
    assert re.search(r"^Sources checked on \d{4}-\d{2}-\d{2}\. Next review due", page, re.MULTILINE)

    rows = [line for line in page.splitlines() if line.startswith("| ")][1:]
    rows = [line for line in rows if not line.startswith("| ---")]
    assert rows, "The comparison table must contain factual rows"
    for row in rows:
        _, ragon, other = (cell.strip() for cell in row.strip("|").split("|"))
        assert re.search(r"\]\(https://ragon\.dreamference\.ai/docs/[^\s)]*\)", ragon), row
        assert re.search(rf"\]\(https://{host}[^\s)]*\)", other), row

    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    assert f"- {name}: compare/{slug}.md" in [line.strip() for line in nav.splitlines()]
