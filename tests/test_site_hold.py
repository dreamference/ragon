"""The Pages hold applies to every route into the site workflow."""

import os
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest
import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/docs.yml"


def workflow() -> dict:
    """Load the job conditions actually used by Pages."""
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def starts(job: str, event: str, hold: str) -> bool:
    """Evaluate the site entry conditions with the event and repository variable."""
    condition = workflow()["jobs"][job]["if"].removeprefix("${{").removesuffix("}}").strip()
    return bool(
        eval(
            condition.replace("&&", " and ").replace("||", " or "),
            {"__builtins__": {}},
            {"github": SimpleNamespace(event_name=event), "vars": SimpleNamespace(SITE_HOLD=hold)},
        )
    )


SITE = workflow()


@pytest.mark.parametrize("event", SITE.get("on", SITE.get(True)))
def test_hold_skips_every_site_entry(event: str) -> None:
    assert not starts("build", event, "true")
    assert not starts("dispatch-release", event, "true")


def test_a_docs_push_still_starts_the_site_without_a_hold() -> None:
    assert starts("build", "push", "")
    assert not starts("dispatch-release", "push", "")
    assert starts("dispatch-release", "release", "")
    assert SITE["jobs"]["deploy"]["needs"] == "build"


@pytest.mark.parametrize(
    ("pin", "expected", "ok"),
    [("", "v0.9.13", True), ("v0.9.12", "v0.9.12", True), ("unpublished", "", False)],
)
def test_front_page_uses_the_pinned_release(
    tmp_path: Path, pin: str, expected: str, ok: bool
) -> None:
    step = next(
        item
        for item in SITE["jobs"]["build"]["steps"]
        if item.get("name") == "Latest release on the front page"
    )
    site = tmp_path / "website/src"
    site.mkdir(parents=True)
    (site / "website_builder.py").touch()
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\ncase "$3" in v0.9.12) echo v0.9.12;; --repo) echo v0.9.13;; *) exit 99;; esac\n',
        encoding="utf-8",
    )
    gh.chmod(0o755)
    done = subprocess.run(
        ["bash", "-e", "-c", step["run"]],
        cwd=tmp_path,
        env={
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "GITHUB_REPOSITORY": "example/product",
            "SITE_RELEASE_VERSION": pin,
        },
        capture_output=True,
        text=True,
        check=False,
    )
    assert (done.returncode == 0) is ok, done.stdout + done.stderr
    if ok:
        assert (site / "release.txt").read_text(encoding="utf-8").strip() == expected
    else:
        assert not (site / "release.txt").exists()
