"""Mutation checks for SC11. Run in the disposable CI checkout after the positive gate."""

import argparse
import subprocess
import sys
from pathlib import Path
from typing import Final

ROOT: Final = Path(__file__).resolve().parents[1]
GATE: Final = ROOT / "tests/sidecar_conformance_live.py"


def rejects(
    gate_args: list[str],
    path: str,
    original: str,
    broken: str,
    expected: str,
    build: tuple[str, ...] = (),
) -> None:
    source = ROOT / path
    clean = source.read_text()
    assert clean.count(original) == 1, f"Update the SC11 mutation anchor in {path}"
    try:
        source.write_text(clean.replace(original, broken))
        if build:
            subprocess.run(build, cwd=ROOT, timeout=300, check=True)
        result = subprocess.run(
            [sys.executable, "-B", str(GATE), *gate_args],
            cwd=ROOT,
            timeout=180,
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode == 1 and f"AssertionError: {expected}" in result.stderr, (
            f"Mutation of {path} should fail at {expected}, exit {result.returncode}\n"
            f"{result.stdout}\n{result.stderr}"
        )
        print(f"Mutation of {path} rejected at {expected}", flush=True)
    finally:
        source.write_text(clean)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gate_args", nargs=argparse.REMAINDER)
    gate_args = parser.parse_args().gate_args
    if not gate_args or gate_args[0] != "--":
        parser.error("Pass the live gate's arguments after --")
    gate_args = gate_args[1:]

    rejects(
        gate_args,
        "dreamference/forge/forge_container.py",
        "argv += ForgeBind.publish_arguments(addresses, cls.ssh_port, CONTAINER_SSH_PORT)",
        "# Mutation: the shipped container omits the SSH host publication.",
        "C2: unexpected Forge host port publications",
    )
    rejects(
        gate_args,
        "dreamference/forge/forge_settings.py",
        "MEMORY_CAP_GIB: Final[float] = 1.0",
        "MEMORY_CAP_GIB: Final[float] = 0.50",
        "C3: Forge memory=",
    )
    rejects(
        gate_args,
        "dreamference/vllm_server/vllm_server_manager.py",
        "required_gb = arena_gb + transient_gb + side_gb",
        "required_gb = arena_gb + transient_gb",
        "C3: the pre-load gate ignored the live Forge cap",
    )
    rejects(
        gate_args,
        "dreamference/vllm_server/vllm_server_manager.py",
        "required_gb = basis_gb + reserve_gb + transient_gb + side_gb",
        "required_gb = basis_gb + reserve_gb + transient_gb",
        "C3: the default ragon-serve plan ignored the live Forge cap",
    )
    rejects(
        gate_args,
        "dreamference/vllm_server/vllm_server_manager.py",
        "                    reserve_gb + transient_gb + side_gb,",
        "                    reserve_gb + transient_gb,",
        "C3: the session fit ignored the live Forge cap",
    )
    # Compile last: the resulting binaries are used only for the negative runs.
    rejects(
        gate_args,
        "ragon-rs/supervisor/src/cli.rs",
        'println!("sidecar: {line}");',
        'if !line.contains("(search): stopped") { println!("sidecar: {line}"); }',
        "C4: wrong search status",
        (
            "cargo",
            "build",
            "--manifest-path",
            "ragon-rs/supervisor/Cargo.toml",
            "--bin",
            "ragon-supervisor",
        ),
    )
    # The gate asks for a search before it reads the supervisor's status lines, so the broken
    # supervisor above does not hide this one.
    rejects(
        gate_args,
        "ragon-rs/search-service/src/core/rank.rs",
        '#[serde(rename = "publishedDate")]',
        '#[serde(rename = "published_date")]',
        "client general: ['$.results[0].publishedDate: missing']",
        (
            "cargo",
            "build",
            "--locked",
            "--manifest-path",
            "ragon-rs/search-service/Cargo.toml",
            "--example",
            "conformance_server",
        ),
    )


if __name__ == "__main__":
    main()
