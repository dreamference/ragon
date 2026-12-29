"""Install the built Linux client with install.sh in a clean container (#1998)."""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Final

ROOT: Final[Path] = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

import fit_embed  # noqa: E402

DEFAULT_TARGET: Final[str] = "aarch64-unknown-linux-gnu"
CHECKSUM_PARTS: Final[int] = 2
RELEASE_KEYS_LINE: Final[re.Pattern[str]] = re.compile(r"^RELEASE_KEYS='[^']*'$", re.MULTILINE)
DOCKERFILE: Final[str] = """FROM ubuntu:24.04
RUN apt-get update -q \\
    && DEBIAN_FRONTEND=noninteractive apt-get install -yq --no-install-recommends openssh-client \\
    && rm -rf /var/lib/apt/lists/* \\
    && useradd -m -s /bin/bash user
"""


def _sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify_dist_checksums(dist: Path, target: str) -> list[str]:
    """Verify `ragon-<target>.sha256sums` against the archives in `dist`."""
    sums_path = dist / f"ragon-{target}.sha256sums"
    if not sums_path.is_file():
        raise RuntimeError(f"Missing target checksum manifest: {sums_path}")
    archives: list[str] = []
    for raw_line in sums_path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line:
            continue
        parts = line.split(None, 1)
        if len(parts) != CHECKSUM_PARTS:
            raise RuntimeError(f"Malformed checksum line in {sums_path}: {raw_line!r}")
        expected, name = parts[0], parts[1].lstrip("*")
        archive = dist / name
        if not archive.is_file():
            raise RuntimeError(f"Archive listed in {sums_path.name} is missing: {archive}")
        actual = _sha256(archive)
        if actual != expected:
            raise RuntimeError(
                f"Archive {name} does not match {sums_path.name}: {actual} != {expected}"
            )
        archives.append(name)
    for required in (f"ragon-{target}.gz", f"codex-code-mode-host-{target}.gz"):
        if required not in archives:
            raise RuntimeError(f"{sums_path.name} does not list required archive {required}")
    return archives


def stage_signed_release(
    *,
    installer: Path,
    dist: Path,
    version: str,
    scratch: Path,
) -> tuple[Path, Path, Path]:
    """Create a signed release folder, a tampered twin, and a key-patched install.sh."""
    clean_version = version.removeprefix("v")
    release_dir = scratch / "release"
    release_dir.mkdir(parents=True)
    for item in sorted(dist.iterdir()):
        if item.is_file():
            shutil.copy2(item, release_dir / item.name)

    fit_out = scratch / "fit"
    fit_embed.build_assets(ROOT / "release" / "fit-table.json", clean_version, fit_out)
    shutil.copy2(fit_out / "fit.sh", release_dir / "fit.sh")
    (release_dir / "VERSION").write_text(f"v{clean_version}\n", encoding="utf-8")

    key = scratch / "release-key"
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
    sums_lines = [
        f"{_sha256(path)}  {path.name}\n"
        for path in sorted(release_dir.iterdir())
        if path.is_file() and path.name not in {"SHA256SUMS", "SHA256SUMS.sig"}
    ]
    sums_text = "".join(sums_lines)
    sums_file = release_dir / "SHA256SUMS"
    sums_file.write_text(sums_text, encoding="utf-8")
    subprocess.run(
        [
            "ssh-keygen",
            "-q",
            "-Y",
            "sign",
            "-f",
            str(key),
            "-n",
            "ragon-release",
            str(sums_file),
        ],
        check=True,
    )

    tampered_dir = scratch / "tampered"
    shutil.copytree(release_dir, tampered_dir)
    (tampered_dir / "SHA256SUMS").write_text(
        sums_text + "0" * 64 + "  injected-after-signing.gz\n",
        encoding="utf-8",
    )

    public_key = key.with_suffix(".pub").read_text(encoding="utf-8").strip()
    source_text = installer.read_text(encoding="utf-8")
    patched_text, count = RELEASE_KEYS_LINE.subn(
        lambda _m: f"RELEASE_KEYS='{public_key}'",
        source_text,
        count=1,
    )
    if count != 1:
        raise RuntimeError(f"{installer} has no RELEASE_KEYS line to patch")
    installer_dir = scratch / "installer"
    installer_dir.mkdir()
    patched_installer = installer_dir / "install.sh"
    patched_installer.write_text(patched_text, encoding="utf-8")
    patched_installer.chmod(0o755)
    return installer_dir, release_dir, tampered_dir


