"""Every relative link and anchor in docs/ (outside releases/) points at a page that exists.

The README is held to the same, with its pictures and its links into the published docs.
"""

import os
import re
from pathlib import Path

DOCS = Path(__file__).resolve().parent.parent / "docs"
README = DOCS.parent / "README.md"
SITE_DOCS = "https://ragon.dreamference.ai/docs/"
FENCE = re.compile(r"```.*?```", re.S)


def _slug(heading: str) -> str:
    heading = re.sub(r"`|\*|\[|\]\([^)]*\)", "", heading).strip().lower()
    heading = re.sub(r"[^\w\- ]", "", heading)
    return re.sub(r"\s", "-", heading)


def _anchors(page: Path) -> set:
    text = FENCE.sub("", page.read_text(errors="ignore"))
    found = set(re.findall(r'id="([^"]+)"', text)) | set(re.findall(r"\{#([\w-]+)\}", text))
    for m in re.finditer(r"^#{1,6}\s+(.*?)(\s*\{#([\w-]+)\})?\s*$", text, re.M):
        found.add(m.group(3) or _slug(m.group(1)))
    return found


def test_relative_links_and_anchors_in_docs_resolve():
    broken = []
    for page in sorted(DOCS.rglob("*.md")):
        if "releases" in page.parts:
            continue
        text = FENCE.sub("", page.read_text(errors="ignore"))
        for m in re.finditer(r"(?<!!)\[[^\]]*\]\(([^)\s]+)", text):
            url = m.group(1)
            path, _, frag = url.partition("#")
            if re.match(r"(https?:|mailto:|tel:)", url) or path.startswith("/"):
                continue
            target = Path(os.path.normpath(page.parent / path)) if path else page
            if target.is_dir():
                target = target / "index.md"
            if not target.exists():
                broken.append(f"{page.relative_to(DOCS)}: {url} (missing)")
            elif frag and target.suffix == ".md" and frag not in _anchors(target):
                broken.append(f"{page.relative_to(DOCS)}: {url} (anchor)")
    assert not broken, broken


def _broken_readme_links(readme: Path) -> list:
    """Links of a README that stands in the repository root and that do not open."""
    text = FENCE.sub("", readme.read_text(encoding="utf-8"))
    # `[![badge](picture)](target)` holds two links; HTML names files in src and srcset.
    links = re.findall(r"\]\(([^)\s]+)", text)
    links += re.findall(r'(?:src|srcset|href)="([^"\s]+)', text)
    broken = []
    for url in links:
        path, _, frag = url.partition("#")
        if url.startswith(SITE_DOCS):
            name = path.removeprefix(SITE_DOCS).strip("/")
            pages = [DOCS / f"{name}.md", DOCS / name / "index.md"]
            target = next((page for page in pages if page.is_file()), pages[0])
        elif re.match(r"(https?:|mailto:|tel:)", url):
            continue
        else:
            target = README.parent / path if path else readme
        if not target.exists():
            broken.append(f"{url} (missing)")
        elif frag and target.suffix == ".md" and frag not in _anchors(target):
            broken.append(f"{url} (anchor)")
    return broken


def test_links_anchors_and_pictures_of_the_readme_resolve():
    assert _broken_readme_links(README) == []


def test_a_dead_link_in_the_readme_is_caught(tmp_path):
    copy = tmp_path / "README.md"
    dead = [
        "release/no-such-file.md",
        "#no-such-section",
        "specs/README.md#no-such-section",
        f"{SITE_DOCS}no/such/page/",
        f"{SITE_DOCS}get-started/installation/#no-such-section",
    ]
    lines = [f"[a link]({url})" for url in dead]
    lines += ["[![badge](https://img.shields.io/x)](NO-LICENSE)", '<img src="images/no-such.svg">']
    text = README.read_text(encoding="utf-8")
    copy.write_text(text + "\n" + "\n\n".join(lines) + "\n", encoding="utf-8")
    broken = {entry.split(" ")[0] for entry in _broken_readme_links(copy)}
    assert broken == {*dead, "NO-LICENSE", "images/no-such.svg"}


def test_no_page_has_a_section_twice():
    """A section that landed by two routes stands in its page twice, word for word."""
    twice = []
    for page in sorted(DOCS.rglob("*.md")):
        sections = re.split(r"^(?=## )", page.read_text(encoding="utf-8"), flags=re.M)[1:]
        whole = [section.strip() for section in sections if section.strip().count("\n") > 0]
        twice += [
            f"{page.relative_to(DOCS)}: {section.splitlines()[0]}"
            for section in {s for s in whole if whole.count(s) > 1}
        ]
    assert not twice, twice


def test_the_code_of_conduct_names_the_decided_contact():
    """Enforcement says where to report, and it is the address the organisation spec decided (#1611)."""
    spec = (DOCS.parent / "specs" / "DREAMFERENCE_ORGANISATION.md").read_text(encoding="utf-8")
    (address,) = re.findall(r"^\|[^|]*\| Code of conduct contact \| `([^`]+)` \|$", spec, re.M)
    conduct = (DOCS.parent / "CODE_OF_CONDUCT.md").read_text(encoding="utf-8")
    enforcement = conduct.split("\n## Enforcement\n", 1)[1].split("\n## ", 1)[0]
    assert f"enforcement at\n{address}." in enforcement, enforcement


BROWSER_WORDS = re.compile(
    r"browser|navegador|navigateur|браузер|tarayıcı|ブラウザ|浏览器|متصفح|ब्राउझर|mai bincike"  # noqa: RUF001
    r"|kivinjari|trình duyệt|RFC1918",
    re.IGNORECASE,
)


def test_the_0_9_10_notes_offer_no_browser():
    """In 0.9.10 every tool of `ragon browser` answered only "is not implemented yet"."""
    notes = sorted((DOCS / "releases/0.9.10").glob("*.md"))
    assert len(notes) == 19
    notes.append(DOCS.parent / "specs/DREAMFERENCE_RELEASE_0.9.10.md")
    assert [p.name for p in notes if BROWSER_WORDS.search(p.read_text(encoding="utf-8"))] == []
