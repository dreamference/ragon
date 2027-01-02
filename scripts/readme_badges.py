"""Draw the README's three badges as static SVG files, so it loads no image from another host.

Run at release time with the version being released:

    python3 scripts/readme_badges.py --version 0.9.11.1

Without ``--version`` it uses the newest release notes spec in ``specs/``.
"""

import argparse
import re
from pathlib import Path
from typing import Final

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
OUT: Final[Path] = ROOT / "images" / "readme"
NOTES: Final[re.Pattern[str]] = re.compile(r"DREAMFERENCE_RELEASE_(\d+(?:\.\d+)+)\.md")
LICENCE: Final[str] = "AGPL-3.0-or-later"
PLATFORMS: Final[str] = "DGX Spark | macOS | Windows | Linux"
CHAR_WIDTH: Final[float] = 6.6
PADDING: Final[int] = 8


def newest_release(root: Path = ROOT) -> str:
    """Return the highest version that has a release notes spec (release candidates excluded)."""
    found = [m[1] for p in (root / "specs").iterdir() if (m := NOTES.fullmatch(p.name))]
    return max(found, key=lambda v: tuple(int(part) for part in v.split(".")))


def badge(label: str, value: str, colour: str) -> str:
    """Return one two-part badge as SVG text."""
    left = round(len(label) * CHAR_WIDTH) + 2 * PADDING
    right = round(len(value) * CHAR_WIDTH) + 2 * PADDING
    width = left + right
    name = f"{label}: {value}".replace("|", "/")
    text = (
        '<text x="{x}" y="14" text-anchor="middle" textLength="{length}" '
        'lengthAdjust="spacingAndGlyphs">{words}</text>'
    )
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="20" '
        f'viewBox="0 0 {width} 20" role="img" aria-label="{name}">'
        f'<title>{name}</title><clipPath id="r"><rect width="{width}" height="20" rx="4"/></clipPath>'
        f'<g clip-path="url(#r)"><rect width="{left}" height="20" fill="#27272a"/>'
        f'<rect x="{left}" width="{right}" height="20" fill="{colour}"/></g>'
        '<g fill="#ffffff" font-family="Verdana,DejaVu Sans,sans-serif" font-size="11">'
        + text.format(x=left / 2, length=left - 2 * PADDING, words=label)
        + text.format(x=left + right / 2, length=right - 2 * PADDING, words=value)
        + "</g></svg>\n"
    )


def badges(version: str) -> dict[str, str]:
    """Return the three badge files of a release, by file name."""
    return {
        "badge-release.svg": badge("release", f"v{version}", "#c2410c"),
        "badge-licence.svg": badge("licence", LICENCE, "#52525b"),
        "badge-platforms.svg": badge("platforms", PLATFORMS, "#52525b"),
    }


def main() -> None:
    """Write the badge files."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", help="released version, without the leading v")
    version = parser.parse_args().version or newest_release()
    for name, svg in badges(version).items():
        (OUT / name).write_text(svg, encoding="utf-8")


if __name__ == "__main__":
    main()
