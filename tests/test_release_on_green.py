"""`scripts/release_on_green.py`: when main is released without a hand step. Every GitHub and git call is faked."""

import importlib.util
import json
from collections.abc import Callable, Sequence
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
HEAD = "a" * 40
NOW = datetime(2020, 10, 29, 12, 0, tzinfo=UTC)


def load() -> Any:
    spec = importlib.util.spec_from_file_location(
        "release_on_green", ROOT / "scripts" / "release_on_green.py"
    )
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def mod() -> Any:
    return load()


class FakeRepo:
    """Canned answers for the gh and git calls, keyed by what the script asks."""

    def __init__(self) -> None:
        self.release_runs: list[dict] = []
        self.dry_runs: list[dict] = [{"conclusion": "success", "status": "completed"}]
        self.sha_runs: list[dict] = []
        # GitHub's answer for one head: ``total_count``, and no more than 1,000 runs across its pages.
        self.sha_total: int | None = None
        # What happens to ``sha_runs`` after the first page was answered.
        self.after_first_page: Callable[[], object] | None = None
        self.tags = ["v0.9.1", "v0.9.2", "v0.10.0-rc.1"]
        self.changed = ["dreamference/hardware/model_matrix_registry.py", "docs/x.md"]
        self.notes_on_main = ""
        self.calls: list[list[str]] = []
        self.head_after = HEAD
        self.receipt: str | None = (
            f"DESKTOP_ASK_RELEASE_RECEIPT PASS issue=6896 version=0.9.3 head={HEAD} "
            f"run=77 arch=amd64 sha256={'0' * 64}"
        )

    def __call__(self, argv: Sequence[str]) -> str:
        self.calls.append(list(argv))
        cmd = " ".join(argv)
        if argv[0] == "gh":
            return self.gh(argv[2])
        answers = {
            "git fetch": "",
            "git tag": "\n".join(self.tags),
            "git diff": "\n".join(self.changed),
            "git ls-tree": self.notes_on_main,
        }
        for prefix, answer in answers.items():
            if cmd.startswith(prefix):
                return answer
        raise AssertionError(cmd)

    def gh(self, path: str) -> str:
        if "commits/main" in path:
            seen = sum("commits/main" in " ".join(c) for c in self.calls)
            return json.dumps({"sha": HEAD if seen == 1 else self.head_after})
        runs = {
            "workflows/release.yml/runs": self.release_runs,
            "workflows/release-dry-run.yml/runs": self.dry_runs,
        }
        if "actions/runs?head_sha" in path:
            return json.dumps(self.head_runs(path))
        for key, value in runs.items():
            if key in path:
                return json.dumps({"workflow_runs": value})
        raise AssertionError(path)

    def head_runs(self, path: str) -> dict:
        """One page of the runs on a head, as GitHub pages them."""
        query = dict(part.split("=", 1) for part in path.split("?", 1)[1].split("&"))
        size, page = int(query.get("per_page", 30)), int(query.get("page", 1))
        runs = [{"id": number, **entry} for number, entry in enumerate(self.sha_runs)][:1000]
        total = len(self.sha_runs) if self.sha_total is None else self.sha_total
        answer = {"total_count": total, "workflow_runs": runs[(page - 1) * size : page * size]}
        if page == 1 and self.after_first_page:
            self.after_first_page()
        return answer

    def decide(self, mod: Any, switch: str | None = "true") -> tuple[list[str] | None, str]:
        return mod.ReleaseOnGreen("o/r", self, NOW, self.receipt).decide(switch)


def run_entry(
    path: str, name: str, status: str = "completed", conclusion: str | None = "success"
) -> dict:
    return {"path": path, "name": name, "status": status, "conclusion": conclusion}


def test_green_main_with_user_changes_starts_the_next_patch_with_generated_notes(mod: Any) -> None:
    command, reason = FakeRepo().decide(mod)
    assert command is not None, reason
    assert command[:5] == ["gh", "workflow", "run", "release.yml", "--repo"]
    assert "version=0.9.3" in command
    assert "generated_notes=true" in command
    assert "draft=false" in command and "prerelease=false" in command
    assert command[command.index("--ref") + 1] == "main"


def test_a_notes_spec_on_main_is_used(mod: Any) -> None:
    repo = FakeRepo()
    repo.notes_on_main = "specs/DREAMFERENCE_RELEASE_0.9.1.md"
    command, _ = repo.decide(mod)
    assert command and "generated_notes=false" in command


@pytest.mark.parametrize(
    "switch", [None, "", "false", "False", "0", "yes", "TRUE", "True", " true ", "true\n"]
)
def test_only_true_switches_it_on(mod: Any, switch: str | None) -> None:
    repo = FakeRepo()
    command, reason = repo.decide(mod, switch)
    assert command is None and "RELEASE_ON_GREEN" in reason
    assert repo.calls == [], "off must not even read GitHub"


