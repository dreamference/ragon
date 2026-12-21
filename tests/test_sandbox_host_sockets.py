"""A sandboxed command at `/airgapped on` never reaches the host's control sockets.

Once a command in `ragon exec`'s workspace-write sandbox ran `docker restart` on the host:
the user is in the `docker` group, and a read-only bind of `/` does not stop a `connect()` to
`/run/docker.sock`, which is root on the host. Codex's sandbox helper denies every host control
socket that exists at `on` (`ragon_airgapped::host_sockets_at`, patch 0019), and bubblewrap masks each
one. At `off` the sandbox is Codex's own and the sockets stay reachable (owner's decision,
): anything that can use Docker is root on the host. Full Access has no sandbox at either
level, so it reaches them too.
"""

import os
import re
import subprocess
from pathlib import Path
from typing import Final

import pytest
import yaml

from dreamference.runner.codex_branded_builder import CODEX_SUBMODULE_DIR, CodexBrandedBuilder

REPO: Final[Path] = Path(__file__).resolve().parent.parent
LEAF_RS: Final[Path] = REPO / "ragon-rs" / "airgapped" / "src" / "lib.rs"
AIRGAPPED_NET_TEST_RS: Final[Path] = REPO / "ragon-rs" / "tests" / "airgapped_sandbox_network.rs"
POST_BUILD_AIRGAPPED_NET: Final[Path] = (
    REPO / "scripts" / "qa" / "post_build_airgapped_sandbox_network.sh"
)
RELEASE_BUILD_YML: Final[Path] = REPO / ".github" / "workflows" / "release-build.yml"
RELEASE_DRY_RUN_YML: Final[Path] = REPO / ".github" / "workflows" / "release-dry-run.yml"
SUBMODULE_PRESENT: Final[bool] = (Path(CODEX_SUBMODULE_DIR) / "codex-rs").is_dir()


def listed(name: str) -> list[str]:
    """The strings of one `pub const NAME: [&str; N]` array in the leaf crate."""
    text = LEAF_RS.read_text(encoding="utf-8")
    match = re.search(rf"pub const {name}: \[&str; \d+\] =\s*\[(.*?)\];", text, re.S)
    assert match, name
    return re.findall(r'"([^"]+)"', match.group(1))


def test_the_host_control_sockets_are_listed():
    host = listed("HOST_SOCKETS")
    for path in (
        "run/docker.sock",
        "run/containerd/containerd.sock",
        "run/podman",
        "run/dbus/system_bus_socket",
    ):
        assert path in host
    runtime = listed("HOST_SOCKETS_IN_RUNTIME_DIR")
    for name in ("bus", "systemd", "docker.sock", "podman", "ragon"):
        assert name in runtime
    # The air-gap seals stay readable: commands resolve their level from them.
    assert "ragon-airgapped" not in runtime


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_the_sandbox_helper_denies_them_at_on_only(tmp_path):
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "src"))
    helper = (
        tmp_path / "src" / "codex-rs" / "linux-sandbox" / "src" / "linux_run_main.rs"
    ).read_text(encoding="utf-8")
    body = helper[helper.index("fn resolve_permission_profile(") :]
    body = body[: body.index("Ok(EffectivePermissions")]
    # The command's level is resolved once, and both the network and the sockets follow it.
    assert "let on = ragon_airgapped::sealed_for_command();" in body
    assert "&mut permission_profile && on {" in body
    assert "NetworkSandboxPolicy::Restricted" in body
    # After the runtime permissions are derived, before they are used, whatever the profile.
    assert "ragon_airgapped::host_sockets_at(on)" in body
    assert "ragon_airgapped::host_sockets()" not in body
    # The sockets are sealed by the helper that denies them in the file-system policy.
    assert (
        "seal_file_system(&mut file_system_sandbox_policy, on, ragon_airgapped::host_sockets_at(on))"
        in body
    )
    assert "FileSystemAccessMode::Deny" in helper[helper.index("fn seal_file_system(") :]
    assert body.index("let on =") < body.index("to_runtime_permissions()")
    assert body.index("to_runtime_permissions()") < body.index(
        "ragon_airgapped::host_sockets_at(on)"
    )


