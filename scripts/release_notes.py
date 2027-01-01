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
  marker. The header before the first rule is not checked, since it describes those markers.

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
        ReleaseNotesError: The spec is missing, has no description, or the description is unfinished.
    """
    if not path.is_file():
        raise ReleaseNotesError(f"{path} does not exist; write the version's release notes first")
    body = extract(path.read_text(encoding="utf-8"))
    problem = unfinished(body)
    if problem:
        raise ReleaseNotesError(f"{path}: {problem}")
    return "\n".join(unwrap(body)) + "\n"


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
    english = _text_lines(rendered_english)
    if not english:
        return problems + ["en.md is empty"]
    problems.extend(_check_row("en", english, english))
    for code in LANGUAGES[1:]:
        if code in present:
            lines = _text_lines((folder / f"{code}.md").read_text(encoding="utf-8"))
            problems.extend(_check_row(code, lines, english))
    return problems


def _check_row(code: str, lines: list[str], english: list[str]) -> list[str]:
    """Apply the row checks, including source-side checks for English."""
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
    return problems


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
    args = parser.parse_args(argv)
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
            english = _text_lines(Path(english_path).read_text(encoding="utf-8"))
            row = _text_lines(Path(row_path).read_text(encoding="utf-8"))
            problems = _check_row(code, row, english)
            if code != "en":
                problems = _check_row("en", english, english) + problems
        for problem in problems:
            print(f"release notes: {problem}", file=sys.stderr)
        return 1 if problems else 0
    path = args.spec if args.spec else spec_path(args.version or args.check_translations)
    try:
        notes = render(path)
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
