"""Offline release-part proof through the CLI and the checked-in workflow data."""

import ast
import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/suite_parts.py"
RUNNER = Path("scripts/release_check_suites.py")
WORKFLOW = Path(".github/workflows/release-check-suites.yml")
MACHINE = ".github/scripts/release_check_machine.sh"
PAGE = "web-candidate"
RUN = "120"
COMMIT = "a" * 40


def command(script, *args):
    return subprocess.run(
        [sys.executable, str(script), *map(str, args)],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
        timeout=15,
    )


def cli(*args):
    assert SCRIPT.is_file(), "F12 CLI scripts/suite_parts.py is absent"
    return command(SCRIPT, *args)


def output(result):
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def refused(result, code, message):
    assert result.returncode == code, (result.stdout, result.stderr)
    assert not result.stdout.strip()
    assert re.search(message, result.stderr, re.IGNORECASE), result.stderr


def jobs(root=ROOT):
    return yaml.safe_load((root / WORKFLOW).read_text(encoding="utf-8"))["jobs"]


def default_suites(root=ROOT):
    tree = ast.parse((root / RUNNER).read_text(encoding="utf-8"))
    declaration = next(
        node
        for node in tree.body
        if isinstance(node, ast.AnnAssign) and getattr(node.target, "id", None) == "SUITES"
    )
    return {
        ast.literal_eval(call.args[0])
        for call in declaration.value.elts
        if not any(
            item.arg == "explicit_only" and ast.literal_eval(item.value) for item in call.keywords
        )
    }


def manifest(root=ROOT):
    return output(cli("list", "--repo", root))


def save_json(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")
    return path


def proof_args(directory, listing, archives):
    return [
        "--manifest",
        save_json(directory / "manifest.json", listing),
        "--run",
        RUN,
        "--commit",
        COMMIT,
        "--attempt",
        "3",
        "--archives",
        save_json(directory / "archives.json", archives),
    ]


def row(listing, part, attempt=1, *, result="green", archives=None, **key):
    return {
        "run": RUN,
        "commit": COMMIT,
        "manifest_digest": listing["manifest_digest"],
        "part": part,
        "archives": {} if archives is None else archives,
        "attempt": attempt,
        "result": result,
        "cause": "" if result == "green" else "wrong answer",
        **key,
    }


def upload(directory, attempt, *rows):
    path = directory / f"suite-parts-{attempt}.jsonl"
    path.write_text("".join(json.dumps(item) + "\n" for item in rows), encoding="utf-8")
    return "--rows", path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def test_changed_archive_unrun_page_and_newer_red_select_only_pending_parts(tmp_path):
    listing = manifest()
    changed, unchanged, red = sorted(default_suites())[:3]
    plugins = tmp_path / "plugins.tar"
    stable = tmp_path / "stable.tar"
    plugins.write_bytes(b"old plugin bytes")
    stable.write_bytes(b"stable bytes")
    archives = {part: {} for part in listing["parts"]}
    archives[changed] = {"plugins.tar": str(plugins)}
    archives[unchanged] = {"stable.tar": str(stable)}
    args = proof_args(tmp_path, listing, archives)
    first = upload(
        tmp_path,
        1,
        row(listing, changed, archives={"plugins.tar": digest(plugins)}),
        row(listing, unchanged, archives={"stable.tar": digest(stable)}),
        row(listing, red),
        *(
            row(listing, part)
            for part in listing["parts"]
            if part not in {changed, unchanged, red, PAGE}
        ),
    )
    second = upload(tmp_path, 2, row(listing, red, 2, result="red"))
    plugins.write_bytes(b"new plugin bytes")
    # Attempt order comes from the rows, even when downloads are enumerated newest first.
    pending = output(cli("select", *args, *second, *first))
    assert sorted(pending) == sorted([changed, red, PAGE])


def test_list_matches_default_page_admin_and_required_workflow_entry_points():
    listing = manifest()
    admin = next(
        re.search(r"for entry in ([^;]+);", step["run"])[1].split()
        for step in jobs()["suites"]["steps"]
        if re.search(r"for entry in ([^;]+);", step.get("run", ""))
        and f"{MACHINE} admin" in step["run"]
    )
    workflow_parts = {f"job:{name}" for name, job in jobs().items() if "uses" in job}
    expected = default_suites() | {PAGE} | {f"admin:{name}" for name in admin} | workflow_parts
    assert sorted(listing["parts"]) == sorted(expected)
    assert re.fullmatch(r"[a-f0-9]{64}", listing["manifest_digest"])
    assert output(cli("list")) == listing


@pytest.fixture
def checkout(tmp_path):
    fixture = tmp_path / "checkout"
    for relative in (WORKFLOW, RUNNER):
        destination = fixture / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / relative, destination)
    for workflow in (ROOT / WORKFLOW.parent).glob("*.y*ml"):
        if workflow.name != WORKFLOW.name:
            shutil.copyfile(workflow, fixture / WORKFLOW.parent / workflow.name)
    return fixture


