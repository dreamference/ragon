"""Law 10.15 (#2111): README.md closely matches the built English front page."""

from __future__ import annotations

import importlib.util
import re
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
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


CHECK = _load("site_readme_check", WEBSITE / "src" / "site_readme_check.py")
BUILDER_MOD = _load("website_builder", WEBSITE / "src" / "website_builder.py")

SAMPLE_FRONT_HTML = "\n".join(
    [
        "<!doctype html>",
        '<html lang="en" dir="ltr">',
        "<head><title>Ragon</title></head>",
        "<body>",
        '<header id="top" class="top"><nav><a href="/docs/">Docs</a><span>999</span></nav></header>',
        '<main id="main">',
        '<section id="hero">',
        '  <a class="pill" href="https://github.com/dreamference/ragon">'
        'GitHub<span class="star-count">41</span></a>',
        '  <a class="release-badge" '
        'href="https://github.com/dreamference/ragon/releases/tag/v0.9.11">v0.9.11</a>',
        "  <h1>Match Anthropic and OpenAI on hardware you own.</h1>",
        '  <p class="lede">Ragon runs AI on your own machine, with no cloud account.</p>',
        '  <p class="hero-hardware">Runs on Windows 11 and Linux.</p>',
        '  <div class="hero-buttons">',
        '    <a class="hero-install-btn" href="/docs/get-started/installation/">Install</a>',
        '    <a class="hero-requirements-btn" href="/docs/get-started/system-requirements/">'
        "Check if your machine can run Ragon</a>",
        "  </div>",
        '  <a class="hero-demo-link" href="#hero-demo">Live demo</a>',
        "</section>",
        '<section id="hero-machines">',
        '  <ul class="machines-logos"><li><img src="/assets/brands/nvidia.svg" alt="NVIDIA"></li></ul>',
        "</section>",
        '<section id="fit" class="fit">',
        '  <div class="fit-cmd"><span>macOS and Linux</span>'
        "<pre><code>curl -fsSL https://example.com/fit.sh | sh</code></pre>"
        '<button type="button" class="copy">Copy</button></div>',
        "  <table><thead><tr><th>Chip</th><th>Reading</th></tr></thead>"
        "<tbody><tr><th>DGX Spark 128 GB</th><td>2190 tok/s</td></tr></tbody></table>",
        "</section>",
        '<section id="benchmarks" class="benchmarks">',
        "  <h2>Measured on our machines</h2>",
        "  <p>Single-stream decode: 89.1 tok/s across 4 streams; 241 / 357 tasks.</p>",
        "</section>",
        '<section id="hero-demo"><div class="demo-window"><h2>Interactive demo 123</h2></div></section>',
        '<section id="features" class="features">',
        "  <h2>From a failing test to a reviewed change in your repository.</h2>",
        '  <article class="feature-card">',
        "    <h3>Fast, with no rate limits and no bill</h3>",
        "    <p>Run 4 agents at once across 10 sessions.</p>",
        '    <div class="demo-window">',
        "      <code>01 · hidden demo step 99</code>",
        '      <p class="live-note"><b>89.1</b> tok/s · 4 concurrent streams</p>',
        "    </div>",
        "  </article>",
        "</section>",
        '<section id="docs-map" class="docs-map">',
        "  <h2>Everything in the docs</h2>",
        '  <div class="docs-map-col"><h3>Start</h3>'
        '<ul><li><a href="/docs/start/">Get started</a></li></ul></div>',
        '  <div class="docs-map-col"><h3>Use</h3>'
        '<ul><li><a href="/docs/use/">Terminal agent</a></li></ul></div>',
        "</section>",
        '<section id="platforms">',
        "  <h2>Install on your platform</h2>",
        '  <ul class="platform-tiles">',
        '    <li class="platform-tile"><h3>NVIDIA DGX Spark node</h3>'
        '<a class="platform-install" href="/docs/get-started/installation/#install-node">'
        "Install</a></li>",
        '    <li class="platform-tile"><h3>Mac client · Mac node</h3>'
        '<a class="platform-install" href="/docs/get-started/installation/#install-macos">'
        "Install</a></li>",
        "  </ul>",
        '  <div class="hardware-list"><h3>Four node platforms</h3><p>64 GB or 128 GB memory.</p></div>',
        "</section>",
        '<section id="proof" class="proof">',
        "  <h2>Your code stays on your desk.</h2>",
        '  <ul class="proof-strip">',
        "    <li><span>0</span><span>phone-home connections</span></li>",
        "    <li><span>262K</span><span>tokens of context</span></li>",
        "    <li><span>$0</span><span>per token</span></li>",
        "  </ul>",
        "</section>",
        '<section id="faq">',
        "  <h2>FAQ</h2>",
        '  <details class="faq-item"><summary>Do I need a DGX Spark?</summary>'
        "<p>64 GB or 128 GB works.</p></details>",
        '  <details class="faq-item"><summary>Does it really cost nothing?</summary>'
        "<p>Open source.</p></details>",
        "</section>",
        '<section id="cta">',
        "  <h2>Your code stays on your desk, and you can check that it does</h2>",
        '  <a class="btn primary" href="/docs/get-started/installation/">Install</a>',
        '  <a class="btn ghost" href="/docs/get-started/installation/">Docs</a>',
        "</section>",
        "</main>",
        '<footer id="footer">',
        '  <a class="footer-logo" href="/">Ragon</a>',
        '  <p class="footer-line">Ragon by Dreamference: private AI that runs on your own hardware.</p>',
        '  <nav class="footer-cols"><h2>Product</h2>'
        '<ul><li><a href="#features">Features 77</a></li></ul></nav>',
        '  <p class="footer-trademark">Open source under the GNU AGPL v3.</p>',
        "</footer>",
        "</body>",
        "</html>",
        "",
    ]
)

