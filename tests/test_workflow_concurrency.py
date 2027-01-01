"""Landings queue at most one waiting run per workflow and branch, and never cancel a release job."""

from __future__ import annotations

import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"
LANDING = ("amd-linux-platform-push", "engine-ctest", "engine-flags", "google-service-container",
           "matrix-homeserver")  # fmt: skip
# Their push runs only on main or a hand-pushed branch, and each run keeps its own group on purpose.
PER_RUN = {"desk-macos", "launcher-macos", "messengers-e2e", "rust-lint",
           "search-service-conformance"}  # fmt: skip


def load(name: str) -> dict:
    [path] = WORKFLOWS.glob(f"{name}.y*ml")
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def triggers(name: str) -> dict:
    data = load(name)
    on = data.get("on", data.get(True))
    if isinstance(on, str):
        on = [on]
    return on if isinstance(on, dict) else dict.fromkeys(on)


# Called by the release only, never by a dry run; the runs of one version, or all, take turns on purpose.
TAKES_TURNS = {"jetbrains-plugin", "release-promote"}


PUSHED = sorted(p.stem for p in WORKFLOWS.glob("*.y*ml") if "push" in triggers(p.stem))
CALLED = sorted(p.stem for p in WORKFLOWS.glob("*.y*ml")
                if "workflow_call" in triggers(p.stem) and load(p.stem).get("concurrency"))  # fmt: skip


class Github(dict):
    """The `github` context: a name GitHub does not set reads as empty."""

    def __getattr__(self, name: str) -> object:
        value = self.get(name, "")
        return Github(value) if isinstance(value, dict) else value


def evaluate(text: object, github: Github, inputs: Github | None = None) -> object:
    """The value of a workflow setting; only the operators the groups here use."""
    if not isinstance(text, str):
        return text

    def value(match: re.Match[str]) -> str:
        code = match[1].replace("&&", " and ").replace("||", " or ").strip()
        names = {
            "github": github,
            "inputs": inputs or Github(),
            "format": lambda form, *args: form.format(*args),
        }
        return str(eval(code, {"__builtins__": {}}, names))

    result = re.sub(r"\$\{\{(.*?)\}\}", value, text)
    return {"True": True, "False": False}.get(result, result)


def run(
    name: str, event: str, ref: str, run_id: int, caller: str = "", pull: int = 0
) -> tuple[object, object]:
    """The group and the cancel setting of one run of the workflow."""
    concurrency = load(name)["concurrency"]
    number = {"pull_request": {"number": pull or run_id}} if event == "pull_request" else {}
    github = Github(workflow=caller or load(name)["name"], event_name=event, ref=ref, run_id=run_id,
                    event=number)  # fmt: skip
    on = triggers(name).get(
        "workflow_dispatch" if event == "workflow_dispatch" else "workflow_call"
    )
    given = (on or {}).get("inputs") or {}
    inputs = Github({key: spec.get("default", "") for key, spec in given.items()})
    return (
        evaluate(concurrency["group"], github, inputs),
        evaluate(concurrency.get("cancel-in-progress", False), github, inputs),
    )


@pytest.mark.parametrize("name", PUSHED)
def test_every_push_workflow_has_a_group_and_pushes_of_a_branch_share_it(name: str) -> None:
    assert load(name).get("concurrency"), f"{name}.yml runs on a push and has no concurrency group"
    first, _ = run(name, "push", "refs/heads/next/1", 1)
    second, _ = run(name, "push", "refs/heads/next/1", 2)
    assert (first == second) is (name not in PER_RUN)


@pytest.mark.parametrize("name", LANDING)
def test_a_landing_waits_for_the_running_one_and_another_branch_does_not(name: str) -> None:
    group, cancel = run(name, "push", "refs/heads/next/1", 1)
    assert cancel is False
    assert group != run(name, "push", "refs/heads/next/2", 2)[0]
    if "pull_request" in triggers(name):
        pull, cancel = run(name, "pull_request", "refs/pull/7/merge", 3)
        assert cancel is True and pull != group
    if "workflow_dispatch" in triggers(name):
        assert run(name, "workflow_dispatch", "refs/heads/next/1", 4)[0] != group


def test_the_landing_groups_differ_from_each_other() -> None:
    assert len({run(name, "push", "refs/heads/next/1", 1)[0] for name in PUSHED}) == len(PUSHED)


@pytest.mark.parametrize("name", [n for n in PUSHED if "workflow_call" in triggers(n)])
def test_a_release_that_calls_the_workflow_is_never_replaced_by_a_push(name: str) -> None:
    ref = "refs/heads/next/1"
    for event in ("push", "workflow_dispatch"):
        called, cancel = run(name, event, ref, 9, caller="Release dry run")
        assert cancel is False
        assert called != run(name, "push", ref, 1)[0]
        assert called != run(name, event, ref, 10, caller="Release dry run")[0]


@pytest.mark.parametrize("name", [n for n in CALLED if n not in TAKES_TURNS])
def test_a_release_and_a_dry_run_on_one_branch_never_cancel_each_other(name: str) -> None:
    calls = [("push", 1, "Release"), ("workflow_dispatch", 2, "Release"),
             ("schedule", 3, "Release dry run"), ("workflow_dispatch", 4, "Release dry run")]  # fmt: skip
    runs = [run(name, event, "refs/heads/main", number, caller) for event, number, caller in calls]
    assert [cancel for _, cancel in runs] == [False] * len(calls)
    assert len({group for group, _ in runs}) == len(calls)