@pytest.mark.parametrize("change", ["add", "remove"])
def test_a_changed_entry_point_set_invalidates_the_old_attempt(tmp_path, checkout, change):
    old = manifest(checkout)
    runner = checkout / RUNNER
    source = runner.read_text(encoding="utf-8")
    if change == "add":
        part = "fixture-suite"
        source = source.replace(
            "SUITES: tuple[Suite, ...] = (",
            'SUITES: tuple[Suite, ...] = (\n    Suite("fixture-suite", ()),',
        )
        expected = {*old["parts"], part}
    else:
        part = sorted(default_suites(checkout))[0]
        suite = next(
            call
            for call in ast.walk(ast.parse(source))
            if isinstance(call, ast.Call)
            and getattr(call.func, "id", None) == "Suite"
            and isinstance(call.args[0], ast.Constant)
            and call.args[0].value == part
        )
        lines = source.splitlines(keepends=True)
        del lines[suite.lineno - 1 : suite.end_lineno]
        source = "".join(lines)
        expected = set(old["parts"]) - {part}
    runner.write_text(source, encoding="utf-8")
    current = manifest(checkout)
    assert sorted(current["parts"]) == sorted(expected)
    assert current["manifest_digest"] != old["manifest_digest"]
    args = proof_args(tmp_path, current, {part: {} for part in current["parts"]})
    first = upload(tmp_path, 1, *(row(old, name) for name in old["parts"]))
    assert sorted(output(cli("select", *args, *first))) == sorted(expected)


def test_list_includes_each_added_required_matrix_instance(checkout):
    old = manifest(checkout)
    path = checkout / WORKFLOW
    workflow = yaml.load(path.read_text(encoding="utf-8"), Loader=yaml.BaseLoader)
    workflow["jobs"]["fixture-check"] = {
        "runs-on": "ubuntu-latest",
        "strategy": {"matrix": {"platform": ["alpha", "beta"]}},
        "steps": [{"run": "true"}],
    }
    workflow["jobs"]["required-suites"]["needs"].append("fixture-check")
    path.write_text(yaml.safe_dump(workflow), encoding="utf-8")
    current = manifest(checkout)
    assert sorted(current["parts"]) == sorted(
        [*old["parts"], "job:fixture-check[platform=alpha]", "job:fixture-check[platform=beta]"]
    )
    assert current["manifest_digest"] != old["manifest_digest"]


def proof(tmp_path):
    listing = manifest()
    return listing, proof_args(tmp_path, listing, {part: {} for part in listing["parts"]})


def test_select_without_prior_rows_and_with_an_explicit_empty_selection(tmp_path):
    listing, args = proof(tmp_path)
    assert sorted(output(cli("select", *args))) == sorted(listing["parts"])
    assert output(cli("select", *args, "--only", PAGE)) == [PAGE]
    assert output(cli("select", *args, "--only")) == []


@pytest.mark.parametrize(
    "selection", [[PAGE, PAGE], ["web_candidate"]], ids=["duplicate", "mismatch"]
)
def test_select_refuses_repeated_or_mismatched_names(tmp_path, selection):
    _, args = proof(tmp_path)
    refused(cli("select", *args, "--only", *selection), 2, selection[0])


@pytest.mark.parametrize("selection", [[], [PAGE, PAGE]], ids=["empty", "duplicate"])
def test_suite_runner_does_not_dispatch_an_empty_or_duplicate_selection(tmp_path, selection):
    # Keep the real CLI and default filter. Every declared suite refuses before running a service.
    source = (ROOT / RUNNER).read_text(encoding="utf-8")
    start = source.index("SUITES: tuple[Suite, ...] = (")
    end = source.index("\n\n\nFILE_SWITCHES", start)
    replacement = (
        "SUITES: tuple[Suite, ...] = (\n"
        '    Suite("fixture-suite", (), needs=("FIXTURE_REQUIRED_SWITCH_NOT_SET",)),\n'
        '    Suite("web-candidate", (), needs=("FIXTURE_REQUIRED_SWITCH_NOT_SET",), explicit_only=True),\n'
        ")"
    )
    script = tmp_path / RUNNER
    script.parent.mkdir()
    if SCRIPT.exists():
        shutil.copyfile(SCRIPT, script.with_name(SCRIPT.name))
    script.write_text(source[:start] + replacement + source[end:], encoding="utf-8")
    result = command(script, "--only", *selection)
    assert "RELEASE_CHECK_SUITE " not in result.stdout, "the suite runner dispatched a part"
    assert result.returncode == (2 if selection else 0), result.stderr
    default = command(script)
    assert default.returncode == 1
    assert "RELEASE_CHECK_SUITE fixture-suite:" in default.stdout
    assert "RELEASE_CHECK_SUITE web-candidate:" not in default.stdout