def test_the_leaf_crate_masks_at_on_and_leaves_off_alone():
    text = LEAF_RS.read_text(encoding="utf-8")
    body = text[text.index("pub fn host_sockets_at(on: bool)") :]
    body = body[: body.index("\n}\n")]
    assert "if on { host_sockets() } else { Vec::new() }" in body


def test_the_patch_denies_the_sockets_only_at_on_without_the_submodule():
    # The check above needs the Codex submodule, which a test run's copy of the tree lacks, so the
    # patch's own lines are pinned here: the command's level is resolved once; at `on` its network
    # is cut, a full-write disk becomes a bubblewrap root that can still write (or bwrap would be
    # skipped, and with it the denials) and every socket found is denied; at `off` nothing changes.
    patch = (REPO / "codex-patches" / "0019-airgapped.patch").read_text(encoding="utf-8")
    helper = patch.split("+++ b/codex-rs/linux-sandbox/src/linux_run_main.rs\n", 1)[1]
    helper = helper.split("\ndiff --git ", 1)[0]
    added = [line[1:].strip() for line in helper.splitlines() if line.startswith("+")]
    assert "let on = ragon_airgapped::sealed_for_command();" in added
    cut = added.index(
        "if let PermissionProfile::Managed { network, .. } | PermissionProfile::External { network }"
        " = &mut permission_profile && on {"
    )
    assert added[cut + 1] == "*network = NetworkSandboxPolicy::Restricted;"
    assert (
        "seal_file_system(&mut file_system_sandbox_policy, on, ragon_airgapped::host_sockets_at(on));"
        in added
    )
    start = next(i for i, line in enumerate(added) if line.startswith("fn seal_file_system("))
    seal = added[start:]
    assert seal[1] == (
        "if on && matches!(policy.kind, codex_protocol::protocol::FileSystemSandboxKind::Unrestricted) {"
    )
    assert seal[2] == (
        "*policy = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry::new("
        "FileSystemPath::Special { value: FileSystemSpecialPath::Root }, FileSystemAccessMode::Write)]);"
    )
    assert seal[4].startswith("policy.entries.extend(sockets.into_iter()")
    assert seal[4].endswith(
        ".map(|p| FileSystemSandboxEntry::new(p.into(), FileSystemAccessMode::Deny)));"
    )


def test_airgapped_sandbox_network_post_build_wrapper_and_dry_run_wiring(tmp_path: Path) -> None:
    assert AIRGAPPED_NET_TEST_RS.is_file()
    assert POST_BUILD_AIRGAPPED_NET.is_file() and os.access(POST_BUILD_AIRGAPPED_NET, os.X_OK)
    missing = subprocess.run(
        ["bash", str(POST_BUILD_AIRGAPPED_NET), str(tmp_path / "missing-ragon")],
        capture_output=True,
        text=True,
        check=False,
    )
    assert missing.returncode == 2
    assert "not an executable file" in missing.stderr

    build = yaml.safe_load(RELEASE_BUILD_YML.read_text(encoding="utf-8"))
    on_block = build.get("on") or build.get(True)
    inputs = on_block["workflow_call"]["inputs"]
    assert inputs["check_airgapped_sandbox_network"]["type"] == "boolean"
    assert inputs["check_airgapped_sandbox_network"]["default"] is False
    steps = build["jobs"]["ragon"]["steps"]
    step = next(s for s in steps if s.get("if") == "${{ inputs.check_airgapped_sandbox_network }}")
    assert "scripts/qa/post_build_airgapped_sandbox_network.sh" in step["run"]

    dry_run = yaml.safe_load(RELEASE_DRY_RUN_YML.read_text(encoding="utf-8"))
    assert dry_run["jobs"]["build"]["with"]["check_airgapped_sandbox_network"] is True