def test_only_the_release_calls_the_serialized_candidate_promotion() -> None:
    target = "./.github/workflows/release-promote.yml"
    callers = {
        path.stem
        for path in WORKFLOWS.glob("*.y*ml")
        if any(job.get("uses") == target for job in load(path.stem)["jobs"].values())
    }
    assert callers == {"release"}
    assert set(triggers("release-promote")) == {"workflow_call", "workflow_dispatch"}
    assert run("release-promote", "workflow_dispatch", "refs/heads/main", 1, "Release") == (
        "promote",
        False,
    )
    assert run("release-promote", "workflow_dispatch", "refs/heads/next/0.9.12", 2, "Release") == (
        "promote",
        False,
    )


def test_promotions_of_different_versions_take_turns() -> None:
    """They share the stable channel: each reads GitHub's Latest before it may move it."""
    concurrency = load("release-promote")["concurrency"]
    groups = {
        evaluate(concurrency["group"], Github(), Github(version=version))
        for version in ("0.9.12", "0.9.13")
    }
    assert len(groups) == 1 and concurrency["cancel-in-progress"] is False
    # Release calls this workflow: a group of the caller's name would never start.
    assert groups.isdisjoint({load("release")["concurrency"]["group"]})


def test_candidate_builds_overlap_but_one_version_and_head_stages_at_a_time() -> None:
    candidate = load("release-candidate")
    build_lock = candidate["concurrency"]
    stage_lock = candidate["jobs"]["stage"]["concurrency"]
    first = Github(run_id=1, sha="a" * 40)
    second = Github(run_id=2, sha=first.sha)
    changed = Github(run_id=3, sha="b" * 40)
    version = Github(version="0.9.13")
    legacy = Github(version="0.9.12")

    first_build = evaluate(build_lock["group"], first, version)
    second_build = evaluate(build_lock["group"], second, version)
    staged = evaluate(stage_lock["group"], first, version)
    assert first_build != second_build
    assert staged == evaluate(stage_lock["group"], second, version)
    assert staged != evaluate(stage_lock["group"], changed, version)
    assert staged != evaluate(stage_lock["group"], first, legacy)
    assert staged not in {first_build, second_build}
    assert build_lock["cancel-in-progress"] is stage_lock["cancel-in-progress"] is False
    assert "concurrency" not in candidate["jobs"]["stage-trial"]


def test_a_newer_push_to_a_pull_request_replaces_its_messengers_run_only() -> None:
    older, _ = run("messengers-e2e", "pull_request", "refs/pull/7/merge", 1, pull=7)
    newer, cancel = run("messengers-e2e", "pull_request", "refs/pull/7/merge", 2, pull=7)
    other, _ = run("messengers-e2e", "pull_request", "refs/pull/8/merge", 3, pull=8)
    assert cancel is True and older == newer != other


def test_no_push_replaces_a_waiting_messengers_run() -> None:
    """GitHub keeps one waiting run for each group: of three pushes in one, the second never runs."""
    runs = [run("messengers-e2e", "push", "refs/heads/main", number) for number in (1, 2, 3)]
    assert len({group for group, _ in runs}) == 3
    assert [cancel for _, cancel in runs] == [False] * 3


def test_the_shared_selector_has_no_group_because_one_run_calls_it_several_times() -> None:
    selector = load("amd-linux-platform")
    assert "concurrency" not in selector
    assert all("concurrency" not in job for job in selector["jobs"].values())
    assert set(triggers("amd-linux-platform")) == {"workflow_call"}


def test_a_push_that_replaced_a_waiting_run_does_not_choose_by_its_own_files() -> None:
    assert load("amd-linux-platform-push")["jobs"]["platform"]["with"] == {"full": True}
    assert load("rel11-windows-sidecars")["jobs"]["select"]["with"]["full"] is True
    for path in WORKFLOWS.glob("*.y*ml"):
        if path.stem in LANDING:
            assert "github.event.before" not in path.read_text(encoding="utf-8")


@pytest.mark.skipif(sys.platform == "win32", reason="the step runs in bash on a Linux runner")
@pytest.mark.parametrize(
    ("answer", "status", "expected"), [("abc123", 0, "abc123"), ("oops", 1, "")]
)
def test_the_engine_tests_compare_with_the_last_green_push(
    tmp_path: Path, answer: str, status: int, expected: str
) -> None:
    steps = {step.get("id"): step for step in load("engine-ctest")["jobs"]["select"]["steps"]}
    assert "steps.green.outputs.sha" in steps["paths"]["env"]["BASE_SHA"]
    gh = tmp_path / "gh"
    gh.write_text(f'#!/bin/sh\necho "$@" > "{tmp_path}/args"\necho {answer}\nexit {status}\n')
    gh.chmod(0o755)
    output = tmp_path / "output"
    subprocess.run(
        ["bash", "-eo", "pipefail", "-c", steps["green"]["run"]],
        check=True,
        env={**os.environ, "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}", "GITHUB_OUTPUT": str(output),
             "GITHUB_REPOSITORY": "example/project", "GITHUB_REF_NAME": "next/1"},
    )  # fmt: skip
    assert output.read_text() == f"sha={expected}\n"
    args = (tmp_path / "args").read_text()
    assert "branch=next/1" in args and "event=push" in args and "status=success" in args


def test_a_scratch_signing_and_a_catalogue_signing_do_not_wait_for_each_other() -> None:
    def group(event: str, scratch: str = "") -> object:
        github = Github(event_name=event, event={"inputs": {"scratch_repo": scratch}})
        return evaluate(load("adapter-sign")["concurrency"]["group"], github)

    assert group("workflow_dispatch", "dreamference/adapter-sign-scratch") == "adapter-sign-scratch"
    assert {group("push"), group("workflow_dispatch")} == {"adapter-sign"}
