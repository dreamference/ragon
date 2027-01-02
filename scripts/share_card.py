"""Draw images/share-card.png, the 1280x640 picture shown when the repository link is shared.

    python3 scripts/share_card.py          # needs Chrome or Chromium on PATH

The repository's social preview is set by hand in its settings from this file.
"""

import base64
import hashlib
import shutil
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path
from typing import Final

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
OUT: Final[Path] = ROOT / "images" / "share-card.png"
HEADLINE: Final[str] = "Match Anthropic and OpenAI on hardware you own."
HARDWARE: Final[tuple[str, ...]] = ("DGX Spark", "Apple silicon Mac", "AMD Ryzen AI Max")


def page() -> str:
    """Return the card as one self-contained HTML page."""
    logo = base64.b64encode(
        (ROOT / "images" / "ragon-logo-dark-outlined.svg").read_bytes()
    ).decode()
    machines = "".join(f"<span>{name}</span>" for name in HARDWARE)
    return f"""<!doctype html><meta charset="utf-8"><style>
html,body{{margin:0;width:1280px;height:640px;overflow:hidden;background:#0a0a0a;color:#fafafa;
font-family:Inter,"Segoe UI",Helvetica,Arial,sans-serif}}
main{{box-sizing:border-box;height:640px;padding:72px 88px;display:flex;flex-direction:column;
justify-content:space-between;border-top:10px solid #f97316}}
img{{width:360px;align-self:flex-start}}
h1{{margin:0;font-size:68px;line-height:1.12;letter-spacing:-1.5px;max-width:1060px}}
p{{margin:0;display:flex;gap:16px;font-size:28px}}
span{{border:2px solid #3f3f46;border-radius:10px;padding:12px 22px}}
</style><main><img src="data:image/svg+xml;base64,{logo}" alt="Ragon"><h1>{HEADLINE}</h1><p>{machines}</p></main>"""


def stamp() -> bytes:
    """Return the PNG text chunk that records which card a picture was rendered from."""
    body = b"tEXtcard\0" + hashlib.sha256(page().encode()).hexdigest().encode()
    return struct.pack(">I", len(body) - 4) + body + struct.pack(">I", zlib.crc32(body))


def main() -> None:
    """Render the card with a headless browser and stamp it."""
    names = ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser")
    browser = next(filter(None, map(shutil.which, names)), None)
    if browser is None:
        raise SystemExit("share_card: Chrome or Chromium is needed")
    with tempfile.TemporaryDirectory(dir=Path.home()) as folder:
        source = Path(folder) / "card.html"
        source.write_text(page(), encoding="utf-8")
        subprocess.run(
            [
                browser,
                "--headless=new",
                "--disable-gpu",
                "--hide-scrollbars",
                "--force-device-scale-factor=1",
                "--window-size=1280,640",
                f"--screenshot={OUT}",
                source.as_uri(),
            ],
            check=True,
            capture_output=True,
            timeout=120,
        )
    data = OUT.read_bytes()
    # The end chunk is the last 12 bytes of every PNG.
    OUT.write_bytes(data[:-12] + stamp() + data[-12:])


if __name__ == "__main__":
    main()
