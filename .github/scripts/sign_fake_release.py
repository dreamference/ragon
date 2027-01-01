"""Sign a stand-in release for install.ps1 the way the release job signs a real one.

    python .github/scripts/sign_fake_release.py <assets-dir> <work-dir> [--tamper]

Makes an ephemeral Ed25519 key in <work-dir>, writes <assets-dir>/SHA256SUMS (the folder's other
files, as scripts/promotion_checksums.py lists a release's) and <assets-dir>/SHA256SUMS.sig
(`ssh-keygen -Y sign -n ragon-release`), its digest SHA256SUMS.digest with a signature of its own
(`-n ragon-release-digest`), and writes <work-dir>/install.ps1, a copy of the
repository's install.ps1 whose $ReleaseKeys is the ephemeral public key (the real key's private
half never leaves its owner).
With --tamper SHA256SUMS is changed after it was signed. Used by .github/workflows/windows.yml and
tests/test_sign_fake_release.py.
"""

import hashlib
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))

import promotion_checksums

TAMPER = "--tamper"
ROOT = Path(__file__).resolve().parent.parent.parent
RELEASE_KEYS = re.compile(r"^\$ReleaseKeys = @\(.*\)\s*$", re.MULTILINE)


def sign(assets: Path, work: Path, tamper: bool = False) -> Path:
    """Sign ``assets``; returns the patched install.ps1 in ``work``."""
    work.mkdir(parents=True, exist_ok=True)
    key = work / "release-key"
    if not key.exists():
        subprocess.run(
            [
                "ssh-keygen",
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "ragon-release-ci",
                "-f",
                str(key),
            ],
            check=True,
        )
    for stale in ("SHA256SUMS", "SHA256SUMS.sig", "SHA256SUMS.digest", "SHA256SUMS.digest.sig"):
        (assets / stale).unlink(missing_ok=True)
    sums = promotion_checksums.manifest(assets).decode()
    (assets / "SHA256SUMS").write_bytes(sums.encode())
    digest = hashlib.sha256(sums.encode()).hexdigest()
    (assets / "SHA256SUMS.digest").write_bytes(f"{digest}  SHA256SUMS\n".encode())
    # ssh-keygen writes the .sig next to the file it signs.
    for name, namespace in (
        ("SHA256SUMS", "ragon-release"),
        ("SHA256SUMS.digest", "ragon-release-digest"),
    ):
        subprocess.run(
            [
                *("ssh-keygen", "-q", "-Y", "sign"),
                *("-f", str(key), "-n", namespace, str(assets / name)),
            ],
            check=True,
        )
    if tamper:
        (assets / "SHA256SUMS").write_bytes(
            (sums + "0" * 64 + "  injected-after-signing.zip\n").encode()
        )
    public = key.with_suffix(".pub").read_text().strip()
    script = (ROOT / "install.ps1").read_bytes().decode("utf-8")
    patched, count = RELEASE_KEYS.subn(lambda _m: f"$ReleaseKeys = @('{public}')", script, count=1)
    if count != 1:
        raise SystemExit("install.ps1 has no $ReleaseKeys line to replace")
    target = work / "install.ps1"
    target.write_bytes(patched.encode("utf-8"))
    return target


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if a != TAMPER]
    sign(Path(args[0]), Path(args[1]), TAMPER in sys.argv)
