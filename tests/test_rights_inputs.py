"""Offline release rights inventory and effective input checks through their commands."""

import hashlib
import json
import os
import subprocess
import sys
import tomllib
from pathlib import Path
from textwrap import dedent

import pytest

ROOT = Path(__file__).resolve().parents[1]
COMMAND = ROOT / "scripts/rights_inputs.py"
READER = ROOT / "scripts/rights_manifest.py"
WORKFLOWS = Path(".github/workflows")
MANIFEST = WORKFLOWS / "release-rights.toml"
REPOSITORY = "example/product"
REF = "refs/heads/stable"
CANARY = "fixture-value-never-print"
MODE = "RELEASE_WORKFLOW_CHECK"
SECRET = "RELEASE_SIGNING_KEY"
ABSENT = object()
REFUSAL = 2

# The real command runs in the child. Audit events fence off services, helpers and file writes.
OFFLINE = r"""
import os
import sys

def refuse_side_effects(event, args):
    if event == "open":
        writing = args[2] & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND)
        if not writing:
            return
    elif event not in {
        "socket.__new__", "socket.getaddrinfo", "socket.gethostbyname",
        "subprocess.Popen", "os.exec", "os.fork", "os.posix_spawn", "os.system",
        "os.mkdir", "os.remove", "os.rename", "os.rmdir", "os.link", "os.symlink",
        "os.truncate", "os.chmod", "os.chown", "os.utime",
    }:
        return
    os.write(2, b"OFFLINE FIXTURE BLOCKED A SIDE EFFECT\n")
    os._exit(97)

sys.addaudithook(refuse_side_effects)
"""

CALLERS = """
name: Fixture release
on: workflow_dispatch
jobs:
  alpha:
    uses: ./.github/workflows/signed.yml
    secrets:
      signing: ${{ secrets.RELEASE_SIGNING_KEY }}
  beta:
    uses: ./.github/workflows/signed.yml
    secrets:
      signing: ${{ secrets.RELEASE_SIGNING_KEY }}
  settings:
    runs-on: ubuntu-latest
    steps:
      - name: Choose workflow check
        env:
          CHECK_MODE: ${{ vars.RELEASE_WORKFLOW_CHECK || 'shadow' }}
        run: printf '%s' "$CHECK_MODE" >/dev/null
  dispatch:
    runs-on: ubuntu-latest
    permissions:
      actions: write
    steps:
      - name: Dispatch docs
        env:
          GH_TOKEN: ${{ github.token }}
        run: gh workflow run docs.yml --ref main
"""

CALLEE = """
name: Fixture signing
on:
  workflow_call:
    secrets:
      signing:
        required: true
jobs:
  sign:
    environment: release
    runs-on: ubuntu-latest
    steps:
      - name: Sign release checksums
        env:
          RELEASE_SIGNING_KEY: ${{ secrets.signing }}
        run: ssh-keygen -Y sign -f "$RELEASE_SIGNING_KEY" -n file SHA256SUMS
"""

DOCS = """
name: Fixture docs
on: workflow_dispatch
jobs:
  view:
    runs-on: ubuntu-latest
    steps: [{run: ':'}]
"""


def right(key, job, step, operation, target, credential, **overrides):
    return {
        "id": key,
        "workflow": "release.yml",
        "job": job,
        "step": step,
        "operation": operation,
        "target": target,
        "credential": credential,
        "environment": "none",
        "grantor": "workflow-maintainer",
        "grant_page": "workflow-permissions",
        "choice": "actions: write",
        "when": "night,candidate,promotion",
        "probe": "dispatch-read",
        "on_absence": "stop",
        "evidence": "dispatchable-workflow",
        "not_tried": "stop",
        "human": False,
        **overrides,
    }


def write_manifest(path, rows):
    entries = ["version = 1"]
    for row in rows:
        entries.append("[[right]]")
        entries.extend(f"{key} = {json.dumps(value)}" for key, value in row.items())
    path.write_text("\n".join(entries) + "\n", encoding="utf-8")


@pytest.fixture
def fixture_repo(tmp_path):
    root = tmp_path / "source"
    workflows = root / WORKFLOWS
    workflows.mkdir(parents=True)
    for name, content in {"release.yml": CALLERS, "signed.yml": CALLEE, "docs.yml": DOCS}.items():
        (workflows / name).write_text(dedent(content), encoding="utf-8")
    rows = [
        right(
            f"{job}-sign",
            job,
            "Sign release checksums",
            "sign-checksums",
            "SHA256SUMS",
            SECRET,
            environment="release",
            grantor="environment-admin",
            grant_page="environment-settings",
            choice="trusted release private key",
            probe="local-signature",
            evidence="verified-signature",
            human=True,
        )
        for job in ("alpha", "beta")
    ]
    rows += [
        right(
            "workflow-mode",
            "settings",
            "Choose workflow check",
            "select-setting",
            MODE,
            MODE,
            grantor="repository-admin",
            grant_page="actions-variables",
            choice="shadow",
            probe="setting",
            evidence="effective-setting",
            human=True,
        ),
        right(
            "docs-dispatch",
            "dispatch",
            "Dispatch docs",
            "dispatch-workflow",
            "docs.yml",
            "GITHUB_TOKEN",
            not_tried="accept",
        ),
    ]
    write_manifest(root / MANIFEST, rows)
    return root, rows


