"""The top of the README: its badges, its install commands and the share picture."""

import re
import struct
import sys
from pathlib import Path
from typing import Final

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))


README: Final[str] = (ROOT / "README.md").read_text(encoding="utf-8")
IMAGE: Final[re.Pattern[str]] = re.compile(
    r'(?:<img[^>]*?\ssrc|<source[^>]*?\ssrcset)="([^"]+)"|!\[[^\]]*\]\(([^)\s]+)'
)


def test_every_readme_image_is_a_file_of_this_repository() -> None:
    """No badge or picture is fetched from another host."""
    sources = [a or b for a, b in IMAGE.findall(README)]
    assert sources
    assert [s for s in sources if "://" in s or not (ROOT / s).is_file()] == []


def test_the_badges_name_the_newest_release() -> None:
    """The committed badges are the generator's output for the newest release notes."""
    assert (ROOT / "scripts" / "readme_badges.py").is_file()
    import readme_badges

    expected_links = {
        "badge-release.svg": "https://github.com/dreamference/ragon/releases/latest",
        "badge-licence.svg": "LICENSE",
        "badge-platforms.svg": "https://ragon.dreamference.ai/docs/get-started/system-requirements/",
    }
    assert (ROOT / "LICENSE").is_file()
    for name, svg in readme_badges.badges(readme_badges.newest_release()).items():
        assert f'<a href="{expected_links[name]}"><img src="images/readme/{name}"' in README
        assert (ROOT / "images" / "readme" / name).read_text(encoding="utf-8") == svg, (
            f"{name} is stale: run python3 scripts/readme_badges.py"
        )


def test_the_hero_has_a_star_link_and_light_and_dark_logos() -> None:
    """The star request links to the repository and both themes have a local logo."""
    assert "[Star this repository](https://github.com/dreamference/ragon)" in README
    assert re.search(
        r'<picture>\s*<source media="\(prefers-color-scheme: dark\)" '
        r'srcset="images/ragon-logo-dark-outlined\.svg">\s*'
        r'<img src="images/ragon-logo-light-outlined\.svg"',
        README,
    )


def test_the_install_commands_are_the_documented_ones_and_come_first() -> None:
    """Both one-line installers stand above the fit table and are the installation page's own."""
    docs = (ROOT / "docs" / "get-started" / "installation.md").read_text(encoding="utf-8")
    top = README[: README.index("| Chip and memory |")]
    base = "https://github.com/dreamference/ragon/releases/latest/download/"
    for command in (f"curl -fsSL {base}install.sh | bash", f"irm {base}install.ps1 | iex"):
        assert command + "\n" in docs
        assert command + "\n" in top
        assert top.index(command) < top.index(f"{base}fit.")


def test_the_share_picture_has_the_size_and_the_words() -> None:
    """The picture is 1280x640, under the 1 MB upload limit, and names the three machines."""
    assert (ROOT / "images" / "share-card.png").is_file()
    import share_card

    data = share_card.OUT.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    assert struct.unpack(">II", data[16:24]) == (1280, 640)
    assert len(data) < 1_000_000
    assert share_card.stamp() in data, "share-card.png is stale: run python3 scripts/share_card.py"
    html = share_card.page()
    assert share_card.HEADLINE in html and share_card.HEADLINE.rstrip(".") in README
    assert all(f"<span>{name}</span>" in html for name in share_card.HARDWARE)
