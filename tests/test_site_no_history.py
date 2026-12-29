"""Rules 18 and 19 on the product site: no update framing ('New in <version>') and no version history."""

from __future__ import annotations

import html
import json
import re
from html.parser import HTMLParser
from pathlib import Path
from typing import Final

import pytest

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
WEBSITE: Final[Path] = ROOT / "website"
LANGUAGES: Final[tuple[str, ...]] = tuple(
    entry["code"]
    for entry in json.loads((WEBSITE / "src" / "languages.json").read_text(encoding="utf-8"))
)

# Allowed exception for a '0.9.x' version string on a live built page:
# 1. The hero release badge (<a class="release-badge" href=".../releases/tag/vX.Y.Z">vX.Y.Z</a>)
#    populated from website/src/release.txt and checked by tests/test_site_release_badge.py.
# (The footer's release link uses 'Latest release' -> /releases/latest, and install/fit commands
# use /releases/latest/download/..., so neither carries a '0.9.' string.)
RELEASE_BADGE_RE: Final[re.Pattern[str]] = re.compile(
    r'<a class="release-badge" href="https://github\.com/dreamference/ragon/releases/tag/'
    r'v\d+\.\d+\.\d+(?:\.\d+)?">v\d+\.\d+\.\d+(?:\.\d+)?</a>'
)

