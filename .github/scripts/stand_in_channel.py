"""A Homebrew formula or Scoop manifest from the release's own generators, for a stand-in release.

    python .github/scripts/stand_in_channel.py {homebrew|scoop} <dist> <base-url> <out-dir>

<dist> is what one platform's packaging wrote: `<name>-<target>.gz` and
`ragon-<target>.sha256sums`. Writes <out-dir>/v0.0.1/ (those assets, to be served at <base-url>)
and <out-dir>/ragon.rb or ragon.json, whose download URLs point at <base-url> instead of GitHub.
The generators want both processors of a system; the one not built here gets all-zero checksums,
which nothing on this machine downloads. Nothing is published (tracker #3071, #3076).
"""

import shutil
import subprocess
import sys
from pathlib import Path

VERSION = "0.0.1"
HOMEBREW = "homebrew"
ROOT = Path(__file__).resolve().parents[2]
PUBLISHED = "https://github.com/dreamference/ragon/releases/download"
OTHER_PROCESSOR = {
    "aarch64-apple-darwin": "x86_64-apple-darwin",
    "x86_64-apple-darwin": "aarch64-apple-darwin",
    "aarch64-pc-windows-msvc": "x86_64-pc-windows-msvc",
    "x86_64-pc-windows-msvc": "aarch64-pc-windows-msvc",
}


def generate(channel: str, sums: Path) -> str:
    """The text the release job would publish for these checksums."""
    if channel == HOMEBREW:
        command = ["bash", str(ROOT / "scripts" / "publish_homebrew.sh"), "--formula", VERSION]
    else:
        command = [sys.executable, str(ROOT / "scripts" / "scoop_manifest.py"), VERSION]
    # The generator's own refusal stays on stderr, so the step's log says what is missing.
    done = subprocess.run([*command, str(sums)], check=True, stdout=subprocess.PIPE, text=True)
    return done.stdout


def stand_in(channel: str, dist: Path, base: str, out: Path) -> Path:
    """Lay out the stand-in release under `out` and return the formula or manifest written."""
    (listed,) = dist.glob("ragon-*.sha256sums")
    target = listed.name.removeprefix("ragon-").removesuffix(".sha256sums")
    other = OTHER_PROCESSOR[target]
    assets = out / f"v{VERSION}"
    assets.mkdir(parents=True, exist_ok=True)
    lines = []
    for line in listed.read_text(encoding="utf-8").splitlines():
        digest, name = line.split()
        shutil.copy(dist / name, assets / name)
        lines += [f"{digest}  {name}", f"{'0' * 64}  {name.replace(target, other)}"]
    sums = out / "SHA256SUMS"
    sums.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    text = generate(channel, sums)
    if PUBLISHED not in text:
        raise SystemExit(f"the {channel} generator no longer downloads from {PUBLISHED}")
    written = out / ("ragon.rb" if channel == HOMEBREW else "ragon.json")
    written.write_text(text.replace(PUBLISHED, base.rstrip("/")), encoding="utf-8", newline="\n")
    return written


if __name__ == "__main__":
    name, dist_dir, base_url, out_dir = sys.argv[1:]
    written_file = stand_in(name, Path(dist_dir), base_url, Path(out_dir))
    sys.stdout.write(f"{written_file}\n")
