"""The GitHub release description of a version, taken from its notes spec.

``specs/DREAMFERENCE_RELEASE_<version>.md`` holds a status header, then the description between its
first two lines that are ``---`` alone (outside a code fence), then anything after (a checklist, for
example). The release workflow (``.github/workflows/release.yml``) publishes that text as the
release's description, so this script:

- extracts it;
- unwraps hard-wrapped paragraphs and list items into single lines, because GitHub renders every
  newline in a release body as a line break. Headings, tables, code fences, HTML comments and blank
  lines are kept as they are, and a list item's nesting (its indentation) is kept;
- refuses a description that is not finished: one that still contains ``{{TBD`` or a ``VARIANT``
  marker. The header before the first rule is not checked, since it describes those markers;
- refuses benchmark figures of hosted models without their disclosure, source or benchmark edition.

Usage::

    python3 scripts/release_notes.py specs/DREAMFERENCE_RELEASE_0.9.0.md
    python3 scripts/release_notes.py --version 0.9.0 [--out body.md]

Exit status 0 with the description on standard output (or in ``--out``); 1 with one line on
standard error naming what is wrong. Standard library only: the workflow runs it with the runner's
own ``python3``, before anything is installed.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Final, List, Optional

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
RULE: Final[str] = "---"
RULES_REQUIRED: Final[int] = 2
BACKTICK: Final[str] = "`"
UNFINISHED_MARKERS: Final[tuple] = ("{{TBD", "VARIANT")
FENCE: Final[re.Pattern] = re.compile(r"^\s*(`{3,}|~{3,})(.*)$")
LIST_ITEM: Final[re.Pattern] = re.compile(r"^\s*([-*+]|(\d+)[.)])\s+")
STANDALONE: Final[re.Pattern] = re.compile(r"^\s*(#{1,6}\s|\||<!--|-->|\*\*\*\s*$|___\s*$)")


LANGUAGES: Final[tuple] = (
    "en", "zh", "hi", "es", "ar", "fr", "bn", "pt", "id", "ur",
    "ru", "de", "ja", "pcm", "mr", "vi", "te", "sw", "ha", "tr",
)  # fmt: skip
PLACEHOLDER: Final[re.Pattern] = re.compile(r"\{([A-Za-z][A-Za-z0-9_]*)\}")
INLINE_CODE: Final[re.Pattern] = re.compile(r"(?<!`)(`+)(?!`).+?(?<!`)\1(?!`)")
# Existing specs unwrap paragraphs of up to 859 characters. Allow fourfold translation growth.
MAX_LINE_CHARS: Final[int] = 3600
MAX_GROWTH: Final[int] = 4
# ruff: noqa: RUF001 (the sentences below are in their own scripts)
# What a reader is told in every block that shows a hosted model's benchmark figures, word for word.
HOSTED_DISCLOSURES: Final[dict[str, str]] = {
    "en": "The hosted-model figures come from their publishers. We did not measure them.",
    "zh": "托管模型的数据来自其发布方。我们没有测量这些数据。",
    "hi": "होस्ट किए गए मॉडलों के आँकड़े उनके प्रकाशकों के हैं। हमने उन्हें नहीं मापा है।",
    "es": "Las cifras de los modelos alojados proceden de sus editores. Nosotros no las hemos medido.",
    "ar": "أرقام النماذج المستضافة مصدرها ناشروها. نحن لم نقسها.",
    "fr": "Les chiffres des modèles hébergés viennent de leurs éditeurs. Nous ne les avons pas mesurés.",
    "bn": "হোস্ট করা মডেলগুলোর পরিসংখ্যান তাদের প্রকাশকদের দেওয়া। আমরা সেগুলো পরিমাপ করিনি।",
    "pt": "Os números dos modelos hospedados vêm de seus fornecedores. Nós não os medimos.",
    "id": "Angka model yang di-host berasal dari penerbitnya. Kami tidak mengukurnya.",
    "ur": "ہوسٹ کیے گئے ماڈلز کے اعداد و شمار ان کے ناشرین کے ہیں۔ ہم نے ان کی پیمائش نہیں کی۔",
    "ru": "Показатели облачных моделей взяты у их издателей. Мы их не измеряли.",
    "de": "Die Zahlen der gehosteten Modelle stammen von ihren Anbietern. Wir haben sie nicht gemessen.",
    "ja": "ホスト型モデルの数値は提供元が公表したものです。当方では測定していません。",
    "pcm": "Di hosted-model figures come from di people wey publish dem. We no measure dem.",
    "mr": "होस्ट केलेल्या मॉडेल्सची आकडेवारी त्यांच्या प्रकाशकांची आहे. आम्ही ती मोजलेली नाही.",
    "vi": "Số liệu của các mô hình được lưu trữ do nhà phát hành công bố. Chúng tôi không đo các số liệu này.",
    "te": "హోస్ట్ చేసిన మోడళ్ల గణాంకాలు వాటి ప్రచురణకర్తలు ఇచ్చినవి. మేము వాటిని కొలవలేదు.",
    "sw": "Takwimu za modeli zinazopangishwa zinatoka kwa wachapishaji wake. Sisi hatukuzipima.",
    "ha": "Alkaluman samfuran da ake gudanarwa a gajimare sun fito ne daga masu wallafa su. Ba mu auna su ba.",
    "tr": "Barındırılan modellerin rakamları yayıncılarından alınmıştır. Bunları biz ölçmedik.",
}
# The title of the table column that gives each figure's source. The English one counts in every language.
SOURCE_COLUMNS: Final[dict[str, str]] = {
    "en": "Source", "zh": "来源", "hi": "स्रोत", "es": "Fuente", "ar": "المصدر", "fr": "Source",
    "bn": "উৎস", "pt": "Fonte", "id": "Sumber", "ur": "ماخذ", "ru": "Источник", "de": "Quelle",
    "ja": "出典", "pcm": "Source", "mr": "स्रोत", "vi": "Nguồn", "te": "మూలం", "sw": "Chanzo",
    "ha": "Tushe", "tr": "Kaynak",
}  # fmt: skip
# The models only their provider serves. Names and benchmarks stay as they are in every language, so a block is
# recognised by them and not by a mark that a translation or a rendering can lose with the disclosure.
HOSTED_MODEL: Final[re.Pattern] = re.compile(
    r"(?<![A-Za-z0-9_-])(?:o[1-9](?:-(?:mini|pro))?"
    r"|(?i:gpt-?\s?\d[a-z0-9]*(?:\.\d+)?(?:-\d{4}-\d\d-\d\d)?(?:[ -](?:mini|nano|pro|codex|max))*"
    r"|claude[ -]\d(?:\.\d+)?(?:[ -](?:opus|sonnet|haiku))?"
    r"|(?:claude[ -])?(?:opus|sonnet|haiku|fable)[ -]\d(?:[.-]\d{1,2})?"
    r"|gemini[ -]\d(?:\.\d+)?(?:[ -](?:pro|flash|ultra|lite))*"
    r"|grok[ -]\d(?:\.\d+)?))(?![A-Za-z0-9_])"
)
BENCHMARK_EDITION: Final[re.Pattern] = re.compile(
    r"SWE-bench[ -](?:Verified|Pro|Lite|Multimodal|Multilingual)|SimpleQA[ -]Verified|GPQA[ -]Diamond"
    r"|Terminal-Bench[ -]v?\d+(?:\.\d+)*|ARC-AGI-\d|AIME[ -]20\d\d|LiveCodeBench[ -]v\d|MMLU-Pro",
    re.I,
)
WEB_LINK: Final[re.Pattern] = re.compile(r"https?://[^\s)>\"]+")
# A Markdown link, not an image: its text and its target. A reference link's definition: its name and its target.
LINK: Final[re.Pattern] = re.compile(
    r"(?<!!)\[((?:[^\[\]]|\[[^\[\]]*\])*)\]\(\s*<?([^\s)>]*)[^)]*\)"
)
REFERENCE: Final[re.Pattern] = re.compile(r"(?<!!)\[([^\[\]]+)\](?:\[([^\[\]]*)\])?(?![\[(:])")
DEFINITION: Final[re.Pattern] = re.compile(r"^ {0,3}\[([^\[\]]+)\]:[ \t]*<?([^\s>]+)", re.M)
CELL_BORDER: Final[re.Pattern] = re.compile(r"(?<!\\)\|")
# Numbers that are not a result: a version, a price, a size or a speed.
NOT_A_RESULT: Final[re.Pattern] = re.compile(
    r"\d+(?:\.\d+){2,}|[$€£]\s?\d[\d.,]*|\d[\d.,]*\s?(?:USD|[KMGT]i?B|[KMB]|ms|s|tok/s)(?![A-Za-z])"
)
RESULT: Final[re.Pattern] = re.compile(r"\d\s?[%٪]|(?<![\d.,])\d{2,3}[.,٫]\d(?![\d.]*\.\d)")
CELL_RESULT: Final[re.Pattern] = re.compile(r"\d[.,٫]\d|\|[\s*_]*\d+[\s*_]*(?=\|)")
HEADING: Final[re.Pattern] = re.compile(r"^\s*#{1,6}\s+(.*?)[\s#¶]*$")
HTML_COMMENT: Final[re.Pattern] = re.compile(r"<!--.*?-->", re.S)


class ReleaseNotesError(Exception):
    """The notes spec is missing, has no description, or the description is not finished."""


def spec_path(version: str, root: Optional[Path] = None) -> Path:
    """The notes spec of a version.

    Args:
        version: The release version without the leading ``v`` (``0.9.0``, ``0.9.0-rc.1``).
        root: The repository root; this checkout by default.

    Returns:
        ``<root>/specs/DREAMFERENCE_RELEASE_<version>.md``; a pre-release names its own file.
    """
    return (root or ROOT) / "specs" / f"DREAMFERENCE_RELEASE_{version}.md"


def _fence_after(line: str, fence: str | None) -> str | None:
    """Return the active fence after a Markdown line."""
    match = FENCE.match(line)
    if not match:
        return fence
    marker, rest = match.groups()
    if fence is None:
        if marker.startswith(BACKTICK) and BACKTICK in rest:
            return None
        return marker
    if marker.startswith(fence) and not rest.strip():
        return None
    return fence


def extract(text: str) -> List[str]:
    """The lines between the first two ``---`` rules outside a code fence.

    Args:
        text: The whole notes spec.

    Returns:
        The description's lines, without leading and trailing blank lines.

    Raises:
        ReleaseNotesError: Fewer than two rules, or nothing between them.
    """
    rules: List[int] = []
    fence: str | None = None
    lines = text.splitlines()
    for number, line in enumerate(lines):
        fence = _fence_after(line, fence)
        if fence is None and line.rstrip() == RULE:
            rules.append(number)
            if len(rules) == RULES_REQUIRED:
                break
    if len(rules) < RULES_REQUIRED:
        raise ReleaseNotesError(
            f"found {len(rules)} line(s) consisting of '---' alone; the description is the text "
            "between the first two"
        )
    body = lines[rules[0] + 1 : rules[1]]
    while body and not body[0].strip():
        body.pop(0)
    while body and not body[-1].strip():
        body.pop()
    if not body:
        raise ReleaseNotesError("the text between the first two '---' lines is empty")
    return body


def starts_item(line: str, block: Optional[str]) -> bool:
    """Whether a line starts a list item rather than continuing the block above it.

    Args:
        line: The line.
        block: The block it would continue, or None.

    Returns:
        True for a bullet; for a numbered item, when there is no block, the block is a list item
        or an indented paragraph inside one (the item is its sibling), or the number is 1.
    """
    match = LIST_ITEM.match(line)
    if not match:
        return False
    number = match.group(2)
    in_list = block is None or bool(LIST_ITEM.match(block)) or block[:1].isspace()
    return number is None or in_list or int(number) == 1


def unwrap(lines: List[str]) -> List[str]:
    """Join hard-wrapped paragraphs and list items into one line each.

    A line continues the block above it unless it is blank, starts a list item, is a heading, a
    table row, an HTML comment or a thematic break, or the line above ends in a Markdown hard break
    (two spaces or a backslash). Code fences are copied verbatim. As in CommonMark, a numbered item
    other than ``1.`` does not interrupt a paragraph, so a wrapped sentence whose next line begins
    with a figure (``100. That…``) stays one line.

    Args:
        lines: The description's lines.

    Returns:
        The unwrapped lines.
    """
    out: List[str] = []
    block: Optional[str] = None
    fence: str | None = None
    hard_break = False

    def flush() -> None:
        nonlocal block
        if block is not None:
            out.append(block)
            block = None

    for raw in lines:
        line = raw.rstrip()
        next_fence = _fence_after(line, fence)
        if fence is not None or next_fence is not None:
            fence = next_fence
            flush()
            out.append(raw)
            hard_break = False
            continue
        if not line:
            flush()
            out.append("")
            hard_break = False
            continue
        if STANDALONE.match(line):
            flush()
            out.append(line)
            hard_break = False
            continue
        if block is None or hard_break or starts_item(line, block):
            flush()
            block = line
        else:
            block = f"{block} {line.strip()}"
        hard_break = raw.endswith("  ") or line.endswith("\\")
    flush()
    return out


def unfinished(lines: List[str]) -> Optional[str]:
    """The first marker of an unfinished description, if any.

    Args:
        lines: The description's lines.

    Returns:
        A message naming the marker and its line within the description, or None.
    """
    for number, line in enumerate(lines, start=1):
        for marker in UNFINISHED_MARKERS:
            if marker in line:
                return (
                    f"the description still contains '{marker}' (line {number}"
                    " after the first '---'): fill or remove it"
                )
    return None


def render(path: Path) -> str:
    """The release description of a notes spec, ready for ``gh release create --notes-file``.

    Args:
        path: The notes spec.

    Returns:
        The unwrapped description, ending in one newline.

    Raises:
        ReleaseNotesError: The spec is missing, has no description, or the description is unfinished
            or shows hosted-model figures without their disclosure, source or edition.
    """
    if not path.is_file():
        raise ReleaseNotesError(f"{path} does not exist; write the version's release notes first")
    body = extract(path.read_text(encoding="utf-8"))
    problem = unfinished(body)
    if problem:
        raise ReleaseNotesError(f"{path}: {problem}")
    notes = "\n".join(unwrap(body)) + "\n"
    problems = hosted_figure_problems(str(path), notes)
    if problems:
        raise ReleaseNotesError("; ".join(problems))
    return notes


def _words(text: str) -> str:
    """A text's words, without Markdown emphasis and line breaks."""
    return " ".join(re.sub(r"[*_]", "", text).split())


