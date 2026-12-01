"""Check the documentation pages from the AEO plan."""

import re
from datetime import date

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