SAMPLE_README = "\n".join(
    [
        "A turnkey local AI engine.",
        "",
        '<div align="center">',
        "",
        '<img src="images/ragon-logo-light-outlined.svg" alt="Ragon" width="320">',
        "",
        "[![GitHub stars](https://img.shields.io/github/stars/dreamference/ragon?color=FFB400)]"
        "(https://github.com/dreamference/ragon)",
        "[![Latest release](https://img.shields.io/github/v/release/dreamference/ragon?color=FF6B35)]"
        "(https://github.com/dreamference/ragon/releases/latest)",
        "",
        "# Match Anthropic and OpenAI on hardware you own.",
        "",
        "**Ragon runs AI on your own machine, with no cloud account.**",
        "",
        "Runs on Windows 11 and Linux.",
        "",
        '<a href="https://ragon.dreamference.ai/docs/get-started/installation/">'
        '<img src="images/readme/install.svg" alt="Install" height="40"></a>&nbsp;',
        '<a href="https://ragon.dreamference.ai/docs/get-started/system-requirements/">'
        '<img src="images/readme/check-machine.svg" '
        'alt="Check if your machine can run Ragon" height="40"></a>&nbsp;',
        '<a href="https://ragon.dreamference.ai/#hero-demo">'
        '<img src="images/readme/live-demo.svg" alt="Live demo" height="40"></a>',
        "",
        '<img src="images/readme/plate-nvidia.svg" alt="NVIDIA" height="52">',
        "",
        "**Documentation:** [ragon.dreamference.ai](https://ragon.dreamference.ai/docs/)",
        "",
        "</div>",
        "",
        "macOS and Linux",
        "",
        "```bash",
        "curl -fsSL https://example.com/fit.sh | sh",
        "```",
        "",
        "| Chip | Reading |",
        "|---|---|",
        "| **DGX Spark 128 GB** | 2190 tok/s |",
        "",
        "## Measured on our machines",
        "",
        "Single-stream decode: **89.1 tok/s** across 4 streams; **241 / 357** tasks.",
        "",
        "## From a failing test to a reviewed change in your repository.",
        "",
        "### Fast, with no rate limits and no bill",
        "",
        "Run 4 agents at once across 10 sessions.",
        "",
        "89.1 tok/s · 4 concurrent streams",
        "",
        "## Everything in the docs",
        "",
        "| Start | Use |",
        "|---|---|",
        "| [Get started](https://ragon.dreamference.ai/docs/start/) "
        "| [Terminal agent](https://ragon.dreamference.ai/docs/use/) |",
        "",
        "## Install on your platform",
        "",
        "| NVIDIA DGX Spark node | Mac client · Mac node |",
        "|:---:|:---:|",
        '| <a href="https://ragon.dreamference.ai/docs/get-started/installation/#install-node">'
        '<img src="images/readme/install.svg" alt="Install" height="32"></a> '
        '| <a href="https://ragon.dreamference.ai/docs/get-started/installation/#install-macos">'
        '<img src="images/readme/install.svg" alt="Install" height="32"></a> |',
        "",
        "### Four node platforms",
        "",
        "64 GB or 128 GB memory.",
        "",
        "## Your code stays on your desk.",
        "",
        "| **0** | **262K** | **$0** |",
        "|:---:|:---:|:---:|",
        "| phone-home connections | tokens of context | per token |",
        "",
        "## FAQ",
        "",
        "<details>",
        "<summary><b>Do I need a DGX Spark?</b></summary>",
        "",
        "64 GB or 128 GB works.",
        "",
        "</details>",
        "",
        "<details>",
        "<summary><b>Does it really cost nothing?</b></summary>",
        "",
        "Open source.",
        "",
        "</details>",
        "",
        "## Your code stays on your desk, and you can check that it does",
        "",
        '<a href="https://ragon.dreamference.ai/docs/get-started/installation/">'
        '<img src="images/readme/install.svg" alt="Install" height="40"></a>&nbsp;',
        '<a href="https://ragon.dreamference.ai/docs/get-started/installation/">'
        '<img src="images/readme/docs.svg" alt="Docs" height="40"></a>',
        "",
        "---",
        "",
        "Ragon by Dreamference: private AI that runs on your own hardware.",
        "",
        "Open source under the GNU AGPL v3.",
        "",
        "## Build from source",
        "",
        "```bash",
        "# Step 1 inside a code block is not a Markdown heading",
        "git clone https://github.com/dreamference/ragon.git",
        "```",
        "",
        "## License",
        "",
        "GNU AGPL v3.",
        "",
        "## Contributing and security",
        "",
        "See [CONTRIBUTING.md](CONTRIBUTING.md).",
        "",
    ]
)


