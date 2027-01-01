"""Benchmark figures of hosted models are never published without their disclosure and source (#5571).

The cases run the two checks that stand before a publication, as the workflows call them: ``release_notes.py``
(release-build.yml, release.yml) and ``site_static_check.py _site --skip docs`` (docs.yml), on pages and notes
written here. The figures are made up.
"""

from __future__ import annotations

import importlib.util
import re
from pathlib import Path
from types import ModuleType

import pytest

ROOT = Path(__file__).resolve().parent.parent
DISCLOSURE = "The hosted-model figures come from their publishers. We did not measure them."
GERMAN = (
    "Die Zahlen der gehosteten Modelle stammen von ihren Anbietern. Wir haben sie nicht gemessen."
)
SOURCE = ("the publisher", "https://publisher.example/scores")
EDITION = "SWE-bench Verified"
OURS = ("Ragon, our measurement", "61.5 %", EDITION, ("run method", "https://ours.example/method"))
HOSTED = ("GPT-5", "62.5 %", EDITION, SOURCE)
OTHER_HOSTED = ("Claude Opus 4", "60.5 %", EDITION, SOURCE)


def _load(name: str, path: Path) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


NOTES = _load("release_notes", ROOT / "scripts" / "release_notes.py")
SITE = _load("site_static_check", ROOT / "website" / "src" / "site_static_check.py")


def _markdown(title: str, rows: list[tuple], note: str) -> str:
    cells = [[f"[{c[0]}]({c[1]})" if isinstance(c, tuple) else c for c in row] for row in rows]
    table = ["| Model | Result | Benchmark | Source |", "| --- | --- | --- | --- |"]
    table += [f"| {' | '.join(row)} |" for row in cells]
    return "\n".join([f"## {title}", "", *table, "", note, ""])


def _html(title: str, rows: list[tuple], note: str) -> str:
    cells = [
        [f'<a href="{c[1]}">{c[0]}</a>' if isinstance(c, tuple) else c for c in row] for row in rows
    ]
    # A line break between the tags, as MkDocs writes a table.
    lines = ["<table>", "<thead>", "<tr>"]
    lines += [f"<th>{name}</th>" for name in ("Model", "Result", "Benchmark", "Source")]
    lines += ["</tr>", "</thead>", "<tbody>"]
    for row in cells:
        lines += ["<tr>", *(f"<td>{cell}</td>" for cell in row), "</tr>"]
    return "\n".join([f"<h2>{title}</h2>", *lines, "</tbody>", "</table>", f"<p>{note}</p>", ""])


class Publication:
    """One of the three formats: writes blocks of a page in it and runs the check its workflow runs."""

    def __init__(self, kind: str, folder: Path) -> None:
        self.kind, self.folder = kind, folder
        self.name = {
            "docs": "docs/reference/index.html",
            "site": "index.html",
            "notes": "DREAMFERENCE_RELEASE_9.9.9.md",
        }[kind]

    def check(self, *blocks: tuple, lang: str = "en", raw: str = "") -> int:
        page = self.folder / self.name
        page.parent.mkdir(parents=True, exist_ok=True)
        write = _markdown if self.kind == "notes" else _html
        body = "\n".join(write(*block) for block in blocks) + raw
        if self.kind == "notes":
            page.write_text(f"# Notes\n\n---\n\n{body}\n---\n", encoding="utf-8")
            return NOTES.main([str(page)])
        page.write_text(f'<html lang="{lang}"><body>{body}</body></html>', encoding="utf-8")
        return SITE.main([str(self.folder), "--skip", "docs"])


@pytest.fixture(params=["docs", "site", "notes"])
def publication(request: pytest.FixtureRequest, tmp_path: Path) -> Publication:
    return Publication(request.param, tmp_path)


@pytest.mark.parametrize("bare_first", [True, False])
def test_a_block_without_its_disclosure_fails_beside_one_that_has_it(
    publication: Publication, bare_first: bool, capsys: pytest.CaptureFixture[str]
) -> None:
    blocks = [("Bare block", [OURS, HOSTED], ""), ("Full block", [OURS, HOSTED], DISCLOSURE)]
    assert publication.check(*(blocks if bare_first else blocks[::-1])) == 1
    said = "".join(capsys.readouterr())
    assert publication.name in said and "Bare block" in said and "disclosure" in said
    assert "Full block" not in said


def test_two_tables_under_one_heading_each_need_the_disclosure(
    publication: Publication, capsys: pytest.CaptureFixture[str]
) -> None:
    write = _markdown if publication.kind == "notes" else _html
    second = write("x", [HOSTED], "").split("\n", 1)[1]
    assert publication.check(("One heading", [HOSTED], DISCLOSURE), raw=second) == 1
    assert "disclosure" in "".join(capsys.readouterr())


def test_a_complete_comparison_passes(publication: Publication) -> None:
    assert publication.check(("Full block", [HOSTED, OURS, OTHER_HOSTED], DISCLOSURE)) == 0