def _shows_hosted_result(line: str, header: str) -> bool:
    """Whether a line, or a table row under its header, gives a hosted model's benchmark result."""
    if not (HOSTED_MODEL.search(line) or HOSTED_MODEL.search(header)):
        return False
    rest = NOT_A_RESULT.sub("", HOSTED_MODEL.sub("", WEB_LINK.sub("", line)))
    return bool(RESULT.search(rest) or (header and CELL_RESULT.search(rest)))


def _inline_references(text: str) -> str:
    """A text whose reference links are written as inline links."""
    targets = {_words(name).lower(): target for name, target in DEFINITION.findall(text)}

    def inline(link: re.Match[str]) -> str:
        target = targets.get(_words(link[2] or link[1]).lower())
        return f"[{link[1]}]({target})" if target else link[0]

    return REFERENCE.sub(inline, text) if targets else text


def _links_to_source(text: str) -> bool:
    """Whether a text has a web link that is not just a model's or a benchmark's name made a link."""
    for label, target in LINK.findall(text):
        named = HOSTED_MODEL.sub("", BENCHMARK_EDITION.sub("", WEB_LINK.sub("link", label)))
        if WEB_LINK.match(target) and re.search(r"\w", named):
            return True
    return bool(WEB_LINK.search(LINK.sub("", text)))