def _write_button_svgs(repo: Path) -> None:
    readme_imgs = repo / "images" / "readme"
    readme_imgs.mkdir(parents=True, exist_ok=True)
    buttons = {
        "install.svg": "Install",
        "check-machine.svg": "Check if your machine can run Ragon",
        "live-demo.svg": "Live demo",
        "docs.svg": "Docs",
    }
    for filename, label in buttons.items():
        (readme_imgs / filename).write_text(
            f'<svg xmlns="http://www.w3.org/2000/svg"><text>{label}</text></svg>',
            encoding="utf-8",
        )


def test_the_readme_matches_the_built_english_front_page() -> None:
    assert CHECK.check_repo(ROOT) == []


TIERS_FRONT_HTML = SAMPLE_FRONT_HTML.replace(
    '<section id="cta">',
    '<section id="companies"><h2>Plans for companies</h2><div><h3>Community</h3></div>'
    '<div><h3>Business</h3></div></section>\n<section id="cta">',
)
TIERS_README = SAMPLE_README.replace(
    "## Your code stays on your desk, and you can check",
    "## Plans for companies\n\n| Plan | What you get |\n|---|---|\n| Community | Issues. |\n"
    "| Business | Replies. |\n\n## Your code stays on your desk, and you can check",
)


def test_tier_headings_in_the_first_column_of_a_table_pass(tmp_path: Path) -> None:
    _write_button_svgs(tmp_path)
    assert CHECK.check(TIERS_README, TIERS_FRONT_HTML, repo_root=tmp_path) == []


@pytest.mark.parametrize(
    ("before", "after"),
    [("| Business |", "| Team |"), ("| Community | Issues. |\n", "")],
)
def test_a_changed_or_missing_tier_name_fails(tmp_path: Path, before: str, after: str) -> None:
    _write_button_svgs(tmp_path)
    problems = CHECK.check(
        TIERS_README.replace(before, after, 1), TIERS_FRONT_HTML, repo_root=tmp_path
    )
    assert any(item.startswith("companies: headings differ") for item in problems), problems