@pytest.fixture(scope="session")
def guard(tmp_path_factory):
    path = tmp_path_factory.mktemp("guard")
    (path / "sitecustomize.py").write_text(OFFLINE, encoding="utf-8")
    result = subprocess.run(
        [sys.executable, "-B", "-c", "import socket; socket.socket()"],
        env={"PYTHONPATH": str(path)},
        capture_output=True,
        timeout=5,
        check=False,
    )
    assert result.returncode == 97
    return path


@pytest.fixture
def cli(tmp_path, guard):

    def invoke(program, *args, status=0, env=None):
        result = subprocess.run(
            [sys.executable, "-B", program, *args],
            cwd=tmp_path,
            env={
                "HOME": str(tmp_path),
                "LANG": "C.UTF-8",
                "PATH": os.defpath,
                "PYTHONPATH": str(guard),
                **(env or {}),
            },
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if result.returncode == REFUSAL and not program.is_file():
            pytest.fail(f"{program.name} is absent at the pinned base")
        assert "OFFLINE FIXTURE BLOCKED" not in result.stderr
        assert CANARY not in result.stdout + result.stderr
        assert "Traceback" not in result.stderr
        assert result.returncode == status
        if program == COMMAND:
            assert not result.stderr
            return json.loads(result.stdout)
        return result

    return invoke


def inventory(cli, root, *, issue=None, manifest=None):
    args = ["inventory", "--root", root]
    if manifest is not None:
        args += ["--manifest", manifest]
    payload = cli(COMMAND, *args, status=REFUSAL if issue else 0)
    assert payload["issues"] == ([issue] if issue else [])


def test_each_active_job_has_its_own_effective_inputs(cli, fixture_repo):
    root, _ = fixture_repo
    inventory(cli, root)
    workflow = root / WORKFLOWS / "release.yml"
    text = workflow.read_text(encoding="utf-8")
    workflow.write_text(
        text.replace(
            "  settings:",
            "  gamma:\n    uses: ./.github/workflows/signed.yml\n"
            "    secrets:\n      signing: ${{ secrets.RELEASE_SIGNING_KEY }}\n  settings:",
        ),
        encoding="utf-8",
    )
    inventory(cli, root, issue="undeclared-right")


@pytest.mark.parametrize(
    ("field", "replacement", "issue"),
    [
        ("remove", "", "undeclared-right"),
        ("add", "", "stale-right"),
        ("target", "other.yml", "right-mismatch"),
        ("operation", "read-workflow", "right-mismatch"),
        ("credential", "OTHER_SIGNING_KEY", "right-mismatch"),
        ("environment", "other", "right-mismatch"),
    ],
)
def test_inventory_agrees_in_both_directions(cli, fixture_repo, field, replacement, issue):
    root, rows = fixture_repo
    if field == "remove":
        rows.pop(1)
    elif field == "add":
        rows.append(dict(rows[0], id="gamma-sign", job="gamma"))
    elif field in {"target", "operation"}:
        rows[3][field] = replacement
    else:
        rows[1][field] = replacement
    write_manifest(root / MANIFEST, rows)
    inventory(cli, root, issue=issue)


@pytest.mark.parametrize(
    ("field", "value", "issue"),
    [
        ("not_tried", "accept", "try-required"),
        ("probe", "unlisted-proof", "unknown-proof"),
        ("evidence", "unlisted-handler", "unknown-proof"),
    ],
)
def test_try_policy_requires_known_evidence(cli, fixture_repo, field, value, issue):
    root, rows = fixture_repo
    row = rows[3] if field == "evidence" else rows[2]
    row[field] = value
    write_manifest(root / MANIFEST, rows)
    inventory(cli, root, issue=issue)


def test_manifest_reader_accepts_full_row_shapes(cli, fixture_repo):
    root, _ = fixture_repo
    source = (ROOT / MANIFEST).read_text(encoding="utf-8")
    manifest = root / MANIFEST
    with manifest.open("a", encoding="utf-8") as stream:
        stream.write("\n[[right]]" + source.split("[[right]]", 1)[1])
    cli(READER, manifest)


def test_repository_workflows_match_default_manifest(cli):
    assert cli(COMMAND, "inventory")["issues"] == []


@pytest.mark.parametrize("image", ["image-write-gb10", "image-write-hip"])
def test_both_existing_hash_tag_puts_must_be_tried(cli, tmp_path, image):
    manifest = tmp_path / "rights.toml"
    rows = tomllib.loads((ROOT / MANIFEST).read_text(encoding="utf-8"))["right"]
    row = next(row for row in rows if row["id"] == image)
    row["not_tried"] = "accept"
    write_manifest(manifest, rows)
    inventory(cli, ROOT, manifest=manifest, issue="try-required")


@pytest.fixture
def check(cli, fixture_repo, tmp_path):
    root, _ = fixture_repo

    def invoke(job, answers, *, status=0, issue=None, change=None, env=None):
        evidence = tmp_path / "answers.json"
        document = {
            "repository": REPOSITORY,
            "ref": REF,
            "workflow": "release.yml",
            "job": job,
            "manifest_sha256": hashlib.sha256((root / MANIFEST).read_bytes()).hexdigest(),
            "answers": answers,
        }
        document.update(change or {})
        evidence.write_text(json.dumps(document), encoding="utf-8")
        args = {
            "root": root,
            "workflow": "release.yml",
            "job": job,
            "repository": REPOSITORY,
            "ref": REF,
            "evidence": evidence,
        }
        argv = [part for key, value in args.items() for part in ("--" + key, value)]
        context = {"GITHUB_REPOSITORY": REPOSITORY, "GITHUB_REF": REF, "GITHUB_JOB": job}
        payload = cli(COMMAND, "check", *argv, status=status, env={**context, **(env or {})})
        assert payload["issues"] == ([issue] if issue else [])
        return payload["rows"]

    return invoke


def result(outcome, cause):
    return {"outcome": outcome, "cause": cause}


def test_one_jobs_green_signature_does_not_cover_another(check):
    answers = {"alpha-sign": {"signature_verified": True}}
    assert check("alpha", answers, env={SECRET: CANARY}) == {
        "alpha-sign": result("green", "verified"),
    }
    assert check("beta", answers, status=1, env={SECRET: CANARY}) == {
        "beta-sign": result("missing", "no-answer"),
    }


@pytest.mark.parametrize(
    ("value", "cause"),
    [
        (ABSENT, "secret-missing"),
        ("", "secret-empty"),
    ],
    ids=["unset", "empty"],
)
def test_secret_input_has_distinct_redacted_failures(check, value, cause):
    env = {} if value is ABSENT else {SECRET: value}
    rows = check("alpha", {"alpha-sign": {"signature_verified": True}}, status=1, env=env)
    assert rows == {"alpha-sign": result("missing", cause)}


def test_a_secret_bound_to_the_wrong_job_is_refused(check):
    rows = check(
        "beta",
        {"beta-sign": {"signature_verified": True}},
        status=REFUSAL,
        issue="wrong-job",
        env={SECRET: CANARY},
        change={"job": "alpha"},
    )
    assert rows == {}


@pytest.mark.parametrize(
    ("setting", "status", "expected"),
    [
        ({}, 0, result("green", "effective-match")),
        ({MODE: "shadow"}, 0, result("green", "effective-match")),
        ({MODE: "enforce"}, 1, result("red", "setting-differs")),
        ({MODE: CANARY + "\n" + CANARY}, 1, result("red", "invalid-setting-input")),
    ],
    ids=["legacy-default", "explicit", "different", "line-break"],
)
def test_setting_compares_effective_choice(check, setting, status, expected):
    rows = check("settings", {}, status=status, env=setting)
    assert rows == {"workflow-mode": expected}


@pytest.mark.parametrize(
    ("answer", "status", "outcome", "cause"),
    [
        ({"dispatchable": True}, 0, "not-tried", "lesser-evidence-passed"),
        ({"dispatchable": False}, 1, "red", "read-denied"),
        (None, 1, "missing", "no-answer"),
    ],
    ids=["accepted-nt", "red-question", "no-answer"],
)
def test_nt_never_turns_a_read_into_a_successful_write(check, answer, status, outcome, cause):
    answers = {"docs-dispatch": answer} if answer is not None else {}
    rows = check("dispatch", answers, status=status)
    assert rows == {"docs-dispatch": result(outcome, cause)}


@pytest.mark.parametrize(
    ("env", "issue"),
    [
        ({"GITHUB_REPOSITORY": "example/fork"}, "wrong-repository"),
        ({"GITHUB_REF": "refs/heads/another"}, "wrong-ref"),
    ],
    ids=["fork", "other-branch"],
)
def test_protected_read_refuses_another_context(check, env, issue):
    answers = {"docs-dispatch": {"dispatchable": True}}
    rows = check("dispatch", answers, status=REFUSAL, issue=issue, env=env)
    assert rows == {}


def test_a_manifest_change_invalidates_prior_read_evidence(check, fixture_repo):
    root, _ = fixture_repo
    manifest = root / MANIFEST
    source = manifest.read_bytes()
    answers = {"docs-dispatch": {"dispatchable": True}}
    assert check("dispatch", answers) == {
        "docs-dispatch": result("not-tried", "lesser-evidence-passed"),
    }
    manifest.write_bytes(source + b"# reviewed inventory revision\n")
    change = {"manifest_sha256": hashlib.sha256(source).hexdigest()}
    rows = check("dispatch", answers, status=REFUSAL, issue="manifest-changed", change=change)
    assert rows == {}