def _table_cells(line: str, header: str) -> list[tuple[str, str]]:
    """Pair each cell with its column heading."""
    return [
        (_words(LINK.sub(r"\1", name)), cell)
        for name, cell in zip(CELL_BORDER.split(header), CELL_BORDER.split(line), strict=False)
    ]


def _figure_cell(cell: str, model_context: str) -> bool:
    """Check a cell for a figure, excluding benchmark edition numbers."""
    return _shows_hosted_result(f"|{BENCHMARK_EDITION.sub('', cell)}|", model_context)


def _table_has_sources(
    line: str,
    cells: list[tuple[str, str]],
    model_columns: list[tuple[str, str]],
    titles: set[str],
) -> bool:
    """Check links in the cells that give hosted results, or in the row's source column."""
    row_source = any(name.lower() in titles and WEB_LINK.search(cell) for name, cell in cells)
    if model_columns:
        # A source cell can identify one otherwise unlinked figure.
        missing = sum(
            _figure_cell(cell, model) and not _links_to_source(cell)
            for model, cell in model_columns
        )
        return missing <= int(row_source)
    if row_source:
        return True
    result_columns = [cell for name, cell in cells if name.lower() in {"result", "score"}]
    figures = [
        cell
        for cell in (result_columns or [cell for name, cell in cells if name.lower() not in titles])
        if _figure_cell(cell, line)
    ]
    return len(figures) == 1 and _links_to_source(figures[0])