@pytest.mark.parametrize(
    ("before", "after", "said"),
    [
        ("| Business | 5,000 USD", "| Business | 6,000 USD", "numbers differ"),
        ("| Enterprise |", "| Company |", "headings differ"),
    ],
)
def test_a_changed_price_or_plan_of_the_companies_offer_fails(
    before: str, after: str, said: str
) -> None:
    front, site_url = CHECK.render_english_front_page(ROOT)
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert readme.count(before) == 1
    problems = CHECK.check(readme.replace(before, after), front, site_url=site_url, repo_root=ROOT)
    assert any(said in problem for problem in problems), problems


def test_a_matching_readme_and_front_page_pass(tmp_path: Path) -> None:
    _write_button_svgs(tmp_path)
    assert CHECK.check(SAMPLE_README, SAMPLE_FRONT_HTML, repo_root=tmp_path) == []


@pytest.mark.parametrize(
    ("before", "after", "expected_section"),
    [
        (
            "# Match Anthropic and OpenAI on hardware you own.",
            "# Run local models on hardware you own.",
            "hero: headings differ",
        ),
        (
            "## Measured on our machines",
            "## Benchmarks on our machines",
            "benchmarks: headings differ",
        ),
        (
            "### Fast, with no rate limits and no bill",
            "### Fast, with no rate limits",
            "features: headings differ",
        ),
        (
            "| Start | Use |",
            "| Begin | Use |",
            "docs-map: column headings differ",
        ),
        (
            "Do I need a DGX Spark?",
            "Do I need an NVIDIA Spark?",
            "faq: FAQ headings differ",
        ),
    ],
)
def test_a_changed_heading_fails(
    tmp_path: Path,
    before: str,
    after: str,
    expected_section: str,
) -> None:
    _write_button_svgs(tmp_path)
    mutated = SAMPLE_README.replace(before, after, 1)
    problems = CHECK.check(mutated, SAMPLE_FRONT_HTML, repo_root=tmp_path)
    assert any(expected_section in item for item in problems), problems


def test_a_changed_section_order_or_missing_section_fails(tmp_path: Path) -> None:
    _write_button_svgs(tmp_path)
    proof_idx = SAMPLE_README.index("## Your code stays on your desk.\n")
    faq_idx = SAMPLE_README.index("## FAQ\n")
    cta_idx = SAMPLE_README.index("## Your code stays on your desk, and you can check")
    swapped = (
        SAMPLE_README[:proof_idx]
        + SAMPLE_README[faq_idx:cta_idx]
        + SAMPLE_README[proof_idx:faq_idx]
        + SAMPLE_README[cta_idx:]
    )
    problems = CHECK.check(swapped, SAMPLE_FRONT_HTML, repo_root=tmp_path)
    assert any("section order differs" in item for item in problems), problems

    dropped = SAMPLE_README[:proof_idx] + SAMPLE_README[faq_idx:]
    dropped_problems = CHECK.check(dropped, SAMPLE_FRONT_HTML, repo_root=tmp_path)
    assert any("section order differs" in item for item in dropped_problems), dropped_problems

    bad_tail = SAMPLE_README.replace(
        "## License\n\nGNU AGPL v3.\n\n## Contributing and security",
        "## Contributing and security\n\nSee docs.\n\n## License",
        1,
    )
    tail_problems = CHECK.check(bad_tail, SAMPLE_FRONT_HTML, repo_root=tmp_path)
    assert any("readme-tail" in item for item in tail_problems), tail_problems


@pytest.mark.parametrize(
    ("before", "after", "expected_section"),
    [
        ("2190 tok/s", "2100 tok/s", "fit: numbers differ"),
        (
            "**89.1 tok/s** across 4 streams",
            "**91.4 tok/s** across 4 streams",
            "benchmarks: numbers differ",
        ),
        ("| **0** | **262K** | **$0** |", "| **0** | **128K** | **$0** |", "proof: numbers differ"),
        ("| **0** | **262K** | **$0** |", "| **0** | **262K** | **$1** |", "proof: numbers differ"),
    ],
)
def test_a_changed_number_fails(
    tmp_path: Path,
    before: str,
    after: str,
    expected_section: str,
) -> None:
    _write_button_svgs(tmp_path)
    mutated = SAMPLE_README.replace(before, after, 1)
    problems = CHECK.check(mutated, SAMPLE_FRONT_HTML, repo_root=tmp_path)
    assert any(expected_section in item for item in problems), problems


