"""A cloud task's network fence on a real kernel: `TaskEgress` with real `ip netns` and `nft`.

tests/cloud_fence_probe.py runs in a new network and mount namespace, entered as root (a throwaway
container) or through an unprivileged user namespace (the release job allows them). Where neither
works the test skips; with `RAGON_REQUIRE_NETNS=1` it fails instead.
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

PROBE = Path(__file__).with_name("cloud_fence_probe.py")
REQUIRED = os.environ.get("RAGON_REQUIRE_NETNS") == "1"

pytestmark = pytest.mark.skipif(sys.platform != "linux" and not REQUIRED, reason="Linux namespaces")


def namespace_prefix() -> list[str] | None:
    """The command that enters fresh network and mount namespaces here, or None."""
    if not all(shutil.which(tool) for tool in ("unshare", "ip", "nft", "sysctl")):
        return None
    ways = [["unshare", "-nm"]] if os.geteuid() == 0 else []
    ways += [["unshare", "-Urnm"]]
    for way in ways:
        probe = [*way, "sh", "-c", "mount -t tmpfs none /run && ip netns add x && nft list tables"]
        if subprocess.run(probe, capture_output=True, timeout=30, check=False).returncode == 0:
            return way
    return None


def test_a_fenced_task_reaches_the_primary_gate_and_nothing_else():
    prefix = namespace_prefix()
    if prefix is None:
        assert not REQUIRED, "RAGON_REQUIRE_NETNS=1 but no network namespace can be made here"
        pytest.skip("no network namespace can be made here")

    done = subprocess.run(
        [*prefix, sys.executable, str(PROBE)],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0, done.stderr
    seen = json.loads(done.stdout.splitlines()[-1])

    # The control: without the fence every target answers, so a refusal below is the fence's.
    assert all(seen["from_node"].values()), seen
    assert seen["made"] is True
    only_the_gate = {
        "gate": True,
        "other_port_on_primary": False,
        "other_machine": False,
        "node_service": False,
    }
    assert seen["from_task"] == only_the_gate
    assert seen["from_task_without_inner_rules"] == only_the_gate
    assert seen["left_behind"] == []