def _has_source(
    line: str,
    cells: list[tuple[str, str]],
    model_columns: list[tuple[str, str]],
    language: str,
) -> bool:
    """Whether the hosted figure of a line, or of a table row under its header, has its source link.

    In a table the link stands in the source column or in the figure's own cell; in running text, in the
    figure's sentence or in one that starts with the source word right after it.
    """
    titles = {SOURCE_COLUMNS["en"].lower(), SOURCE_COLUMNS.get(language, "Source").lower()}
    if cells:
        return _table_has_sources(line, cells, model_columns, titles)
    words = "|".join(re.escape(title) for title in titles)
    sentences = re.split(
        rf"(?:(?<=[.!?؟।۔])\s+|(?<=[。！？])\s*)(?!(?i:[\[*_]*(?:{words})\b))", line
    )
    shown = [sentence for sentence in sentences if _shows_hosted_result(sentence, "")]
    return all(_links_to_source(sentence) for sentence in shown or [line])


def hosted_figure_problems(name: str, text: str, language: str = "en") -> list[str]:
    """Check that hosted models' benchmark figures stand with their disclosure, source and edition.

    A block is a table, or the lines of text, that gives such figures; it ends at the next table or
    heading. Each block needs the language's sentence of ``HOSTED_DISCLOSURES`` after it or directly
    before it, and one sentence serves one block. Each line or row with such a figure needs a web link as
    its source (``_has_source``) and a benchmark edition, its own or its table header's. Code blocks and
    comments do not count.

    Args:
        name: The file, for the messages.
        text: The text as Markdown.
        language: The text's language, one of ``LANGUAGES``.

    Returns:
        One message per problem, naming the file and the block.
    """
    disclosure = _words(HOSTED_DISCLOSURES.get(language, HOSTED_DISCLOSURES["en"]))
    problems: list[str] = []
    heading = header = ""
    bare = given = covered = (
        False  # a block lacks it; it stands ready for the next; this one has it
    )
    fence: str | None = None
    for raw in [*_inline_references(HTML_COMMENT.sub("", text)).splitlines(), "# "]:
        previous, fence = fence, _fence_after(raw, fence)
        if previous or fence:
            continue
        line = raw.lstrip("> ")
        title = HEADING.match(line)
        row = line.startswith("|")
        if title or (row and not header):
            if bare:
                problems.append(f'{name}: block "{heading}": hosted figures without the disclosure')
            bare = covered = False
        if title:
            heading, given = title.group(1), False
        header = (header or line) if row else ""
        cells = _table_cells(line, header) if header else []
        model_columns = [(name, cell) for name, cell in cells if HOSTED_MODEL.search(name)]
        if model_columns:
            has_result = any(_figure_cell(cell, model) for model, cell in model_columns)
        else:
            has_result = _shows_hosted_result(line, header)
        if has_result:
            covered, given = covered or given, False
            bare = not covered
            model = HOSTED_MODEL.search(line) or HOSTED_MODEL.search(header)
            where = f'{name}: block "{heading}": {model.group(0) if model else ""}'
            if not _has_source(line, cells, model_columns, language):
                problems.append(f"{where} has no source link")
            if not BENCHMARK_EDITION.search(line + header):
                problems.append(f"{where} names no benchmark edition")
        if disclosure in _words(line):
            bare, given, covered = False, not bare, False
    return problems


