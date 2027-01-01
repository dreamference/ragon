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


HEAD = ("Model", "Result", "Benchmark", "Source")


def _markdown(title: str, rows: list[tuple], note: str, head: tuple = HEAD) -> str:
    cells = [
        [f"[{c[0]}]({c[1]})" if isinstance(c, tuple) else c for c in row] for row in [head, *rows]
    ]
    table = [f"| {' | '.join(row)} |" for row in cells]
    table.insert(1, "| --- | --- | --- | --- |")
    return "\n".join([f"## {title}", "", *table, "", note, ""])


def _html(title: str, rows: list[tuple], note: str, head: tuple = HEAD) -> str:
    names, *cells = [
        [f'<a href="{c[1]}">{c[0]}</a>' if isinstance(c, tuple) else c for c in row]
        for row in [head, *rows]
    ]
    # A line break between the tags, as MkDocs writes a table.
    lines = ["<table>", "<thead>", "<tr>"]
    lines += [f"<th>{name}</th>" for name in names]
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

    def check(self, *blocks: tuple, lang: str = "en", raw: str = "", before: str = "") -> int:
        page = self.folder / self.name
        page.parent.mkdir(parents=True, exist_ok=True)
        write = _markdown if self.kind == "notes" else _html
        body = before + "\n".join(write(*block) for block in blocks) + raw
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


@pytest.mark.parametrize(
    "hidden",
    [
        '<input type="hidden" hidden>',
        '<input type="hidden" hidden/>',
        '<img src="data:," style="display: none">',
        "<br hidden>",
        # Its end tag may be left out, so nobody can say from the tags alone where the hidden text ends.
        "<p hidden>A hidden line.",
    ],
    ids=["input", "closed", "img", "br", "open"],
)
@pytest.mark.parametrize("kind", ["docs", "site"])
def test_a_hidden_element_without_an_end_tag_hides_nothing_after_it(
    tmp_path: Path, kind: str, hidden: str, capsys: pytest.CaptureFixture[str]
) -> None:
    publication = Publication(kind, tmp_path)
    assert publication.check(("Bare block", [OURS, HOSTED], ""), before=hidden) == 1
    said = "".join(capsys.readouterr())
    assert publication.name in said
    if "<p" in hidden:
        assert "<p>" in said and "never closed" in said
    else:
        assert "Bare block" in said and "disclosure" in said


@pytest.mark.parametrize("kind", ["docs", "site"])
def test_a_complete_block_after_a_hidden_void_element_passes(tmp_path: Path, kind: str) -> None:
    hidden = '<input type="hidden" hidden><div hidden>GPT-5 <input hidden> 62.5 %</div>'
    assert Publication(kind, tmp_path).check(("B", [HOSTED], DISCLOSURE), before=hidden) == 0


ELSEWHERE = "https://elsewhere.example/page"


@pytest.mark.parametrize(
    ("row", "head"),
    [
        ((("GPT-5", ELSEWHERE), "62.5 %", EDITION, ""), HEAD),
        (("GPT-5", "62.5 %", (EDITION, ELSEWHERE), ""), HEAD),
        (("GPT-5", "62.5 %", EDITION, ""), (*HEAD[:3], ("Source", ELSEWHERE))),
        (("GPT-5", "62.5 %", EDITION, ""), ("Model", ("Result", ELSEWHERE), *HEAD[2:])),
        (
            ("GPT-5", f"62.5 % {EDITION}", ("our guide", ELSEWHERE), ""),
            (*HEAD[:2], "Notes", HEAD[3]),
        ),
        (("GPT-5", "62.5 %", EDITION, ("our guide", ELSEWHERE)), (*HEAD[:3], "Notes")),
    ],
    ids=["model", "benchmark", "source-header", "result-header", "notes", "no-source-column"],
)
def test_a_link_that_is_not_the_figures_source_does_not_count(
    publication: Publication, row: tuple, head: tuple, capsys: pytest.CaptureFixture[str]
) -> None:
    assert publication.check(("A block", [row], DISCLOSURE, head)) == 1
    said = "".join(capsys.readouterr())
    assert publication.name in said and "A block" in said and "GPT-5 has no source link" in said
    assert "disclosure" not in said and "edition" not in said