@pytest.mark.parametrize("operation", ["select", "join"])
def test_two_uploads_with_an_identical_part_in_one_attempt_refuse(tmp_path, operation):
    listing, args = proof(tmp_path)
    original = upload(tmp_path, 1, *(row(listing, part) for part in listing["parts"]))
    other = tmp_path / "other-download"
    other.mkdir()
    duplicate = upload(other, 1, row(listing, PAGE))
    refused(cli(operation, *args, *original, *duplicate), 1, "duplicate")


@pytest.mark.parametrize("key", ["run", "commit", "manifest_digest"])
def test_rows_with_a_foreign_key_never_count(tmp_path, key):
    listing, args = proof(tmp_path)
    foreign = {"run": "121", "commit": "b" * 40, "manifest_digest": "0" * 64}
    rows = upload(
        tmp_path, 1, *(row(listing, part, **{key: foreign[key]}) for part in listing["parts"])
    )
    assert sorted(output(cli("select", *args, *rows))) == sorted(listing["parts"])
    refused(cli("join", *args, *rows), 1, "missing|unproven")
    current = [row(listing, part, 2) for part in listing["parts"]]
    local = upload(tmp_path, 2, *current)
    receipt = output(cli("join", *args, *rows, *local))
    assert sorted(receipt, key=lambda item: item["part"]) == sorted(
        current, key=lambda item: item["part"]
    )


@pytest.mark.parametrize("damage", ["missing-digest", "unreadable-path", "renamed-archive"])
def test_invalid_or_differently_named_archive_cannot_reuse_green(tmp_path, damage):
    listing = manifest()
    archive = tmp_path / "plugins.tar"
    archive.write_bytes(b"the same archive bytes")
    historical = {"plugins.tar": digest(archive)}
    name = archive.name
    if damage == "missing-digest":
        historical = {}
    elif damage == "unreadable-path":
        archive.unlink()
        archive.mkdir()
    else:
        name = "renamed.tar"
        archive = archive.rename(tmp_path / name)
    archives = {part: {} for part in listing["parts"]}
    archives[PAGE] = {name: str(archive)}
    args = proof_args(tmp_path, listing, archives)
    rows = upload(
        tmp_path,
        1,
        *(
            row(listing, part, archives=historical if part == PAGE else {})
            for part in listing["parts"]
        ),
    )
    assert output(cli("select", *args, *rows)) == [PAGE]
    refused(cli("join", *args, *rows), 1, "missing|digest|archive|unproven")


@pytest.mark.parametrize("defect", ["missing", "extra", "red"])
def test_join_refuses_an_incomplete_or_wrong_current_proof(tmp_path, defect):
    listing, args = proof(tmp_path)
    rows = [row(listing, part) for part in listing["parts"] if part != PAGE]
    if defect == "red":
        rows.append(row(listing, PAGE, result="red"))
    if defect == "extra":
        rows.extend([row(listing, PAGE), row(listing, "fixture-extra")])
    message = {"missing": "missing|unproven", "extra": "extra|unknown", "red": "red|failed"}
    refused(cli("join", *args, *upload(tmp_path, 1, *rows)), 1, message[defect])


def test_join_keeps_each_source_attempt_after_green_red_green(tmp_path):
    listing, args = proof(tmp_path)
    first_rows = [row(listing, part) for part in listing["parts"]]
    first = upload(tmp_path, 1, *first_rows)
    second = upload(tmp_path, 2, row(listing, PAGE, 2, result="red"))
    last_row = row(listing, PAGE, 3)
    third = upload(tmp_path, 3, last_row)
    refused(cli("join", *args, *second, *first), 1, "red|failed")
    assert output(cli("select", *args, *second, *first, *third)) == []
    receipt = output(cli("join", *args, *second, *first, *third))
    assert sorted(receipt, key=lambda item: item["part"]) == sorted(
        [last_row, *(item for item in first_rows if item["part"] != PAGE)],
        key=lambda item: item["part"],
    )