def candidate_notes(path: Path, version: str) -> str:
    """Render a candidate's notes and its versioned known issues.

    Args:
        path: The release notes spec.
        version: The release version.

    Returns:
        The complete text of the candidate draft.

    Raises:
        ReleaseNotesError: The notes or known issues are missing or unfinished.
    """
    notes = render(path)
    if version == "0.9.12":
        # The existing notes already record this release's known issues in the draft body.
        _, heading, issues = notes.partition("\n### Known issues\n")
        if not heading or not issues.strip():
            raise ReleaseNotesError(f"{path}: the Known issues section is missing or empty")
        return notes

    known_issues = path.with_name(f"DREAMFERENCE_KNOWN_ISSUES_{version}.md")
    try:
        issues = known_issues.read_text(encoding="utf-8").strip("\n")
    except (OSError, UnicodeError) as error:
        raise ReleaseNotesError(f"{known_issues}: cannot read known issues") from error
    if not issues.strip():
        raise ReleaseNotesError(f"{known_issues}: known issues are empty")
    problem = unfinished(issues.splitlines())
    if problem:
        raise ReleaseNotesError(f"{known_issues}: {problem}")
    return f"{notes}\n### Known issues\n\n{issues}\n"


def bundle_dir(version: str, root: Optional[Path] = None) -> Path:
    """The folder of a version's localized notes.

    Args:
        version: The release version without the leading ``v``.
        root: The repository root; this checkout by default.

    Returns:
        ``<root>/docs/releases/<version>``, holding ``<language>.md`` for each of the 20 languages.
    """
    return (root or ROOT) / "docs" / "releases" / version


