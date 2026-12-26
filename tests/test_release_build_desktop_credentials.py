"""The Linux desktop release job runs downloaded tools, so its checkout keeps no credential (tracker #4279)."""

from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-build.yml"


def test_the_desktop_job_keeps_no_checkout_credential() -> None:
    steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["desktop"]["steps"]
    checkouts = [s for s in steps if str(s.get("uses", "")).startswith("actions/checkout@")]
    assert checkouts
    for checkout in checkouts:
        assert checkout.get("with", {}).get("persist-credentials") is False