@pytest.mark.parametrize(
    ("before", "after", "expected_section"),
    [
        (
            "https://ragon.dreamference.ai/docs/get-started/system-requirements/",
            "https://ragon.dreamference.ai/docs/get-started/installation/",
            "hero: button targets differ",
        ),
        (
            "https://ragon.dreamference.ai/#hero-demo",
            "https://ragon.dreamference.ai/#benchmarks",
            "hero: button targets differ",
        ),
        (
            "https://ragon.dreamference.ai/docs/get-started/installation/#install-macos",
            "https://ragon.dreamference.ai/docs/get-started/installation/#install-linux",
            "platforms: button targets differ",
        ),
        (
            'alt="Docs" height="40"',
            'alt="Documentation" height="40"',
            "cta: button targets differ",
        ),
    ],
)
def test_a_changed_button_target_or_label_fails(
    tmp_path: Path,
    before: str,
    after: str,
    expected_section: str,
) -> None:
    _write_button_svgs(tmp_path)
    mutated = SAMPLE_README.replace(before, after, 1)
    problems = CHECK.check(mutated, SAMPLE_FRONT_HTML, repo_root=tmp_path)
    assert any(expected_section in item for item in problems), problems


COMPARISON_FRONT_HTML = SAMPLE_FRONT_HTML.replace(
    '<section id="faq">',
    '<section id="comparison"><h2>How it compares</h2>'
    "<table><thead><tr><th></th><th>Ragon</th><th>Ollama</th></tr></thead>"
    "<tbody><tr><th>Licence</th><td>per LICENSE</td><td>MIT</td></tr>"
    "<tr><th>Where it runs</th><td>on your machine</td><td>locally or in the cloud</td></tr>"
    '</tbody></table></section>\n<section id="faq">',
)
COMPARISON_README = SAMPLE_README.replace(
    "## FAQ\n",
    "## How it compares\n\n|  | Ragon | Ollama |\n|---|---|---|\n| Licence | per LICENSE | MIT |\n"
    "| Where it runs | on your machine | locally or in the cloud |\n\n## FAQ\n",
)
TWO_LINE_FRONT_HTML = SAMPLE_FRONT_HTML.replace("fit.sh | sh</code>", "fit.sh\nsh fit.sh</code>")
TWO_LINE_README = SAMPLE_README.replace("fit.sh | sh", "fit.sh\nsh fit.sh")