def _names(text: str) -> List[str]:
    """The sorted placeholder names of a text, a repeated name kept as often as it occurs."""
    return sorted(PLACEHOLDER.findall(text))


def _text_lines(text: str) -> List[str]:
    """The non-blank lines of a notes file."""
    return [line for line in text.splitlines() if line.strip()]


def _prose_lines(lines: list[str]) -> list[tuple[str, bool]]:
    """Return each line's prose and whether a fence is open after the line."""
    prose: list[tuple[str, bool]] = []
    fence: str | None = None
    for line in lines:
        next_fence = _fence_after(line, fence)
        line_prose = "" if fence or next_fence else INLINE_CODE.sub(" ", line)
        prose.append((line_prose, next_fence is not None))
        fence = next_fence
    return prose


def check_bundle(folder: Path, *, rendered_english: str | None = None) -> List[str]:
    """Check a version's 20 localized notes against its English file, as the UI's T18 does for keys.

    Rules: every language has a file and nothing else is there; a file is not empty and has the
    English file's non-blank line count; its placeholders (``{name}``) match line by line; no line
    is longer than the limit; the whole is at most four times the English length; and a language
    other than English does not carry English prose unchanged, except for the product/version
    heading. Fences must close and their boundaries must match English on non-blank lines.
    Code blocks and spans are ignored when checking prose and placeholders.

    Args:
        folder: ``docs/releases/<version>``.
        rendered_english: The rendered spec when the release build supplies English itself.

    Returns:
        One message per problem, empty when the bundle passes.
    """
    problems: List[str] = []
    folder_exists = folder.is_dir()
    if not folder_exists and rendered_english is None:
        return [f"{folder} does not exist"]
    files = list(folder.iterdir()) if folder_exists else []
    present = {path.stem for path in files if path.suffix == ".md" and path.is_file()}
    others = sorted(
        path.name
        for path in files
        if path.suffix != ".md" or path.stem not in LANGUAGES or not path.is_file()
    )
    if rendered_english is not None:
        if "en" in present and (folder / "en.md").read_bytes() != rendered_english.encode("utf-8"):
            problems.append("en.md differs from the rendered English notes spec")
        present.add("en")
    problems += [f"{code}.md is missing" for code in LANGUAGES if code not in present]
    problems += [f"{name} is not one of the 20 languages' files" for name in others]
    if "en" not in present:
        return problems
    if rendered_english is None:
        rendered_english = (folder / "en.md").read_text(encoding="utf-8")
    english = rendered_english.splitlines()
    if not any(line.strip() for line in english):
        return problems + ["en.md is empty"]
    problems.extend(_check_row("en", english, english))
    for code in LANGUAGES[1:]:
        if code in present:
            lines = (folder / f"{code}.md").read_text(encoding="utf-8").splitlines()
            problems.extend(_check_row(code, lines, english))
    return problems


