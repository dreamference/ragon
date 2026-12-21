"""The release build's packaged-app egress step (.github/scripts/app_egress_ci.py, b-desktop-11)."""

import importlib.util
from pathlib import Path

ROOT = Path(__file__).parents[1]
_spec = importlib.util.spec_from_file_location("app_egress_ci", ROOT / ".github/scripts/app_egress_ci.py")
assert _spec and _spec.loader
ci = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ci)


def test_clean_passes_only_on_an_audit_pass():
    seen = []

    def run(app, ragon):
        seen.append(app)
        return 0

    assert ci.main(["clean", "/bin/app", "/bin/ragon"], run=run) == 0
    assert seen == ["/bin/app"]
    # An app that reaches off the machine (audit exit 1) or an audit that could not trace (2) fails the build.
    assert ci.main(["clean", "/bin/app", "/bin/ragon"], run=lambda a, r: 1) == 1
    assert ci.main(["clean", "/bin/app", "/bin/ragon"], run=lambda a, r: 2) == 1


def test_fetch_control_needs_the_audit_to_fail():
    assert ci.main(["fetch", "/bin/app", "/bin/ragon"], run=lambda a, r: 1) == 0
    # A control the audit lets through proves the audit sees nothing.
    assert ci.main(["fetch", "/bin/app", "/bin/ragon"], run=lambda a, r: 0) == 1
    # A trace that failed is no proof either.
    assert ci.main(["fetch", "/bin/app", "/bin/ragon"], run=lambda a, r: 2) == 1


def test_fetch_wraps_the_app_in_a_launcher_that_fetches():
    seen = {}

    def run(app, ragon):
        seen["app"] = app
        seen["text"] = Path(app).read_text(encoding="utf-8")
        return 1

    assert ci.main(["fetch", "/bin/app", "/bin/ragon"], run=run) == 0
    assert seen["app"] != "/bin/app"
    assert ci.EXTERNAL_URL in seen["text"]
    assert 'exec "/bin/app"' in seen["text"]


def test_bad_arguments_are_refused():
    assert ci.main(["other", "/bin/app", "/bin/ragon"], run=lambda a, r: 0) == 2
    assert ci.main(["clean"], run=lambda a, r: 0) == 2


def test_the_desktop_job_runs_both_modes_under_xvfb_and_strace():
    text = (ROOT / ".github/workflows/release-build.yml").read_text(encoding="utf-8")
    start = text.index("\n  desktop:\n")
    job = text[start : text.index("\n  ragon-clients:\n", start)]
    for needle in ("app_egress_ci.py clean", "app_egress_ci.py fetch", "xvfb-run", "strace"):
        assert needle in job