@pytest.mark.parametrize("interrupted", ["torn-row", "before-upload"])
def test_interrupted_attempt_can_be_retried_without_reusing_unproven_parts(tmp_path, interrupted):
    listing, args = proof(tmp_path)
    other = next(part for part in listing["parts"] if part != PAGE)
    first = upload(
        tmp_path, 1, *(row(listing, part) for part in listing["parts"] if part not in {PAGE, other})
    )
    pending = [PAGE, other]
    second = ()
    if interrupted == "torn-row":
        second = upload(tmp_path, 2, row(listing, other, 2))
        with second[1].open("a", encoding="utf-8") as file:
            file.write(json.dumps(row(listing, PAGE, 2))[:-10])
    retry = listing["parts"] if second else pending
    assert sorted(output(cli("select", *args, *first, *second))) == sorted(retry)
    refused(cli("join", *args, *first, *second), 1, "missing|unproven|invalid|malformed|json")
    # The third attempt is a separate producer. Its valid upload repairs the proof set.
    third = upload(tmp_path, 3, *(row(listing, part, 3) for part in retry))
    receipt = output(cli("join", *args, *third, *first))
    assert {item["part"]: item["attempt"] for item in receipt} == {
        part: 3 if part in retry else 1 for part in listing["parts"]
    }


def test_workflow_uploads_rows_for_each_attempt_even_when_a_part_stops():
    steps = jobs()["suites"]["steps"]
    uploads = [
        step
        for step in steps
        if step.get("uses", "").startswith("actions/upload-artifact@")
        and step.get("with", {}).get("name", "").startswith("suite-parts-")
    ]
    assert len(uploads) == 1, "the suite job needs one artifact for its attempt rows"
    for step in uploads:
        assert re.fullmatch(
            r"suite-parts-\$\{\{\s*github\.run_attempt\s*\}\}", step["with"]["name"]
        )
        assert "always()" in step.get("if", "")
        assert step["with"].get("path")
        assert step["with"].get("overwrite") not in {True, "true"}


def test_workflow_routes_pending_parts_through_their_own_entry_points():
    workflow_jobs = jobs()
    steps = workflow_jobs["suites"]["steps"]
    selectors = [
        step
        for step in steps
        if re.search(r"scripts/suite_parts\.py\s+select\b", step.get("run", ""))
    ]
    assert len(selectors) == 1, "workflow needs one pending-part selector"
    selector = selectors[0]
    assert "GITHUB_OUTPUT" in selector["run"]
    assert selector.get("id"), "the selection has no output consumers"
    page = [step for step in steps if re.search(rf"{RUNNER} --only {PAGE}\b", step.get("run", ""))]
    default = [
        step for step in steps if re.search(rf"{RUNNER} --only\s+[\"']?\$", step.get("run", ""))
    ]
    admin = [step for step in steps if f"{MACHINE} admin" in step.get("run", "")]
    assert len(page) == len(default) == 1
    assert admin
    for step in [*page, *default, *admin]:
        assert f"steps.{selector['id']}.outputs." in yaml.safe_dump(step), step.get("name")
        assert not step.get("continue-on-error")
    # An unfiltered Admin loop would always run all entries, even with no pending names.
    assert any("admin:" in yaml.safe_dump(step) for step in admin) or all(
        re.search(rf"{MACHINE} admin\s+[a-z][a-z-]+", step["run"]) for step in admin
    )
    assert workflow_jobs["live-sidecars"]["uses"].endswith("/search-service-conformance.yml")


def test_workflow_always_stops_the_machine_and_enforces_the_join():
    workflow_jobs = jobs()
    (cleanup,) = [
        step
        for step in workflow_jobs["suites"]["steps"]
        if f"{MACHINE} stop" in step.get("run", "")
    ]
    assert "always()" in cleanup.get("if", "")
    joins = [
        (job, step)
        for job in workflow_jobs.values()
        for step in job.get("steps", [])
        if re.search(r"scripts/suite_parts\.py\s+join\b", step.get("run", ""))
    ]
    assert joins, "job has no authoritative join to fail on a red or missing part"
    for job, step in joins:
        assert not job.get("continue-on-error")
        assert not step.get("continue-on-error")
        assert not re.search(r"\|\|\s*(true|:)|set \+e", step["run"])
        if job is not workflow_jobs["suites"]:
            assert "suites" in job.get("needs", [])
