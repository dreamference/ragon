"""The install box and the platform strip of the front page (Dec 1 steps 3 and 4)."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import re
import sys
from pathlib import Path

WEBSITE = Path(__file__).resolve().parent.parent / "website"
BASE = "https://github.com/dreamference/ragon/releases/latest/download/"
NODE = f"curl -fsSL {BASE}install.sh | bash -s -- --role node"
CLIENT = f"curl -fsSL {BASE}install.sh | bash -s -- --role client"
WINDOWS = f"irm {BASE}install.ps1 | iex"


def _builder():
    spec = importlib.util.spec_from_file_location(
        "website_builder", WEBSITE / "src" / "website_builder.py"
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules["website_builder"] = module
    spec.loader.exec_module(module)
    return module.WebsiteBuilder


def _page(tmp_path: Path, code: str = "en") -> str:
    _builder().build_next(tmp_path)
    return (tmp_path / "next" / code / "index.html").read_text(encoding="utf-8")


def _manifest() -> list[dict]:
    return json.loads((WEBSITE / "src" / "brand-assets.json").read_text(encoding="utf-8"))["marks"]


INSTALL_PAGE = WEBSITE.parent / "docs" / "get-started" / "installation.md"
SYSTEM_ANCHORS = (
    "install-node",
    "install-linux",
    "install-macos",
    "install-windows",
    "install-coming",
)


def test_install_page_has_the_commands_byte_exact_and_one_section_per_system() -> None:
    text = INSTALL_PAGE.read_text(encoding="utf-8")
    for command in (NODE, CLIENT, WINDOWS):
        assert f"\n{command}\n" in text, command
    for anchor in SYSTEM_ANCHORS:
        assert "{#" + anchor + "}" in text, anchor
    assert "new in 0.9" not in text.lower()
    top = text.split("## Install from a checkout")[0]
    assert (
        top.index("{#install-node}") < top.index("{#install-linux}") < top.index("{#install-macos}")
    )
    assert (
        top.index("{#install-macos}")
        < top.index("{#install-windows}")
        < top.index("{#install-coming}")
    )
    # each system section says what happens next and gives the first command
    for chunk in top.split("### ")[1:]:
        if "{#install-coming}" not in chunk.split("\n")[0]:
            # Windows PowerShell 5.1 has no `&&`, so there the two commands stand on lines of their own (#5690).
            windows = "{#install-windows}" in chunk.split("\n")[0]
            first = "Set-Location ~/project\n    ragon\n" if windows else "cd ~/project && ragon"
            assert "What happens next" in chunk and first in chunk, chunk[:40]


def test_install_page_trust_line_links_resolve_to_real_targets() -> None:
    text = INSTALL_PAGE.read_text(encoding="utf-8")
    assert f"{BASE}install.sh" in text and "../reference/privacy.md" in text
    assert "{#checking-a-release-by-hand}" in text
    assert (WEBSITE.parent / "docs" / "reference" / "privacy.md").is_file()
    assert (WEBSITE.parent / "install.sh").is_file() and (WEBSITE.parent / "install.ps1").is_file()


def test_every_page_carries_the_ragon_sends_nothing_line(tmp_path: Path) -> None:
    _builder().build_next(tmp_path)
    pages = list((tmp_path).rglob("index.html"))
    assert pages
    for page in pages:
        assert re.search(
            r'class="footer-trust"><a href="/(?:next/)?en/privacy/">',
            page.read_text(encoding="utf-8"),
        ), page
    assert "{#this-website}" in (WEBSITE.parent / "docs" / "reference" / "privacy.md").read_text(
        encoding="utf-8"
    )
    assert "Ragon sends no analytics or crash reports, and no telemetry by default" in (
        WEBSITE.parent / "mkdocs.yml"
    ).read_text(encoding="utf-8")


def test_the_docs_menu_and_the_front_menu_have_benchmarks_and_community(tmp_path: Path) -> None:
    _builder().build_next(tmp_path)
    page = (tmp_path / "next" / "en" / "index.html").read_text(encoding="utf-8")
    assert re.search(r'href="#benchmarks">Benchmarks</a>', page)
    assert re.search(r"<summary[^>]*>Community</summary>", page)
    assert 'href="https://github.com/dreamference/ragon/issues"' in page
    assert 'href="https://github.com/dreamference/ragon/discussions"' in page
    header = (WEBSITE.parent / "docs" / "overrides" / "partials" / "header.html").read_text(
        encoding="utf-8"
    )
    assert ">Benchmarks</a>" in header and "<summary>Community</summary>" in header
    assert header.count("ragon/discussions") == 2


def test_platform_strip_renders_only_manifest_logos_with_matching_hashes(tmp_path: Path) -> None:
    page = _page(tmp_path)
    section = page.split('id="hero-machines"')[1].split("</section>")[0]
    shown = re.findall(
        r'<li class="maker"><img class="maker-logo(?: maker-logo-dark)?" src="/([^"]+)" alt="([^"]+)"',
        section,
    )
    expected = [
        (m["file"], m["name"])
        for m in _manifest()
        if m.get("file") and "front-page" in m["surfaces"]
    ]
    assert shown == expected and shown
    for mark in _manifest():
        if mark.get("file"):
            assert (
                hashlib.sha256((WEBSITE / mark["file"]).read_bytes()).hexdigest() == mark["sha256"]
            )
        if mark.get("file_dark"):
            digest = hashlib.sha256((WEBSITE / mark["file_dark"]).read_bytes()).hexdigest()
            assert digest == mark["sha256_dark"]
    assert section.count("<li") == len(shown)
    assert [name for _, name in shown] == [
        "NVIDIA",
        "ASUS",
        "MSI",
        "Dell",
        "Acer",
        "GIGABYTE",
        "HP",
        "Lenovo",
        "Apple",
        "AMD",
        "ACEMAGIC",
        "BOSGAME",
    ]


def test_platform_strip_has_no_text_placeholder_where_a_logo_belongs(tmp_path: Path) -> None:
    section = _page(tmp_path).split('id="hero-machines"')[1].split("</section>")[0]
    for item in re.findall(r"<li\b.*?</li>", section, re.S):
        assert "<img" in item, item
        assert not re.sub(r"<[^>]+>", "", item).strip(), item  # no visible text in a logo slot
    for maker in (
        "NVIDIA",
        "ASUS",
        "Dell",
        "Acer",
        "Gigabyte",
        "HP",
        "Lenovo",
        "MSI",
        "Apple",
        "AMD",
    ):
        assert f"<li>{maker}</li>" not in section


def test_a_mark_with_a_wrong_hash_stops_the_build(tmp_path: Path, monkeypatch) -> None:
    builder = _builder()
    marks = json.loads((WEBSITE / "src" / "brand-assets.json").read_text(encoding="utf-8"))
    marks["marks"][0]["sha256"] = "0" * 64
    fake = tmp_path / "m.json"
    fake.write_text(json.dumps(marks), encoding="utf-8")
    monkeypatch.setattr(sys.modules[builder.__module__], "BRAND_MANIFEST", fake)
    try:
        builder.brand_strip()
    except ValueError as error:
        assert "sha256" in str(error)
    else:
        raise AssertionError("a mismatched logo must stop the build")


def test_no_maker_is_left_out() -> None:
    assert [m["id"] for m in _manifest() if not m.get("file")] == []


def test_integration_logos_sit_where_the_integrations_are_named(tmp_path: Path) -> None:
    marks = {m["id"]: m for m in _manifest()}
    assert {"jetbrains", "signal", "msi"} <= set(marks)
    editor = _page(tmp_path).split('id="editor"')[1].split("</section>")[0]
    assert marks["jetbrains"]["file"] in editor and marks["jetbrains"]["file_dark"] in editor
    assert 'href="https://www.jetbrains.com/"' in editor
    assert "JetBrains and the JetBrains logo are trademarks of JetBrains s.r.o." in editor
    signal_page = (WEBSITE.parent / "docs" / "apps" / "messengers" / "signal.md").read_text(
        encoding="utf-8"
    )
    assert f"/{marks['signal']['file']}#only-light" in signal_page
    assert f"/{marks['signal']['file_dark']}#only-dark" in signal_page