@pytest.mark.xfail(strict=True, reason="issue #5571: a different cell supplies the source")
@pytest.mark.parametrize(
    ("head", "row"),
    [
        (("Benchmark", "Ragon", "GPT-5"), (EDITION, ("61.5 %", ELSEWHERE), "62.5 %")),
        (
            ("Benchmark", "GPT-5", "Claude Opus 4"),
            (EDITION, ("62.5 %", SOURCE[1]), "60.5 %"),
        ),
        (
            ("Model", "Result", "Benchmark", "Notes", "Source"),
            ("GPT-5", "62.5 %", EDITION, ("62.5 % elsewhere", ELSEWHERE), ""),
        ),
    ],
    ids=["own-run-link", "different-hosted-model", "notes-link"],
)
def test_a_table_link_cannot_source_a_different_figure(
    publication: Publication, head: tuple, row: tuple, capsys: pytest.CaptureFixture[str]
) -> None:
    assert publication.check(("A block", [row], DISCLOSURE, head)) == 1
    assert "has no source link" in "".join(capsys.readouterr())


def test_each_hosted_column_can_link_its_own_figure(publication: Publication) -> None:
    head = ("Benchmark", "GPT-5", "Claude Opus 4")
    row = (EDITION, ("62.5 %", SOURCE[1]), ("60.5 %", ELSEWHERE))
    assert publication.check(("A block", [row], DISCLOSURE, head)) == 0


@pytest.mark.xfail(strict=True, reason="issue #5571: a visible container is skipped")
@pytest.mark.parametrize("kind", ["docs", "site"])
def test_backface_visibility_does_not_hide_front_facing_figures(
    tmp_path: Path, kind: str, capsys: pytest.CaptureFixture[str]
) -> None:
    block = _html("Visible comparison", [HOSTED], "")
    page = Publication(kind, tmp_path)
    assert page.check(raw=f'<div style="color: red; backface-visibility: hidden">{block}</div>') == 1
    assert "disclosure" in "".join(capsys.readouterr())
    assert page.check(raw=f'<div style="color: red; visibility: hidden !important">{block}</div>') == 0


def test_a_source_on_the_figure_itself_counts(publication: Publication) -> None:
    row = ("GPT-5", ("62.5 %", SOURCE[1]), EDITION, "")
    assert publication.check(("A block", [row], DISCLOSURE)) == 0


@pytest.mark.parametrize(
    ("words", "code"),
    [
        ("GPT-5 reaches 62.5 % on SWE-bench Verified ({the publisher}).", 0),
        ("GPT-5 reaches 62.5 % on SWE-bench Verified. Source: {the publisher}.", 0),
        ("{GPT-5} reaches 62.5 % on SWE-bench Verified.", 1),
        ("Read {our guide} first. GPT-5 reaches 62.5 % on SWE-bench Verified.", 1),
    ],
    ids=["beside", "after", "model", "other-sentence"],
)
def test_a_sentence_names_the_source_of_its_own_figure(
    publication: Publication, words: str, code: int, capsys: pytest.CaptureFixture[str]
) -> None:
    link = r"[\1](%s)" if publication.kind == "notes" else r'<a href="%s">\1</a>'
    words = re.sub(r"\{(.*?)\}", link % SOURCE[1], words)
    block = ("Words", [OURS], f"{words} {DISCLOSURE}")
    assert publication.check(block) == code
    assert ("no source link" in "".join(capsys.readouterr())) == bool(code)


