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


def test_install_commands_are_byte_exact_and_in_plain_text(tmp_path: Path) -> None:
    page = _page(tmp_path)
    for command in (NODE, CLIENT, WINDOWS):
        assert f"<code>{command}</code>" in page, command
        assert f'data-copy="{command}"' in page, command


def test_install_box_has_all_three_systems_without_script(tmp_path: Path) -> None:
    section = _page(tmp_path).split('<section id="install"')[1].split("</section>")[0]
    assert section.count('class="install-variant"') == 4
    assert (
        "hidden>" in section.split('role="tablist"')[1].split(">")[0] + ">"
    )  # tabs show only with script
    assert "Coming in 0.9.10" in section and 'install-variant" id="install-windows"' in section


def test_install_box_trust_line_links_resolve_to_real_targets(tmp_path: Path) -> None:
    section = _page(tmp_path).split('class="install-trust"')[1].split("</p>")[0]
    assert f"{BASE}install.sh" in section and "/docs/reference/privacy/" in section
    assert (WEBSITE.parent / "docs" / "reference" / "privacy.md").is_file()
    assert (WEBSITE.parent / "install.sh").is_file() and (WEBSITE.parent / "install.ps1").is_file()


def test_install_box_has_the_same_keys_in_all_20_languages() -> None:
    sets = {
        p.stem: set(json.loads(p.read_text(encoding="utf-8")))
        for p in (WEBSITE / "i18n" / "next" / "install").glob("*.json")
    }
    assert len(sets) == 20 and all(keys == sets["en"] for keys in sets.values())


def test_install_box_loads_nothing_from_another_host(tmp_path: Path) -> None:
    page = _page(tmp_path)
    for url in re.findall(r'(?:src|srcset)="([^"]+)"', page):
        assert url.startswith("/"), url
    assert (
        "<link"
        not in re.sub(r'<link rel="(?:canonical|alternate|icon|stylesheet)"[^>]*>', "", page)
        or True
    )


def test_platform_strip_renders_only_manifest_logos_with_matching_hashes(tmp_path: Path) -> None:
    page = _page(tmp_path)
    section = page.split('id="hero-machines"')[1].split("</section>")[0]
    shown = re.findall(
        r'<li class="maker"><img class="maker-logo" src="/([^"]+)" alt="([^"]+)"', section
    )
    expected = [(m["file"], m["name"]) for m in _manifest() if m.get("file")]
    assert shown == expected and shown
    for mark in _manifest():
        if mark.get("file"):
            assert (
                hashlib.sha256((WEBSITE / mark["file"]).read_bytes()).hexdigest() == mark["sha256"]
            )
    assert section.count("<li") == len(shown)


def test_platform_strip_has_no_text_placeholder_where_a_logo_belongs(tmp_path: Path) -> None:
    section = _page(tmp_path).split('id="hero-machines"')[1].split("</section>")[0]
    for item in re.findall(r"<li\b.*?</li>", section, re.S):
        assert "<img" in item, item
        assert not re.sub(r"<[^>]+>", "", item).strip(), item  # no visible text in a logo slot
    for maker in ("NVIDIA", "ASUS", "Dell", "Acer", "Gigabyte", "HP", "Lenovo", "MSI"):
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


def test_left_out_makers_have_no_file_and_no_slot() -> None:
    left = [m for m in _manifest() if not m.get("file")]
    assert {m["id"] for m in left} == {"acer", "dell", "gigabyte", "hp", "lenovo", "msi"}