# Version-novelty ('New in <version>', 'comes in <version>') and historic-perspective patterns
# across all 20 site languages (Rules 18 and 19 of RULES-site.md).
NOVELTY_AND_HISTORY_PATTERNS: Final[tuple[tuple[str, re.Pattern[str]], ...]] = (
    (
        "en-novelty-or-history",
        re.compile(
            r"\b(?:new in|comes in|coming in|since|node in|release)\s+v?\d+\.\d+"
            r"|\bfrom\s+v?\d+\.\d+\.\d+"
            r"|\b(?:formerly|previously)\b"
            r"|\bwas released in\b",
            re.IGNORECASE,
        ),
    ),
    (
        "zh-novelty-or-history",
        re.compile(r"\d+\.\d+(?:\.\d+)*\s*(?:新增|版)|(?:将于|将在|自)\s*\d+\.\d+"),
    ),
    (
        "hi-novelty-or-history",
        re.compile(r"\d+\.\d+(?:\.\d+)*\s*में\s*(?:नया|आएगा)|रिलीज़\s*\d+\.\d+"),
    ),
    (
        "es-novelty-or-history",
        re.compile(
            r"\b(?:novedad en|nuevo en|llega en|versión)\s*\d+\.\d+|\bdesde\s+\d+\.\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "ar-novelty-or-history",
        re.compile(r"(?:جديد|جديدة|قادم)\s+في\s*\d+\.\d+|الإصدار\s*\d+\.\d+"),
    ),
    (
        "fr-novelty-or-history",
        re.compile(
            r"\b(?:nouveau(?:x)? dans|prévue? dans|arrive dans|version)\s*\d+\.\d+"
            r"|\b(?:depuis|à partir de)\s+\d+\.\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "bn-novelty-or-history",
        re.compile(r"\d+\.\d+(?:\.\d+)*-এ\s*নতুন|আস(?:ছে|বে)\s*\d+\.\d+|রিলিজ\s*\d+\.\d+"),
    ),
    (
        "pt-novelty-or-history",
        re.compile(
            r"\b(?:nov[oa]s? n[ao]|chega n[ao]|versão)\s*\d+\.\d+"
            r"|\b(?:desde a|a partir da)\s+\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "id-novelty-or-history",
        re.compile(
            r"\b(?:baru di|hadir di|sejak|rilis)\s*\d+\.\d+|\bmulai\s+\d+\.\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "ur-novelty-or-history",
        re.compile(r"\d+\.\d+(?:\.\d+)*\s*میں\s*(?:نیا|نئے|آئے گا)|ریلیز\s*\d+\.\d+"),
    ),
    (
        "ru-novelty-or-history",
        re.compile(
            "\\b(?:новое в|добавлены? в|появится в|начиная \u0441|релиз)\\s*\\d+\\.\\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "de-novelty-or-history",
        re.compile(
            r"\b(?:neu in|folgt in|seit|release)\s*\d+\.\d+|\bab\s+\d+\.\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "ja-novelty-or-history",
        re.compile(
            r"\d+\.\d+(?:\.\d+)*\s*(?:の新機能|で新たに対応|で対応予定)|リリース\s*\d+\.\d+"
        ),
    ),
    (
        "pcm-novelty-or-history",
        re.compile(r"\b(?:new (?:for|wey dey)|dey come for)\s*\d+\.\d+", re.IGNORECASE),
    ),
    (
        "mr-novelty-or-history",
        re.compile(r"\d+\.\d+(?:\.\d+)*\s*मध्ये\s*(?:नवीन|येईल)|रिलीझ\s*\d+\.\d+"),
    ),
    (
        "vi-novelty-or-history",
        re.compile(r"\b(?:(?:điểm )?mới trong|sẽ có ở|bản)\s*\d+\.\d+", re.IGNORECASE),
    ),
    (
        "te-novelty-or-history",
        re.compile(r"\d+\.\d+(?:\.\d+)*లో\s*(?:కొత్త(?:ది|వి)|వస్తుంది)|రిలీజ్\s*\d+\.\d+"),
    ),
    (
        "sw-novelty-or-history",
        re.compile(
            r"\b(?:mpya katika|(?:una|zina)kuja katika|toleo)\s*\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "ha-novelty-or-history",
        re.compile(
            r"\b(?:sabo(?:n|bbi ne)? a|za[it] zo a|fitowa)\s*\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
    (
        "tr-novelty-or-history",
        re.compile(
            r"\d+\.\d+(?:\.\d+)*'(?:da|de)\s*(?:yeni|gelir)|\bsürüm\s*\d+\.\d+",
            re.IGNORECASE,
        ),
    ),
)

VERSION_0_9_RE: Final[re.Pattern[str]] = re.compile(r"\bv?0\.9\.\d+(?:\.\d+|\.x)?\b")

EXPECTED_BENCHMARK_METHOD_LINKS: Final[tuple[str, ...]] = (
    "/docs/reference/benchmarks/",
    "/docs/reference/swe-bench-history/",
    "/docs/nodes/amd-linux/",
    "https://github.com/dreamference/ragon/blob/main/release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md",
    "https://github.com/dreamference/ragon/blob/main/release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md",
    "https://github.com/dreamference/ragon/blob/main/release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md",
    "https://github.com/dreamference/ragon/blob/main/release/fit-measurements/2026-11-30-apple-m5-max-128.md",
    "https://github.com/dreamference/ragon/blob/main/release/fit-measurements/2026-11-30-apple-m5-max-128.md",
    "https://github.com/dreamference/ragon/blob/main/specs/DREAMFERENCE_RELEASE_0.9.7.md",
)

EXPECTED_BENCHMARK_FIGURES: Final[tuple[str, ...]] = (
    "89.1",
    "54.6",
    "44.1",
    "241 / 357",
    "2026-11-17",
    "232",
    "248",
    "45.8",
    "450",
    "1.95",
    "24.1",
    "41.9",
    "37.9",
    "58.4",
    "507",
    "5.63",
    "24.74",
    "103.1",
    "63.9",
    "934",
    "0.691",
    "28 / 39",
    "1.6",
    "2.0",
)


class _VisibleCopyParser(HTMLParser):
    """Extract visible text plus meta description/title attributes from a built HTML page."""

    def __init__(self) -> None:
        super().__init__()
        self._skip_depth = 0
        self.chunks: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag in {"script", "style"}:
            self._skip_depth += 1
            return
        attr_map = dict(attrs)
        if tag == "meta" and attr_map.get("name") in {"description", "og:description"}:
            content = attr_map.get("content")
            if content:
                self.chunks.append(content)
        if tag == "meta" and attr_map.get("property") in {"og:description", "og:title"}:
            content = attr_map.get("content")
            if content:
                self.chunks.append(content)
        for attr_name in ("aria-label", "alt", "title"):
            val = attr_map.get(attr_name)
            if val:
                self.chunks.append(val)

    def handle_endtag(self, tag: str) -> None:
        if tag in {"script", "style"} and self._skip_depth > 0:
            self._skip_depth -= 1

    def handle_data(self, data: str) -> None:
        if self._skip_depth == 0 and data.strip():
            self.chunks.append(data)


# The owner ruled one version on the site: paid support starts with a named release (#2261).
SUPPORT_FROM_KEY: Final[str] = "companies.available"
SUPPORT_FROM_RE: Final[re.Pattern[str]] = re.compile(r'<p class="companies-when">[^<]*</p>')
# The Business card names the release long-term support starts with (#2272); only that number is let by.
LTS_KEY: Final[str] = "companies.business_text"
LTS_RE: Final[re.Pattern[str]] = re.compile(r"<p data-lts>[^<]*</p>")
LTS_RELEASE: Final[str] = "1.0"


def _extract_page_copy_without_release_badge(page_html: str) -> str:
    stripped = SUPPORT_FROM_RE.sub("", RELEASE_BADGE_RE.sub("", page_html, count=1))
    stripped = LTS_RE.sub(lambda found: found.group(0).replace(LTS_RELEASE, ""), stripped)
    parser = _VisibleCopyParser()
    parser.feed(stripped)
    return "\n".join(parser.chunks)


def _find_violations(text: str) -> list[str]:
    hits: list[str] = []
    for label, pattern in NOVELTY_AND_HISTORY_PATTERNS:
        match = pattern.search(text)
        if match:
            hits.append(f"{label}: {match.group(0)!r}")
    ver = VERSION_0_9_RE.search(text)
    if ver:
        hits.append(f"0.9.x: {ver.group(0)!r}")
    return hits


def _live_built_pages() -> list[Path]:
    pages = [WEBSITE / "index.html"]
    for code in LANGUAGES:
        pages.append(WEBSITE / code / "index.html")
        pages.append(WEBSITE / code / "privacy" / "index.html")
    return pages


def test_no_novelty_or_history_remarks_in_any_i18n_file() -> None:
    assert len(LANGUAGES) == 20
    json_files = sorted([*WEBSITE.glob("i18n/*.json"), *WEBSITE.glob("i18n/next/*/*.json")])
    assert json_files
    problems: list[str] = []
    for path in json_files:
        data = json.loads(path.read_text(encoding="utf-8"))
        rel = path.relative_to(ROOT).as_posix()
        for key, value in data.items():
            if key in (SUPPORT_FROM_KEY, "companies.page_replies_other"):
                continue
            if key == LTS_KEY:
                value = value.replace(LTS_RELEASE, "")
            plain = html.unescape(re.sub(r"<[^>]+>", " ", value))
            for hit in _find_violations(plain):
                problems.append(f"{rel}:{key} -> {hit}")
    assert not problems, "\n".join(problems[:40])


def test_no_0_9_version_or_novelty_remarks_on_any_live_built_page() -> None:
    pages = _live_built_pages()
    assert len(pages) == 41
    problems: list[str] = []
    for page in pages:
        raw = page.read_text(encoding="utf-8")
        if page.parent.name != "privacy":
            # Front pages carry exactly one release-badge in #hero (the sole allowed exception).
            assert len(RELEASE_BADGE_RE.findall(raw)) == 1, page.as_posix()
        copy_text = _extract_page_copy_without_release_badge(raw)
        rel = page.relative_to(ROOT).as_posix()
        for hit in _find_violations(copy_text):
            problems.append(f"{rel} -> {hit}")
    assert not problems, "\n".join(problems[:40])


def test_platform_and_machine_labels_are_plain_supported_names() -> None:
    bench_en = json.loads(
        (WEBSITE / "i18n" / "next" / "benchmarks" / "en.json").read_text(encoding="utf-8")
    )
    assert bench_en["benchmarks.machine.spark"] == "DGX Spark"
    assert bench_en["benchmarks.row.linux_amd"] == "Linux on AMD Ryzen AI Max (Strix Halo)"
    assert bench_en["benchmarks.row.windows"] == "Windows 11 on AMD Ryzen AI Max (Strix Halo)"
    assert bench_en["benchmarks.row.mac"] == "Apple silicon Mac (M5 Max and M5 Pro)"
    assert bench_en["benchmarks.spark.four"] == "4 streams"

    plat_en = json.loads(
        (WEBSITE / "i18n" / "next" / "platforms" / "en.json").read_text(encoding="utf-8")
    )
    assert plat_en["platforms.type1"] == (
        "Apple silicon Mac (M2 or later with 48 GB or more; by hand on M5 from 32 GB; "
        "full speed on M5; M2, M3 and M4 untested; macOS 27.2+)"
    )
    assert plat_en["platforms.type2"] == (
        "Windows 11 on AMD Ryzen AI Max (Strix Halo, 64 GB or 128 GB)"
    )
    assert plat_en["platforms.type3"] == (
        "Linux on AMD Ryzen AI Max (Strix Halo, 64 GB or 128 GB, Ubuntu 24.04)"
    )

    for code in LANGUAGES:
        bench = json.loads(
            (WEBSITE / "i18n" / "next" / "benchmarks" / f"{code}.json").read_text(encoding="utf-8")
        )
        for row_key in (
            "benchmarks.machine.spark",
            "benchmarks.row.linux_amd",
            "benchmarks.row.windows",
            "benchmarks.row.mac",
            "benchmarks.spark.four",
        ):
            assert "·" not in bench[row_key], f"{code}:{row_key}={bench[row_key]!r}"
            assert not re.search(r"0\.9\.", bench[row_key]), f"{code}:{row_key}"


def test_benchmark_figures_dates_and_method_links_stay_intact_across_all_languages() -> None:
    for code in LANGUAGES:
        page = (WEBSITE / code / "index.html").read_text(encoding="utf-8")
        match = re.search(r'<section id="benchmarks"[^>]*>(.*?)</section>', page, re.DOTALL)
        assert match is not None, f"{code}: missing #benchmarks section"
        section = match.group(1)
        links = re.findall(r'<a href="([^"]+)">[^<]+</a>', section)
        assert tuple(links) == EXPECTED_BENCHMARK_METHOD_LINKS, (code, links)
        for figure in EXPECTED_BENCHMARK_FIGURES:
            assert figure in section, f"{code}: missing benchmark figure/date {figure!r}"
        # Both SGLang comparisons survive in every language: the 44.1 tok/s bar and the
        # 4-stream first-token / warm-turns caveat footnote dated 2026-11-17.
        assert section.count("SGLang") >= 2, f"{code}: SGLang comparison dropped from #benchmarks"
        bench_i18n = json.loads(
            (WEBSITE / "i18n" / "next" / "benchmarks" / f"{code}.json").read_text(encoding="utf-8")
        )
        more_note = bench_i18n["benchmarks.more.note"]
        for required_token in ("--auto-prefix", "DGX Spark", "SGLang", "4", "2026-11-17"):
            assert required_token in more_note, (
                f"{code}: benchmarks.more.note missing {required_token!r}: {more_note!r}"
            )
        # Fit table source dates stay present in #fit.
        fit_match = re.search(r'<section id="fit"[^>]*>(.*?)</section>', page, re.DOTALL)
        assert fit_match is not None, f"{code}: missing #fit section"
        fit_section = fit_match.group(1)
        for fit_date in ("2026-11-21", "2026-11-23", "2026-11-30", "2026-12-04"):
            assert fit_date in fit_section, f"{code}: missing fit source date {fit_date!r}"


@pytest.mark.parametrize(
    "sample",
    [
        "New in 0.9.10: paged KV holds up to 10 sessions.",
        "New in 1.0.0: faster startup.",
        "No image input in 0.9.10 (comes in 0.9.11).",
        "Single-stream warm decode: 54.6 vs 44.1 tok/s (release 0.9.7, 2026-11-17).",
        "4 streams (0.9.10)",
        "Apple silicon Mac (M5 Max and M5 Pro) · node in 0.9.10.1",
        "Supported since 0.9.10.",
        "Formerly called Ask.",
        "Previously 44.1 tok/s.",
        "1.0.0 新增\uff1a分页 KV。",
        "Neu in 1.0.0: volle Unterstützung.",
        "Novedad en 1.0.0: soporte completo.",
        "Nouveau dans 1.0.0 : prise en charge.",
        "جديد في 1.0.0: دعم كامل.",
        "1.0.0 の新機能\uff1a完全サポート。",
        "Новое в 1.0.0: полная поддержка.",
        "1.0.0 में नया: पूर्ण समर्थन।",
        "1.0.0'da yeni: tam destek.",
    ],
)
def test_detector_catches_planted_novelty_and_history_remarks(sample: str) -> None:
    assert _find_violations(sample), f"expected violation for {sample!r}"


# How each language said that a result is "in final testing" (#1609): the site states what is
# measured, and what is not measured yet it calls "not published yet".
FINAL_TESTING: Final[dict[str, str]] = {
    "ar": "الاختبار النهائي",
    "bn": "চূড়ান্ত (?:পরীক্ষায়|ধাপে)",
    "de": "Abschlusstest",
    "en": "final testing",
    "es": "pruebas finales",
    "fr": "test final",
    "ha": "gwajin ƙarshe|matakin ƙarshe",
    "hi": "अंतिम (?:परीक्षण|चरण)|मापन परीक्षण में",
    "id": "pengujian akhir",
    "ja": "最終テスト",
    "mr": "अंतिम (?:चाचणी|टप्प्यात)|मोजमाप चाचणीत",
    "pcm": "final testing",
    "pt": "testes? fina(?:l|is)",
    "ru": "финальном тестировании|на тестировании",
    "sw": "majaribio ya mwisho|hatua ya mwisho|majaribioni",
    "te": "తుది (?:పరీక్షలో|దశలో)|కొలత పరీక్షలో",
    "tr": "son test aşamasında|son aşamada|test aşamasında",  # noqa: RUF001
    "ur": "حتمی (?:جانچ|مرحلے)|پیمائش جانچ میں",
    "vi": "thử nghiệm cuối|giai đoạn (?:thử nghiệm )?cuối|đang thử nghiệm",
    "zh": "最终测试",
}


@pytest.mark.parametrize("code", LANGUAGES)
def test_no_result_is_called_in_final_testing(code: str) -> None:
    """Neither the texts of the new page nor the built page say it, in any language (#1609)."""
    wording = re.compile(FINAL_TESTING[code], re.IGNORECASE)
    found = [
        f"{path.parent.name} {key}: {text}"
        for path in sorted((WEBSITE / "i18n" / "next").glob(f"*/{code}.json"))
        for key, text in json.loads(path.read_text(encoding="utf-8")).items()
        if isinstance(text, str) and wording.search(text)
    ]
    page = html.unescape((WEBSITE / code / "index.html").read_text(encoding="utf-8"))
    found += [f"built page: {match.group()}" for match in wording.finditer(page)]
    assert not found, "\n".join(found)


def test_every_text_on_which_macs_can_be_a_node_says_what_the_installer_accepts() -> None:
    """The front page named M5 Max and M5 Pro only; install.sh takes more Macs (tracker #3361).

    Each text gives the entry tier (the older chip and later, with its memory floor) and, apart
    from it, the smaller M5 that is installed by hand: the floor is not one for every chip.
    """
    install = (ROOT / "install.sh").read_text(encoding="utf-8")
    limits = dict(
        re.findall(
            r"^(MAC_(?:FULL_SPEED_CHIP|MIN_CHIP|SLOWER_MIN_GB|BY_HAND_MIN_GB|TIGHT_GB))=(\d+)",
            install,
            re.M,
        )
    )
    assert limits["MAC_TIGHT_GB"] == limits["MAC_SLOWER_MIN_GB"]
    oldest = f"M{limits['MAC_MIN_CHIP']}"
    full_speed = f"M{limits['MAC_FULL_SPEED_CHIP']}"
    entry = f"{limits['MAC_SLOWER_MIN_GB']} GB"
    by_hand = f"{limits['MAC_BY_HAND_MIN_GB']} GB"
    texts = {}
    for folder, key in (("platforms", "platforms.type1"), ("faq", "faq.a1")):
        for path in sorted((WEBSITE / "i18n" / "next" / folder).glob("*.json")):
            texts[f"{folder}/{path.name}"] = json.loads(path.read_text(encoding="utf-8"))[key]
    assert len(texts) == 40
    for page in ("docs/index.md", "docs/get-started/installation.md", "README.md"):
        texts[page] = " ".join((ROOT / page).read_text(encoding="utf-8").split())

    for name, text in texts.items():
        found = [
            part
            for part in re.findall(r"[(\uff08]([^()\uff08\uff09]*)[)\uff09]", text)
            if oldest in part
        ]
        assert found, name
        for part in found:
            clauses = re.split(r"[;\u061b\uff1b\u3001]", part)
            tier = [clause for clause in clauses if entry in clause]
            manual = [clause for clause in clauses if by_hand in clause]
            assert len(tier) == 1 and oldest in tier[0], (name, part)
            assert len(manual) == 1 and full_speed in manual[0], (name, part)
            assert oldest not in manual[0] and entry not in manual[0], (name, part)
            assert any(full_speed in clause for clause in clauses if clause not in manual), (
                name,
                part,
            )


# "Untested" in the clause on M2, M3 and M4, and the ways each language called those Macs supported.
UNTESTED_AND_SUPPORTED = {
    "ar": ("غير مختبَرة", "تُدعم|مدعوم"),
    "bn": ("অপরীক্ষিত", "সমর্থিত"),
    "de": ("ungetestet", "unterstützt"),
    "en": ("untested", "supported"),
    "es": ("no probados", "soporte|compatibles"),
    "fr": ("non testées", "pris en charge|prises en charge"),
    "ha": ("ba a gwada su ba", "tallafi"),
    "hi": ("जाँच नहीं हुई", "समर्थित"),
    "id": ("belum diuji", "didukung"),
    "ja": ("未検証", "サポート"),
    "mr": ("चाचणी झालेली नाही", "समर्थित"),
    "pcm": ("we never test", "supported"),
    "pt": ("não testados", "suporte|suportad"),
    "ru": ("не проверены", "поддерж"),
    "sw": ("hazijajaribiwa", "zinaungwa mkono"),
    "te": ("పరీక్షించలేదు", "మద్దతు"),
    "tr": ("test edilmedi", "desteklen"),
    "ur": ("غیر آزمودہ", "سپورٹ"),
    "vi": ("chưa được kiểm thử", "hỗ trợ"),
    "zh": ("未经测试", "支持"),
}


@pytest.mark.parametrize("code", LANGUAGES)
def test_the_site_calls_m3_and_m4_untested_and_never_supported(code: str) -> None:
    """The texts and the built page admitted M2, M3 and M4 with no word on it (tracker #5073)."""
    untested, supported = UNTESTED_AND_SUPPORTED[code]
    page = html.unescape((WEBSITE / code / "index.html").read_text(encoding="utf-8"))
    for folder, key in (("platforms", "platforms.type1"), ("faq", "faq.a1")):
        path = WEBSITE / "i18n" / "next" / folder / f"{code}.json"
        text = json.loads(path.read_text(encoding="utf-8"))[key]
        clauses = re.split(r"[;\u061b\uff1b\u3001]" if code == "ja" else r"[;\u061b\uff1b]", text)
        labelled = [
            one
            for one in clauses
            if all(chip in one for chip in ("M2", "M3", "M4")) and untested in one
        ]
        assert len(labelled) == 1, f"{folder}: {text}"
        assert not re.search(supported, text), f"{folder}: {text}"
        assert text in page, f"{folder}: the built page is older than its text"


def test_the_guides_and_the_readme_never_admit_an_m3_without_calling_it_untested() -> None:
    """Five texts gave M2, M3 and M4 Macs as nodes with no word on it, one as supported (#5073)."""
    docs = ROOT / "docs"
    pages = [ROOT / "README.md", docs / "index.md"]
    pages += sorted((docs / "get-started").glob("*.md")) + sorted((docs / "nodes").glob("*.md"))
    admitting = [
        (page.relative_to(ROOT).as_posix(), line)
        for page in pages
        for line in page.read_text(encoding="utf-8").splitlines()
        if re.search(r"\bM[23]\b", line) and "48 GB" in line
    ]
    named = {name for name, _ in admitting}
    assert {"README.md", "docs/index.md", "docs/get-started/will-it-run.md"} <= named
    assert "docs/get-started/installation.md" in named
    bare = [f"{name}: {line[:160]}" for name, line in admitting if "untested" not in line]
    assert not bare, "\n".join(bare)
    readme = [line for name, line in admitting if name == "README.md"]
    assert not any("supported" in line for line in readme)


def test_the_installer_guides_give_the_macs_and_memory_the_installer_takes() -> None:
    """The developer guide asked for an M5 and the install page for an M5 Max or Pro (#3361)."""
    guide = (ROOT / "docs/dev/install-modes.md").read_text(encoding="utf-8")
    guide = guide[guide.index("## The Mac node") :].split("\n## ")[0]
    assert "an Apple M2 or later chip (an M1 is refused" in guide
    assert "M2, M3 and M4 need at least 48 GB" in guide
    assert "from 32 GB to below 48 GB" in guide
    assert "an Apple M5 or later (" not in guide and "less refused" not in guide
    page = (ROOT / "docs/get-started/installation.md").read_text(encoding="utf-8")
    node = next(
        line for line in page.splitlines() if line.startswith("- **Apple silicon Mac node**")
    )
    assert "**Apple M2 or later** chip" in node and "**48 GB or more" in node
    assert "M5 Max or M5 Pro** chip" not in node


def test_the_desktop_caption_stages_hunks_and_files_as_the_review_pane_does() -> None:
    """It said lines are staged and reverted; the pane does that by hunk or file (tracker #2744)."""
    pane = (ROOT / "desktop/ui/src/ReviewPane.tsx").read_text(encoding="utf-8")
    assert all(label in pane for label in ("Stage hunk", "Revert hunk", "Comment on this line"))
    assert "Stage line" not in pane and "Revert line" not in pane
    file_words = {
        "ar": "ملف", "bn": "ফাইল", "de": "Datei", "en": "files", "es": "archivo", "fr": "fichier",
        "ha": "fayil", "hi": "फ़ाइल", "id": "berkas", "ja": "ファイル", "mr": "फाइल", "pcm": "files",
        "pt": "arquivo", "ru": "файл", "sw": "faili", "te": "ఫైళ్ల", "tr": "dosya", "ur": "فائل",
        "vi": "tệp", "zh": "文件",
    }  # fmt: skip
    folder = WEBSITE / "i18n" / "next" / "desktop-app"
    assert {path.stem for path in folder.glob("*.json")} == set(file_words)
    for code, word in file_words.items():
        body = json.loads((folder / f"{code}.json").read_text(encoding="utf-8"))["desktop-app.body"]
        assert word in body, (code, body)
        if code == "en":
            assert "comment on lines and stage or revert hunks or files" in body
            assert body in (ROOT / "README.md").read_text(encoding="utf-8")