def _container_script(version: str, target: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9_.-]+", target):
        raise RuntimeError(f"Invalid target triple: {target!r}")
    clean_version = version.removeprefix("v")
    display_version = os.environ.get("RAGON_DISPLAY_VERSION") or clean_version
    expected = shlex.quote(f"ragon {display_version}")
    expected_tag = shlex.quote(f"v{clean_version}")
    return (
        "set -euo pipefail\n"
        'bad_home="$(mktemp -d)"\n'
        'if HOME="$bad_home" bash /installer/install.sh --role client --from /tampered >/dev/null 2>&1; then\n'
        '  echo "tampered release folder unexpectedly installed" >&2\n'
        "  exit 1\n"
        "fi\n"
        'test ! -e "$bad_home/.local/bin/ragon"\n'
        'test ! -e "$bad_home/.local/share/dreamference/ragon"\n'
        'rm -rf "$bad_home"\n'
        "test ! -e /home/user/.local/bin/ragon\n"
        "test ! -e /home/user/.local/share/dreamference/ragon\n"
        "HOME=/home/user bash /installer/install.sh --role client --from /release\n"
        "test -L /home/user/.local/bin/ragon\n"
        "test -x /home/user/.local/share/dreamference/ragon/bin/ragon\n"
        'version_out="$(HOME=/home/user PATH="/home/user/.local/bin:$PATH" ragon --version)"\n'
        'printf "%s\\n" "$version_out"\n'
        f'test "$version_out" = {expected}\n'
        "while read -r _ archive; do\n"
        '  archive="${archive#\\*}"\n'
        f'  name="${{archive%-{target}.gz}}"\n'
        '  test -x "/home/user/.local/share/dreamference/ragon/bin/$name"\n'
        f"done < /release/ragon-{target}.sha256sums\n"
        "if HOME=/home/user bash /installer/install.sh --role client --from /tampered >/dev/null 2>&1; then\n"
        '  echo "tampered update unexpectedly succeeded over working install" >&2\n'
        "  exit 1\n"
        "fi\n"
        'still_out="$(HOME=/home/user PATH="/home/user/.local/bin:$PATH" ragon --version)"\n'
        f'test "$still_out" = {expected}\n'
        'prev_home="$(mktemp -d)"\n'
        'prev_dir="$prev_home/.local/share/dreamference/ragon"\n'
        'mkdir -p "$prev_dir/bin" "$prev_home/.local/bin"\n'
        'printf "#!/bin/sh\\necho \\"ragon 0.9.11\\"\\n" > "$prev_dir/bin/ragon"\n'
        'chmod 0755 "$prev_dir/bin/ragon"\n'
        'printf "v0.9.11\\n" > "$prev_dir/VERSION"\n'
        'ln -s "$prev_dir/bin/ragon" "$prev_home/.local/bin/ragon"\n'
        'old_out="$(HOME="$prev_home" PATH="$prev_home/.local/bin:$PATH" ragon --version)"\n'
        'test "$old_out" = "ragon 0.9.11"\n'
        'HOME="$prev_home" bash /installer/install.sh --role client --from /release >/dev/null\n'
        'new_out="$(HOME="$prev_home" PATH="$prev_home/.local/bin:$PATH" ragon --version)"\n'
        f'test "$new_out" = {expected}\n'
        f'test "$(cat "$prev_dir/VERSION")" = {expected_tag}\n'
        'rm -rf "$prev_home"\n'
        "HOME=/home/user bash /installer/install.sh --role client --from /release >/dev/null\n"
        'again_out="$(HOME=/home/user PATH="/home/user/.local/bin:$PATH" ragon --version)"\n'
        f'test "$again_out" = {expected}\n'
    )


def run_check(*, installer: Path, dist: Path, version: str, target: str) -> None:
    """Verify `dist`, build a clean container, and install the client with `install.sh`."""
    if not installer.is_file():
        raise RuntimeError(f"Installer not found: {installer}")
    if not dist.is_dir():
        raise RuntimeError(f"Built dist directory not found: {dist}")
    if not version.strip():
        raise RuntimeError("Release version must not be empty")

    verify_dist_checksums(dist, target)

    with tempfile.TemporaryDirectory(prefix="ragon-client-install-") as directory:
        scratch = Path(directory)
        installer_dir, release_dir, tampered_dir = stage_signed_release(
            installer=installer,
            dist=dist,
            version=version,
            scratch=scratch,
        )
        env = os.environ.copy()
        for name in ("DOCKER_CONTEXT", "DOCKER_HOST", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH"):
            env.pop(name, None)
        env["DOCKER_CONFIG"] = str(scratch / "docker-config")

        context = scratch / "image"
        context.mkdir()
        (context / "Dockerfile").write_text(DOCKERFILE, encoding="utf-8")
        tag_suffix = re.sub(r"[^a-z0-9_.-]", "-", scratch.name.lower()).strip("-")
        image = f"ragon-client-install-fixture:{tag_suffix or 'ci'}"
        platform_arg = "linux/amd64" if target.startswith("x86_64") else "linux/arm64"

        subprocess.run(["docker", "build", "-t", image, str(context)], env=env, check=True)
        try:
            subprocess.run(
                [
                    "docker",
                    "run",
                    "--rm",
                    "--pull=never",
                    "--network",
                    "none",
                    "--platform",
                    platform_arg,
                    "--user",
                    "user",
                    "-v",
                    f"{installer_dir}:/installer:ro",
                    "-v",
                    f"{release_dir}:/release:ro",
                    "-v",
                    f"{tampered_dir}:/tampered:ro",
                    image,
                    "bash",
                    "-euc",
                    _container_script(version, target),
                ],
                env=env,
                check=True,
            )
        finally:
            subprocess.run(["docker", "image", "rm", image], env=env, check=True)


def main(argv: list[str] | None = None) -> int:
    """Parse CLI flags and run the clean-container client install check."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--installer", type=Path, required=True, help="Path to install.sh")
    parser.add_argument("--dist", type=Path, required=True, help="Built release dist directory")
    parser.add_argument("--version", required=True, help="Expected release version")
    parser.add_argument("--target", default=DEFAULT_TARGET, help="Target triple under test")
    args = parser.parse_args(argv)
    run_check(
        installer=args.installer.resolve(),
        dist=args.dist.resolve(),
        version=args.version,
        target=args.target,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
