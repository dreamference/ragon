"""The static style check of the built site, and the builder's gate on it (docs/dev/site-quality.md)."""

from __future__ import annotations

import importlib.util
import subprocess
import sys
from pathlib import Path
from types import ModuleType

import pytest

ROOT = Path(__file__).resolve().parent.parent
WEBSITE = ROOT / "website"


def _load(name: str, path: Path) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


CHECK = _load("site_static_check", WEBSITE / "src" / "site_static_check.py")
BUILDER_MODULE = _load("website_builder", WEBSITE / "src" / "website_builder.py")
BUILDER = BUILDER_MODULE.WebsiteBuilder
PAGE = (
    '<!doctype html><html><head><link rel="stylesheet" href="/site.css"></head>'
    '<body><header id="top" class="top"><a class="nav" href="#main">x</a></header>'
    '<main id="main" class="{extra}"><div id="loose"></div></main></body></html>'
)


def _site(tmp_path: Path, extra: str = "", css: str = ".top{} .nav{} #loose{}") -> Path:
    (tmp_path / "site.css").write_text(css, encoding="utf-8")
    (tmp_path / "index.html").write_text(PAGE.format(extra=extra), encoding="utf-8")
    return tmp_path


def test_the_committed_site_passes() -> None:
    assert CHECK.check_site(WEBSITE) == []


def test_a_class_without_a_rule_fails(tmp_path: Path) -> None:
    problems = CHECK.check_site(_site(tmp_path, extra="lede"))
    assert problems == ["index.html: 1 of 3 classes have no rule in /site.css: lede"]


def test_a_missing_stylesheet_fails(tmp_path: Path) -> None:
    site = _site(tmp_path)
    (site / "site.css").unlink()
    problems = CHECK.check_site(site)
    assert "index.html: linked stylesheet /site.css is not in the build" in problems


def test_an_unreferenced_id_fails_and_a_script_reference_passes(tmp_path: Path) -> None:
    site = _site(tmp_path, css=".top{} .nav{}")
    assert CHECK.check_site(site) == [
        "index.html: 1 ids have no rule, link, label or script use: loose"
    ]
    page = site / "index.html"
    page.write_text(
        page.read_text(encoding="utf-8").replace(
            "</body>", "<script>document.getElementById('loose')</script></body>"
        ),
        encoding="utf-8",
    )
    assert CHECK.check_site(site) == []


def test_imports_and_the_overlay_count_as_rules(tmp_path: Path) -> None:
    site = _site(tmp_path, extra="lede", css='@import "more.css"; .top{} .nav{} #loose{}')
    (site / "more.css").write_text(".lede{}", encoding="utf-8")
    assert CHECK.check_site(site) == []
    assert (
        CHECK.check_page(
            site, site / "index.html", overlay={"/site.css": ".top{}.nav{}#loose{}.lede{}"}
        )
        == []
    )


def test_every_allowed_hook_names_its_reason() -> None:
    for reason in [*CHECK.HOOK_CLASSES.values(), *CHECK.HOOK_IDS.values()]:
        assert len(reason.split()) >= 3


def test_the_command_line_exits_one_on_a_problem(tmp_path: Path) -> None:
    site = _site(tmp_path, extra="lede")
    run = subprocess.run(
        [sys.executable, str(WEBSITE / "src" / "site_static_check.py"), str(site)],
        capture_output=True,
        text=True,
        check=False,
    )
    assert run.returncode == 1
    assert run.stdout.splitlines()[-1] == "1 pages checked, 1 problems"


def _front_page(tmp_path: Path) -> list[tuple[Path, str]]:
    text = '<html><head><link rel="stylesheet" href="/next/next.css"></head><body class="hero lede"></body></html>'
    return [(tmp_path / "en" / "index.html", text)]


def test_the_builder_refuses_an_unstyled_front_page(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(BUILDER_MODULE, "FRONT_DEFAULT", BUILDER_MODULE.FRONT_NEXT)
    with pytest.raises(ValueError, match=r"(?s)cannot be the front page.*lede"):
        BUILDER.check_front_styles(tmp_path, _front_page(tmp_path), ".hero{}", "")
    BUILDER.check_front_styles(tmp_path, _front_page(tmp_path), ".hero{} .lede{}", "")


def test_a_preview_build_only_warns(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(BUILDER_MODULE, "FRONT_DEFAULT", BUILDER_MODULE.FRONT_OLD)
    BUILDER.check_front_styles(tmp_path, _front_page(tmp_path), ".hero{}", "")
    assert "lede" in capsys.readouterr().err


def test_stamp_writes_the_build_file_and_one_meta_tag(tmp_path: Path) -> None:
    (tmp_path / "a").mkdir()
    (tmp_path / "a" / "index.html").write_text(
        "<html><head><title>t</title></head><header></header>", "utf-8"
    )
    assert BUILDER.stamp(tmp_path, "abc123") == [tmp_path / "a" / "index.html"]
    assert BUILDER.stamp(tmp_path, "abc123") == []
    text = (tmp_path / "a" / "index.html").read_text(encoding="utf-8")
    assert text.startswith('<html><head><meta name="build" content="abc123"><title>')
    assert text.count('name="build"') == 1
    assert (tmp_path / "build.txt").read_text(encoding="utf-8") == "abc123\n"
    with pytest.raises(ValueError):
        BUILDER.stamp(tmp_path, 'x"><script>')
