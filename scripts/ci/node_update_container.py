"""Run the Linux release's Docker update pair with an ephemeral release-signing key."""

import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Final

from dreamference.runner.codex_branded_builder import (
    BRANDED_EXECUTABLE_NAME,
    BUILD_CACHE_DIR,
    CARGO_BIN_NAME,
    RELEASE_PROFILE_OVERRIDES,
    CodexBrandedBuilder,
)

PREVIOUS_VERSION: Final = "0.9.10.1"
EXPECTED_CASES: Final = 2
PREVIOUS_WHEEL_SHA256: Final = "b03117b4018e150d558b14aaa7c4cc56abf0de5aeb9de31b6836cd816812cd21"
ROOT: Final = Path(__file__).resolve().parents[2]


def prior_launcher_version(candidate: str) -> str:
    """The version the node's old launcher is built as: `ragon update` must see `candidate` as newer.

    A dry run numbers its build from setup.py (0.9.0-dev.84), below the previous release, and the
    updater rightly refuses to go back. Its old launcher is build 0 of the same numbering.
    """
    base, dev, _ = candidate.partition("-dev.")
    return f"{base}-dev.0" if dev else PREVIOUS_VERSION


def build_updaters(scratch: Path, key: Path, version: str) -> tuple[Path, Path]:
    """Build matching launchers of the older `version` in the disposable Codex export."""
    cache = Path(BUILD_CACHE_DIR)
    export = cache / "src"
    launcher = export / "codex-rs" / "ragon"
    trust = launcher / "release-signing.pub"
    update = launcher / "src" / "update.rs"
    original_trust, original_update = trust.read_bytes(), update.read_bytes()
    signature = b"fn run_night_migration(admin: &Path) -> anyhow::Result<()> {"
    head, separator, body = original_update.partition(signature)
    _, end, tail = body.partition(b"\n}\n")
    if not separator or not end or original_update.count(signature) != 1:
        raise RuntimeError("The updater's migration entry changed. Update the negative control.")

    v8 = CodexBrandedBuilder.fetch_rusty_v8(str(export))
    if not v8:
        raise RuntimeError("The release build's pinned V8 archive could not be verified.")
    env = {
        **os.environ,
        **v8,
        **RELEASE_PROFILE_OVERRIDES,
        "RAGON_WEB_UI_DIST": str(ROOT / "desktop/ui/dist"),
        "RAGON_VERSION": version,
    }
    env.pop("CARGO_TARGET_DIR", None)
    target = cache / "target"
    normal, control = scratch / "ragon-update", scratch / "ragon-no-migration"
    command = [
        "cargo",
        "build",
        "--release",
        "--target-dir",
        str(target),
        "-p",
        "codex-cli",
        "--bin",
        CARGO_BIN_NAME,
    ]
    try:
        # Only the source export and its Cargo target receive the synthetic key.
        # The installed release binary and the checkout are outside this build.
        trust.write_bytes(key.with_suffix(".pub").read_bytes())
        subprocess.run(command, cwd=export / "codex-rs", env=env, check=True)
        shutil.copy2(target / "release" / CARGO_BIN_NAME, normal)
        update.write_bytes(
            head
            + b"fn run_night_migration(_admin: &Path) -> anyhow::Result<()> {\n    Ok(())"
            + end
            + tail
        )
        subprocess.run(command, cwd=export / "codex-rs", env=env, check=True)
        shutil.copy2(target / "release" / CARGO_BIN_NAME, control)
    finally:
        trust.write_bytes(original_trust)
        update.write_bytes(original_update)
    return normal, control


def build_prior_node_image(scratch: Path, env: dict[str, str]) -> str:
    """Load a fresh CPU-only image containing the pinned previous node wheel."""
    context = scratch / "node-image"
    context.mkdir()
    wheel = context / f"dreamference-{PREVIOUS_VERSION}-py3-none-any.whl"
    url = (
        f"https://github.com/dreamference/ragon/releases/download/v{PREVIOUS_VERSION}/{wheel.name}"
    )
    subprocess.run(
        ["curl", "--disable", "-fsSL", "--retry", "3", "-o", str(wheel), url],
        env=env,
        check=True,
    )
    if hashlib.sha256(wheel.read_bytes()).hexdigest() != PREVIOUS_WHEEL_SHA256:
        raise RuntimeError("The previous node wheel did not match its pinned checksum.")
    (context / "Dockerfile").write_text(
        f"""FROM python:3.12-slim-trixie
COPY {wheel.name} /tmp/
RUN python -m venv /opt/node-venv \\
    && /opt/node-venv/bin/pip install --no-cache-dir \\
       --extra-index-url https://download.pytorch.org/whl/cpu /tmp/{wheel.name} \\
    && /opt/node-venv/bin/pip check \\
    && rm /tmp/{wheel.name}
""",
        encoding="utf-8",
    )
    image = f"ragon-update-fixture:{scratch.name}"
    subprocess.run(["docker", "build", "-t", image, str(context)], env=env, check=True)
    return image


def main() -> None:
    """Sign the normal release binary as a fixture and run both required cases."""
    candidate = Path(CodexBrandedBuilder.executable_path()).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="ragon-update-") as directory:
        scratch = Path(directory)
        env = os.environ.copy()
        for name in ("DOCKER_CONTEXT", "DOCKER_HOST", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH"):
            env.pop(name, None)
        env.update(HOME=str(scratch), DOCKER_CONFIG=str(scratch / "docker-config"))
        version = subprocess.check_output([candidate, "--version"], env=env, text=True).strip()
        name, candidate_version = version.split()
        if name != BRANDED_EXECUTABLE_NAME:
            raise RuntimeError(f"Unexpected candidate identity: {version}")
        key = scratch / "release"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)], check=True)
        launcher_version = prior_launcher_version(candidate_version)
        normal, control = build_updaters(scratch, key, launcher_version)
        image = build_prior_node_image(scratch, env)
        try:
            env.update(
                RAGON_REQUIRE_UPDATE_CONTAINER="1",
                RAGON_E2E_UPDATE_BIN=str(normal),
                RAGON_E2E_UPDATE_BIN_NO_MIGRATION=str(control),
                RAGON_E2E_UPDATE_BIN_VERSION=launcher_version,
                RAGON_E2E_UPDATE_KEY=str(key),
                RAGON_E2E_NODE_IMAGE=image,
                RAGON_E2E_NODE_VERSION=PREVIOUS_VERSION,
                RAGON_E2E_UPDATE_CANDIDATE=str(candidate),
                RAGON_E2E_UPDATE_CANDIDATE_VERSION=candidate_version,
            )
            junit = scratch / "update-container.xml"
            subprocess.run(
                [
                    sys.executable,
                    "-m",
                    "pytest",
                    "-q",
                    "-rs",
                    "--strict-markers",
                    f"--junitxml={junit}",
                    "tests/test_release_install.py",
                    "-m",
                    "update_container",
                ],
                cwd=ROOT,
                env=env,
                check=True,
            )
            cases = ET.parse(junit).findall(".//testcase")
            if len(cases) != EXPECTED_CASES or any(
                case.find("skipped") is not None for case in cases
            ):
                raise RuntimeError("Both signed node update cases must run.")
        finally:
            subprocess.run(["docker", "image", "rm", image], env=env, check=True)


if __name__ == "__main__":
    main()