def _check_row(code: str, content: list[str], english: list[str]) -> list[str]:
    """Apply the row checks, including source-side checks for English."""
    text = "\n".join(content)
    lines = _text_lines(text)
    english = [line for line in english if line.strip()]
    if not lines:
        return [f"{code}.md is empty"]
    problems: list[str] = []
    if len(lines) != len(english):
        problems.append(f"{code}.md has {len(lines)} lines, English has {len(english)}")
    if len(lines) == len(english) and sum(map(len, lines)) > MAX_GROWTH * sum(map(len, english)):
        problems.append(f"{code}.md is more than {MAX_GROWTH} times as long as English")
    row_prose = _prose_lines(lines)
    if row_prose[-1][1]:
        problems.append(f"{code}.md has an unclosed code fence")
    english_prose = row_prose if code == "en" else _prose_lines(english)
    for number, (line, (prose, fenced)) in enumerate(zip(lines, row_prose, strict=True), start=1):
        prefix = f"{code}.md line {number}"
        if len(line) > MAX_LINE_CHARS:
            problems.append(f"{prefix}: longer than {MAX_LINE_CHARS} characters")
        if re.search(r"[{}]", PLACEHOLDER.sub("", prose)):
            problems.append(f"{prefix}: malformed placeholders")
        if code == "en" or number > len(english):
            continue
        source, source_fenced = english_prose[number - 1]
        if fenced != source_fenced:
            problems.append(f"{prefix}: code fence boundary differs from English")
            continue
        if _names(prose) != _names(source):
            problems.append(f"{prefix}: placeholders differ from English")
        if prose.split() == source.split() and _has_prose(source):
            problems.append(f"{prefix}: untranslated")
    return problems + hosted_figure_problems(f"{code}.md", text, code)


def _has_prose(line: str) -> bool:
    """Identify prose outside link targets and the product/version heading."""
    if re.fullmatch(r"#{1,6}\s+Ragon \d+(?:\.\d+)+(?:-[0-9A-Za-z.]+)?", line.strip()):
        return False
    stripped = PLACEHOLDER.sub("", line)
    stripped = re.sub(r"(?<=\])\([^)]*\)|https?://\S+", "", stripped)
    return any(character.isalpha() for character in stripped)


def main(argv: Optional[List[str]] = None) -> int:
    """Print or write a version's release description.

    Args:
        argv: The command line without the program name.

    Returns:
        0 when the description was written, 1 when it is missing or unfinished.
    """
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("spec", nargs="?", type=Path, help="the notes spec")
    source.add_argument(
        "--version", help="the version; reads specs/DREAMFERENCE_RELEASE_<version>.md"
    )
    source.add_argument(
        "--check-bundle",
        metavar="VERSION",
        help="check docs/releases/<version>/ (the 20 languages' notes) instead of rendering",
    )
    source.add_argument(
        "--check-translations",
        metavar="VERSION",
        help="check the committed translations against the rendered English spec",
    )
    source.add_argument("--check-row", nargs=3, metavar=("LOCALE", "ENGLISH", "ROW"))
    parser.add_argument(
        "--out", type=Path, help="write the description here instead of standard output"
    )
    parser.add_argument(
        "--candidate", action="store_true", help="include the version's required known issues"
    )
    args = parser.parse_args(argv)
    if args.candidate and not args.version:
        parser.error("--candidate requires --version")
    if args.check_bundle or args.check_row:
        if args.check_bundle:
            folder = bundle_dir(args.check_bundle)
            problems = check_bundle(folder)
            if not problems and args.out:
                bundle = {
                    code: (folder / f"{code}.md").read_text(encoding="utf-8") for code in LANGUAGES
                }
                args.out.write_text(json.dumps(bundle, ensure_ascii=False) + "\n", encoding="utf-8")
        else:
            code, english_path, row_path = args.check_row
            if code not in LANGUAGES:
                parser.error(f"unknown locale {code}")
            english = Path(english_path).read_text(encoding="utf-8").splitlines()
            row = Path(row_path).read_text(encoding="utf-8").splitlines()
            problems = _check_row(code, row, english)
            if code != "en":
                problems = _check_row("en", english, english) + problems
        for problem in problems:
            print(f"release notes: {problem}", file=sys.stderr)
        return 1 if problems else 0
    path = args.spec if args.spec else spec_path(args.version or args.check_translations)
    try:
        notes = candidate_notes(path, args.version) if args.candidate else render(path)
    except ReleaseNotesError as error:
        print(f"release notes: {error}", file=sys.stderr)
        return 1
    if args.check_translations:
        problems = check_bundle(bundle_dir(args.check_translations), rendered_english=notes)
        for problem in problems:
            print(f"release notes: {problem}", file=sys.stderr)
        return 1 if problems else 0
    if args.out:
        args.out.write_text(notes, encoding="utf-8")
    else:
        sys.stdout.write(notes)
    return 0


if __name__ == "__main__":
    sys.exit(main())