@pytest.mark.parametrize("status", ["queued", "in_progress", "waiting"])
def test_never_two_releases_at_once(mod: Any, status: str) -> None:
    repo = FakeRepo()
    repo.release_runs = [
        {"id": 7, "status": status, "conclusion": None, "created_at": "2020-10-29T08:00:00Z"}
    ]
    command, reason = repo.decide(mod)
    assert command is None and "running" in reason


def test_at_most_one_start_per_three_hours(mod: Any) -> None:
    repo = FakeRepo()
    repo.release_runs = [
        {
            "id": 7,
            "status": "completed",
            "conclusion": "failure",
            "created_at": "2020-10-29T09:30:00Z",
        }
    ]
    assert repo.decide(mod)[0] is None
    repo.release_runs[0]["created_at"] = "2020-10-29T08:59:00Z"
    assert repo.decide(mod)[0] is not None


@pytest.mark.parametrize(
    "entry",
    [
        run_entry(".github/workflows/windows.yml", "Windows", conclusion="failure"),
        run_entry(
            ".github/workflows/windows.yml", "Windows", status="in_progress", conclusion=None
        ),
        run_entry(".github/workflows/windows.yml", "Windows", conclusion="cancelled"),
    ],
)
def test_a_failed_or_pending_run_on_head_is_not_green(mod: Any, entry: dict) -> None:
    repo = FakeRepo()
    repo.sha_runs = [entry]
    assert repo.decide(mod)[0] is None


def passed_runs(count: int) -> list[dict]:
    return [run_entry(".github/workflows/docs.yml", "Product site") for _ in range(count)]


@pytest.mark.parametrize(
    ("earlier", "status", "conclusion"),
    [(100, "completed", "failure"), (250, "in_progress", None)],
)
def test_failed_run_on_second_page_blocks_dispatch(
    mod: Any, earlier: int, status: str, conclusion: str | None
) -> None:
    repo = FakeRepo()
    oldest = run_entry(".github/workflows/windows.yml", "Windows", status, conclusion)
    repo.sha_runs = [*passed_runs(earlier), oldest]
    command, reason = repo.decide(mod)
    assert command is None and "Windows" in reason, reason


def test_many_passing_runs_are_all_read_and_release(mod: Any) -> None:
    repo = FakeRepo()
    repo.sha_runs = passed_runs(150)
    command, reason = repo.decide(mod)
    assert command is not None, reason


@pytest.mark.parametrize(
    ("listed", "total"),
    [(100, 101), (1100, None), (5, 6)],
    ids=["a later page is empty", "more than GitHub lists", "a short first page"],
)
def test_a_run_list_that_cannot_be_read_in_full_stops_the_release(
    mod: Any, listed: int, total: int | None
) -> None:
    repo = FakeRepo()
    repo.sha_runs = passed_runs(listed)
    repo.sha_total = total
    command, reason = repo.decide(mod)
    assert command is None and "cannot be read in full" in reason, reason


@pytest.mark.parametrize(
    "change",
    [
        # The failed run moves up onto the page already read: page 2 is empty.
        lambda runs: runs.pop(0),
        # Every run moves down one place: page 2 repeats a run of page 1.
        lambda runs: runs.insert(0, {"id": 999, **passed_runs(1)[0], "status": "queued"}),
    ],
    ids=["a run deleted", "a run added"],
)
def test_a_run_list_that_changes_between_pages_stops_the_release(
    mod: Any, change: Callable[[list[dict]], object]
) -> None:
    repo = FakeRepo()
    failed = run_entry(".github/workflows/windows.yml", "Windows", conclusion="failure")
    repo.sha_runs = [{"id": n, **r} for n, r in enumerate([*passed_runs(100), failed])]
    repo.after_first_page = lambda: change(repo.sha_runs)
    command, reason = repo.decide(mod)
    assert command is None and "cannot be read in full" in reason, reason


def test_skipped_runs_do_not_block_and_releases_are_ignored(mod: Any) -> None:
    repo = FakeRepo()
    repo.sha_runs = [
        run_entry(".github/workflows/docs.yml", "Product site", conclusion="skipped"),
        run_entry(".github/workflows/release.yml", "Release", conclusion="failure"),
    ]
    assert repo.decide(mod)[0] is not None


def test_the_trigger_workflow_never_gates_a_release(mod: Any) -> None:
    repo = FakeRepo()
    repo.sha_runs = [
        run_entry(".github/workflows/release-on-green.yml", "Ragon", conclusion="failure"),
        run_entry(
            ".github/workflows/release-on-green.yml",
            "Ragon",
            status="in_progress",
            conclusion=None,
        ),
    ]
    assert repo.decide(mod)[0] is not None


def test_a_head_without_a_successful_dry_run_is_not_green(mod: Any) -> None:
    repo = FakeRepo()
    repo.dry_runs = [{"conclusion": "failure", "status": "completed"}]
    command, reason = repo.decide(mod)
    assert command is None and "dry run" in reason


