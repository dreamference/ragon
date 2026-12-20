"""Every relative link and anchor in docs/ (outside releases/) points at a page that exists."""

import os
import re
from pathlib import Path

DOCS = Path(__file__).resolve().parent.parent / "docs"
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