@pytest.mark.parametrize("kind", ["docs", "site"])
@pytest.mark.parametrize(
    ("words", "code"),
    [
        ("GPT-5 在 SWE-bench Verified 上得分 62.5 %。来源：{发布者}。", 0),  # noqa: RUF001
        ("请先阅读{我们的指南}。GPT-5 在 SWE-bench Verified 上得分 62.5 %。", 1),
    ],
    ids=["after", "other-sentence"],
)
def test_sentences_without_spaces_between_them_keep_their_own_sources(
    kind: str, tmp_path: Path, words: str, code: int
) -> None:
    words = re.sub(r"\{(.*?)\}", rf'<a href="{SOURCE[1]}">\1</a>', words)
    block = ("成绩", [OURS], f"{words} {NOTES.HOSTED_DISCLOSURES['zh']}")
    assert Publication(kind, tmp_path).check(block, lang="zh") == code


@pytest.mark.parametrize("cell", ["[the publisher][scores]", "[Scores][]", "[scores]"])
@pytest.mark.parametrize(
    ("target", "code"), [(SOURCE[1], 0), (f"<{SOURCE[1]}> 'Scores'", 0), ("method.md", 1), ("", 1)]
)
def test_a_source_written_as_a_reference_link_counts_when_it_leads_to_the_web(
    tmp_path: Path, cell: str, target: str, code: int
) -> None:
    note = f"{DISCLOSURE}\n\n[scores]: {target}" if target else DISCLOSURE
    block = ("A block", [("GPT-5", "62.5 %", EDITION, cell)], note)
    assert Publication("notes", tmp_path).check(block) == code


@pytest.mark.parametrize("label", ["Terminal-Bench 2.0", "Terminal-Bench 2.0 tasks"])
def test_a_benchmark_with_a_version_is_not_the_figure(
    publication: Publication, label: str, capsys: pytest.CaptureFixture[str]
) -> None:
    row = ("GPT-5", "62.5 %", (label, "https://benchmark.example"), "")
    assert publication.check(("A block", [row], DISCLOSURE)) == 1
    assert "GPT-5 has no source link" in "".join(capsys.readouterr())


@pytest.mark.parametrize("kind", ["docs", "site"])
def test_a_column_without_a_title_is_not_the_source(
    tmp_path: Path, kind: str, capsys: pytest.CaptureFixture[str]
) -> None:
    block = ("A block", [HOSTED], DISCLOSURE, (*HEAD[:3], ""))
    assert Publication(kind, tmp_path).check(block, lang="xx") == 1
    assert "GPT-5 has no source link" in "".join(capsys.readouterr())


@pytest.mark.parametrize("kind", ["docs", "site"])
def test_a_translated_source_column_counts(tmp_path: Path, kind: str) -> None:
    block = ("Vergleich", [HOSTED], GERMAN, ("Modell", "Ergebnis", "Benchmark", "Quelle"))
    assert Publication(kind, tmp_path).check(block, lang="de") == 0


def test_a_change_to_the_shared_rule_starts_the_site_workflow() -> None:
    workflow = (ROOT / ".github" / "workflows" / "docs.yml").read_text(encoding="utf-8")
    paths = workflow.split("    paths:\n", 1)[1].split("  release:\n", 1)[0]
    assert f'- "{SITE.RELEASE_NOTES.relative_to(ROOT).as_posix()}"' in paths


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


@pytest.mark.xfail(strict=True, reason="issue #5571: notes checks merge consecutive tables")
@pytest.mark.parametrize("entry", ["row", "bundle"])
def test_notes_checks_preserve_the_boundary_between_tables(
    tmp_path: Path, entry: str, capsys: pytest.CaptureFixture[str]
) -> None:
    first = _markdown("Benchmarks", [(EDITION, "61.5 %")], "", ("Benchmark", "Ragon"))
    second = _markdown(
        "Same heading", [(EDITION, "62.5 %", SOURCE)], "", ("Benchmark", "GPT-5", "Source")
    ).split("\n", 1)[1]
    english = tmp_path / "en.md"
    english.write_text(first + second, encoding="utf-8")
    if entry == "row":
        assert NOTES.main(["--check-row", "en", str(english), str(english)]) == 1
        problems = capsys.readouterr().err
    else:
        problems = "\n".join(NOTES.check_bundle(tmp_path))
    assert 'en.md: block "Benchmarks": hosted figures without the disclosure' in problems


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