@pytest.mark.parametrize(
    "changed",
    [
        [
            "docs/a.md",
            "specs/B.md",
            "tests/test_x.py",
            "website/i.html",
            "AGENTS.md",
            ".github/workflows/x.yml",
        ],
        [],
    ],
)
def test_docs_specs_and_tests_only_changes_do_not_release(mod: Any, changed: list[str]) -> None:
    repo = FakeRepo()
    repo.changed = changed
    command, reason = repo.decide(mod)
    assert command is None and "matters" in reason


def test_one_user_facing_path_among_docs_releases(mod: Any) -> None:
    repo = FakeRepo()
    repo.changed = ["docs/a.md", "ragon-rs/src/lib.rs"]
    assert repo.decide(mod)[0] is not None


def test_prerelease_tags_do_not_set_the_base_and_a_taken_tag_stops(mod: Any) -> None:
    assert mod.newest_stable_tag(["v0.9.2", "v1.10.0", "v2.0.0-rc.1", "latest"]) == "v1.10.0"
    assert mod.next_patch("v1.10.0") == "1.10.1"
    repo = FakeRepo()
    repo.tags = ["v0.9.2", "v0.9.3-rc.1"]
    command, _ = repo.decide(mod)
    assert command and "version=0.9.3" in command


def test_main_moving_while_deciding_skips(mod: Any) -> None:
    repo = FakeRepo()
    repo.head_after = "b" * 40
    command, reason = repo.decide(mod)
    assert command is None and "moved" in reason


def test_main_dry_prints_and_never_runs_the_dispatch(
    mod: Any, monkeypatch: pytest.MonkeyPatch, capsys: Any
) -> None:
    fake = FakeRepo()
    monkeypatch.setenv("GITHUB_REPOSITORY", "o/r")
    monkeypatch.setenv("RELEASE_ON_GREEN", "true")
    monkeypatch.setenv("DESKTOP_ASK_RELEASE_RECEIPT", str(fake.receipt))
    monkeypatch.setattr(mod, "run", fake)
    monkeypatch.setattr(
        mod.ReleaseOnGreen,
        "__init__",
        lambda self, repo, runner=fake, now=NOW, receipt=None: (
            setattr(self, "repo", repo),
            setattr(self, "run", runner),
            setattr(self, "now", now),
            setattr(self, "receipt", receipt),
            None,
        )[-1],
    )
    assert mod.main(["--dry"]) == 0
    assert "release: release 0.9.3" in capsys.readouterr().out
    assert not any(c[:3] == ["gh", "workflow", "run"] for c in fake.calls)


def test_the_workflow_only_dispatches_and_is_wired_to_the_script() -> None:
    text = (ROOT / ".github/workflows/release-on-green.yml").read_text(encoding="utf-8")
    data = yaml.safe_load(text)
    on = data.get("on", data.get(True))
    assert set(on) == {"workflow_run", "workflow_dispatch"}
    assert on["workflow_run"]["workflows"] == ["Release dry run", "Release"]
    assert on["workflow_run"]["branches"] == ["main"]
    assert data["concurrency"]["cancel-in-progress"] is False
    assert data["jobs"]["decide"]["permissions"] == {"contents": "read", "actions": "write"}
    assert "vars.RELEASE_ON_GREEN" in text
    for word in (
        "gh release",
        "git tag",
        "git push",
        "RELEASE_SIGNING_KEY",
        "environment:",
        "secrets.",
    ):
        assert word not in text, word
    assert "pull_request" not in text.replace("Never pull_request or pull_request_target.", "")


def test_the_release_workflow_takes_the_generated_notes_input() -> None:
    data = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8"))
    inputs = data.get("on", data.get(True))["workflow_dispatch"]["inputs"]
    assert inputs["generated_notes"]["default"] is False


def test_the_dispatch_builds_every_client_the_asset_check_expects(mod: Any) -> None:
    """The dispatch flags are checked against release.yml itself, not against a fake.

    A flag that is not a workflow_dispatch input is rejected by gh at run time; and an input left at
    its default of false (build_clients) leaves out the x86-64 Linux and Mac assets that
    release_asset_check.py demands from the previous release (0.9.2 lesson).
    """
    import yaml

    command, reason = FakeRepo().decide(mod)
    assert command is not None, reason
    flags = dict(a.split("=", 1) for a in command if "=" in a and not a.startswith("--"))
    workflow = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text())
    inputs = (workflow.get("on") or workflow[True])["workflow_dispatch"]["inputs"]
    assert set(flags) <= set(inputs), set(flags) - set(inputs)
    effective = {k: str(v.get("default")).lower() for k, v in inputs.items()} | flags
    assert effective["build_clients"] == "true"
    # The jobs that produce the previous release's client assets are all on.
    for name in ("build_ragon", "build_desktop", "build_windows", "build_clients"):
        assert effective[name] == "true", name