@pytest.mark.parametrize(
    ("row", "missing"),
    [
        (("GPT-5", "62.5 %", EDITION, "the publisher"), "source"),
        (("GPT-5", "62.5 %", "SWE-bench", SOURCE), "edition"),
        (("GPT-5", "62.5 %", "", SOURCE), "edition"),
    ],
)
def test_a_hosted_row_without_source_or_edition_fails(
    publication: Publication, row: tuple, missing: str, capsys: pytest.CaptureFixture[str]
) -> None:
    assert publication.check(("A block", [OURS, OTHER_HOSTED, row], DISCLOSURE)) == 1
    said = "".join(capsys.readouterr())
    assert publication.name in said and "A block" in said and "GPT-5" in said and missing in said
    assert "Claude" not in said and "disclosure" not in said


def test_a_ragon_only_comparison_needs_no_disclosure(publication: Publication) -> None:
    earlier = ("Ragon, the release before", "60.5 %", EDITION, "our measurement")
    assert publication.check(("Our results", [OURS, earlier], "")) == 0


def test_a_hosted_model_named_without_a_result_is_no_comparison(publication: Publication) -> None:
    text = "GPT-5 and Claude Opus 4 can be used with your own key. Version 9.9 costs $2.50."
    assert publication.check(("Keys", [OURS], text)) == 0


def test_a_result_in_a_sentence_counts_too(publication: Publication) -> None:
    assert publication.check(("Words", [OURS], "This is close to GPT-5 with 62.5 %.")) == 1


@pytest.mark.parametrize(
    "lost",
    [
        "",
        f"<!-- {GERMAN} -->",
        f"<span hidden>{GERMAN}</span>",
        f'<span style="display: none">{GERMAN}</span>',
    ],
)
@pytest.mark.parametrize("kind", ["docs", "site"])
def test_a_translated_page_that_loses_the_disclosure_in_rendering_fails(
    tmp_path: Path, kind: str, lost: str, capsys: pytest.CaptureFixture[str]
) -> None:
    publication = Publication(kind, tmp_path)
    assert publication.check(("Vergleich", [HOSTED], lost), lang="de") == 1
    said = "".join(capsys.readouterr())
    assert publication.name in said and "Vergleich" in said and "disclosure" in said


@pytest.mark.parametrize("kind", ["docs", "site"])
def test_a_translated_page_with_the_disclosure_in_its_language_passes(
    tmp_path: Path, kind: str
) -> None:
    block = ("Vergleich", [HOSTED], f"<strong>{GERMAN}</strong> Mehr dazu.")
    assert Publication(kind, tmp_path).check(block, lang="de") == 0


def _translated_row(folder: Path, note: str) -> int:
    english, german = folder / "english.md", folder / "de.md"
    english.write_text(_markdown("Comparison", [HOSTED], DISCLOSURE), encoding="utf-8")
    german.write_text(
        _markdown("Vergleich", [HOSTED], note)
        .replace("| Model | Result |", "| Modell | Ergebnis |")
        .replace("the publisher", "der Anbieter"),
        encoding="utf-8",
    )
    return NOTES.main(["--check-row", "de", str(english), str(german)])


def test_translated_notes_that_lose_the_disclosure_fail(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    assert _translated_row(tmp_path, "Ein anderer Satz.") == 1
    said = capsys.readouterr().err
    assert "de.md" in said and "Vergleich" in said and "disclosure" in said


def test_translated_notes_with_the_disclosure_pass(tmp_path: Path) -> None:
    assert _translated_row(tmp_path, GERMAN) == 0


def test_the_ask_benchmark_page_gives_each_published_score_its_source_and_the_disclosure() -> None:
    page = (ROOT / "docs" / "dev" / "ask-benchmark.md").read_text(encoding="utf-8")
    block = re.search(r"^## Published scores.*?(?=^## )", page, re.M | re.S)
    assert block is not None and DISCLOSURE in block[0]
    rows = [line for line in block[0].splitlines() if re.match(r"\| (GPT|Claude|Gemini|o3)", line)]
    assert len(rows) == 8
    assert all("SimpleQA Verified" in row and "](https://arxiv.org/" in row for row in rows)


def test_the_committed_docs_and_release_notes_pass() -> None:
    pages = [*(ROOT / "docs").rglob("*.md"), *(ROOT / "specs").glob("DREAMFERENCE_RELEASE_*.md")]
    assert ROOT / "docs" / "dev" / "ask-benchmark.md" in pages
    problems = []
    for page in pages:
        language = page.stem if page.parent.parent.name == "releases" else "en"
        text = page.read_text(encoding="utf-8")
        problems += NOTES.hosted_figure_problems(str(page.relative_to(ROOT)), text, language)
    assert problems == []


def test_every_language_has_its_own_disclosure() -> None:
    assert tuple(NOTES.HOSTED_DISCLOSURES) == NOTES.LANGUAGES
    assert NOTES.HOSTED_DISCLOSURES["en"] == DISCLOSURE
    assert len(set(NOTES.HOSTED_DISCLOSURES.values())) == len(NOTES.LANGUAGES)