def _run_cli(
    repo: Path,
    readme_text: str,
    front_html: str,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> list[str]:
    """Check ``readme_text`` against ``front_html`` through the CLI and return its problem lines."""
    (repo / "README.md").write_text(readme_text, encoding="utf-8")
    # The CLI wants the builder file to exist; the page itself comes from front_html.
    builder = repo / "website" / "src" / "website_builder.py"
    builder.parent.mkdir(parents=True, exist_ok=True)
    builder.write_text("", encoding="utf-8")
    monkeypatch.setattr(
        CHECK, "render_english_front_page", lambda _repo_root: (front_html, CHECK.SITE_URL)
    )
    exit_code = CHECK.main([str(repo)])
    lines = capsys.readouterr().out.splitlines()
    assert exit_code == 1, lines
    assert lines[-1] == f"{len(lines) - 1} problems", lines
    return lines[:-1]


def test_a_comparison_table_passes(tmp_path: Path) -> None:
    _write_button_svgs(tmp_path)
    assert CHECK.check(COMPARISON_README, COMPARISON_FRONT_HTML, repo_root=tmp_path) == []


def test_a_table_heading_broken_across_lines_passes(tmp_path: Path) -> None:
    _write_button_svgs(tmp_path)
    front_html = COMPARISON_FRONT_HTML.replace(
        "<th>Where it runs</th>", "<th>Where it<br>runs</th>"
    )
    assert CHECK.check(COMPARISON_README, front_html, repo_root=tmp_path) == []


def test_a_code_block_standing_in_for_a_demo_window_passes(tmp_path: Path) -> None:
    _write_button_svgs(tmp_path)
    with_demo = SAMPLE_README.replace(
        "89.1 tok/s · 4 concurrent streams\n",
        '89.1 tok/s · 4 concurrent streams\n\n```console\n$ ragon exec "test parser"\n```\n',
        1,
    )
    assert CHECK.check(with_demo, SAMPLE_FRONT_HTML, repo_root=tmp_path) == []


@pytest.mark.parametrize(
    ("readme", "front_html", "expected"),
    [
        (
            SAMPLE_README.replace("fit.sh | sh", "fit.sh | bash", 1),
            SAMPLE_FRONT_HTML,
            "fit: commands differ: front page has ['curl -fsSL https://example.com/fit.sh | sh'], "
            "README has ['curl -fsSL https://example.com/fit.sh | bash']",
        ),
        (
            SAMPLE_README.replace(
                "## Install on your platform\n",
                "## Install on your platform\n\n```bash\n"
                "curl -fsSL https://example.com/install.sh | sh\n```\n",
                1,
            ),
            SAMPLE_FRONT_HTML,
            "platforms: commands differ: front page has [], "
            "README has ['curl -fsSL https://example.com/install.sh | sh']",
        ),
        (
            SAMPLE_README.replace(
                "```bash\ncurl -fsSL https://example.com/fit.sh | sh\n```\n", "", 1
            ),
            SAMPLE_FRONT_HTML,
            "fit: commands differ: front page has ['curl -fsSL https://example.com/fit.sh | sh'], "
            "README has []",
        ),
        (
            SAMPLE_README,
            SAMPLE_FRONT_HTML.replace("fit.sh | sh</code>", "fit.sh | bash</code>"),
            "fit: commands differ: front page has "
            "['curl -fsSL https://example.com/fit.sh | bash'], "
            "README has ['curl -fsSL https://example.com/fit.sh | sh']",
        ),
        (
            TWO_LINE_README.replace("fit.sh\nsh fit.sh", "fit.sh sh fit.sh", 1),
            TWO_LINE_FRONT_HTML,
            "fit: commands differ: front page has ['curl -fsSL https://example.com/fit.sh\\n"
            "sh fit.sh'], README has ['curl -fsSL https://example.com/fit.sh sh fit.sh']",
        ),
    ],
)
def test_a_changed_added_or_missing_command_fails(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    readme: str,
    front_html: str,
    expected: str,
) -> None:
    _write_button_svgs(tmp_path)
    assert _run_cli(tmp_path, readme, front_html, monkeypatch, capsys) == [expected]


@pytest.mark.parametrize(
    ("readme", "front_html", "expected"),
    [
        (
            COMPARISON_README.replace("| Ollama |", "| Ollama Cloud |", 1),
            COMPARISON_FRONT_HTML,
            "comparison: table headings differ: front page has ['', 'Ragon', 'Ollama', 'Licence', "
            "'Where it runs'], README has ['', 'Ragon', 'Ollama Cloud', 'Licence', "
            "'Where it runs']",
        ),
        (
            COMPARISON_README.replace("| Licence |", "| License |", 1),
            COMPARISON_FRONT_HTML,
            "comparison: table headings differ: front page has ['', 'Ragon', 'Ollama', 'Licence', "
            "'Where it runs'], README has ['', 'Ragon', 'Ollama', 'License', 'Where it runs']",
        ),
        (
            COMPARISON_README,
            COMPARISON_FRONT_HTML.replace("<th>Licence</th>", "<th>License</th>"),
            "comparison: table headings differ: front page has ['', 'Ragon', 'Ollama', 'License', "
            "'Where it runs'], README has ['', 'Ragon', 'Ollama', 'Licence', 'Where it runs']",
        ),
        (
            SAMPLE_README.replace("| Chip | Reading |", "| Chip | Measurement |", 1),
            SAMPLE_FRONT_HTML,
            "fit: table headings differ: front page has ['Chip', 'Reading', 'DGX Spark 128 GB'], "
            "README has ['Chip', 'Measurement', 'DGX Spark 128 GB']",
        ),
    ],
)
def test_a_renamed_table_heading_fails(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    readme: str,
    front_html: str,
    expected: str,
) -> None:
    _write_button_svgs(tmp_path)
    assert _run_cli(tmp_path, readme, front_html, monkeypatch, capsys) == [expected]


def test_a_mismatched_button_svg_text_fails(tmp_path: Path) -> None:
    _write_button_svgs(tmp_path)
    (tmp_path / "images" / "readme" / "docs.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg"><text>Wrong</text></svg>',
        encoding="utf-8",
    )
    problems = CHECK.check(SAMPLE_README, SAMPLE_FRONT_HTML, repo_root=tmp_path)
    assert any("docs.svg text 'Wrong' does not match alt 'Docs'" in item for item in problems)


def test_every_allowlist_entry_is_short_and_explained() -> None:
    assert 1 <= len(CHECK.ALLOWLIST) <= 10
    for key, reason in CHECK.ALLOWLIST.items():
        assert key.strip()
        assert len(reason.split()) >= CHECK.MIN_REASON_WORDS, key


def test_missing_inputs_refuse_cleanly(
    tmp_path: Path,
    capsys: pytest.CaptureFixture[str],
) -> None:
    assert CHECK.check(SAMPLE_README, "<html><body></body></html>") == [
        "front-page: built English front page contains no sections"
    ]
    assert CHECK.check_repo(tmp_path) == [f"README.md is missing at {tmp_path / 'README.md'}"]
    (tmp_path / "README.md").write_text("hi\n", encoding="utf-8")
    assert CHECK.check_repo(tmp_path) == [
        f"website_builder.py is missing at {tmp_path / 'website/src/website_builder.py'}"
    ]
    assert CHECK.main(["a", "b"]) == 2
    assert "usage:" in capsys.readouterr().err
    assert CHECK.main([str(tmp_path)]) == 1
    assert "1 problems" in capsys.readouterr().out


def test_the_site_builders_docs_require_changing_the_readme_in_the_same_landing() -> None:
    builder_doc = BUILDER_MOD.__doc__ or ""
    site_quality_doc = (ROOT / "docs" / "dev" / "site-quality.md").read_text(encoding="utf-8")
    assert "README.md" in builder_doc and "same landing" in builder_doc
    assert "site_readme_check.py" in site_quality_doc and "same landing" in site_quality_doc


@pytest.mark.parametrize(
    ("before", "after"),
    [
        ("ragon-admin night pause\n", "ragon-admin night stop\n"),
        ("\nragon-admin init\n", "\n"),
        ("\nragon-admin init\n", "\nragon-admin init --yes\n"),
    ],
)
def test_a_changed_terminal_agent_command_fails(before: str, after: str) -> None:
    """The front page's terminal panels hold its commands in ``<code>``, not ``<pre>`` (#3013)."""
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert readme.count(before) == 1
    front_html, site_url = CHECK.render_english_front_page(ROOT)

    problems = CHECK.check(
        readme.replace(before, after), front_html, repo_root=ROOT, site_url=site_url
    )

    assert [item for item in problems if item.startswith("surfaces: commands differ")], problems


@pytest.mark.parametrize(
    "removed",
    [
        r'(?s)(<div class="terminal-panel"[^>]*>.*?)<code>.*?</code>',
        r'(?s)<div class="terminal-panel"[^>]*>.*?</div>\s*',
    ],
    ids=["every command", "every panel"],
)
def test_a_front_page_without_its_terminal_commands_fails(removed: str) -> None:
    """A page that lost all its commands must not pass for want of anything to compare (#3013)."""
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    front_html, site_url = CHECK.render_english_front_page(ROOT)
    kept = r"\1" if removed.startswith("(?s)(") else ""
    front_html, count = re.subn(removed, kept, front_html)
    assert count == 4

    problems = CHECK.check(readme, front_html, repo_root=ROOT, site_url=site_url)

    assert [item for item in problems if item.startswith("surfaces: commands differ")], problems
