"""Offline release rights inventory and effective input checks through their commands."""

import hashlib
import json
import os
import re
import shutil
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
RUNS_AS = "GITHUB_WORKFLOW_REF"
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
    # Getting into the environment is a right of its own; these rows stay the last ones.
    rows += [
        right(
            f"{job}-enter",
            job,
            "(job)",
            "enter-environment",
            "release",
            "GITHUB_TOKEN",
            environment="release",
            grantor="environment-admin",
            grant_page="environment-settings",
            choice="deployment branches admit the release refs",
            probe="environment-entry",
            evidence="entered-environment",
            human=True,
        )
        for job in ("alpha", "beta")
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
    return payload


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
    fixture, _ = fixture_repo

    def invoke(job, answers, *, status=0, issue=None, change=None, env=None, root=fixture):  # noqa: PLR0913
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
        context = {
            "GITHUB_REPOSITORY": REPOSITORY,
            "GITHUB_REF": REF,
            "GITHUB_JOB": job,
            RUNS_AS: f"{REPOSITORY}/.github/workflows/release.yml@{REF}",
            **(env or {}),
        }
        context = {name: value for name, value in context.items() if value is not ABSENT}
        payload = cli(COMMAND, "check", *argv, status=status, env=context)
        assert payload["issues"] == ([issue] if issue else [])
        if issue == "ambiguous-job":
            return payload
        return payload["rows"]

    return invoke


def result(outcome, cause):
    return {"outcome": outcome, "cause": cause}


def entered(job):
    """The answer and the outcome of a job that got into its environment."""
    return {f"{job}-enter": {"entered_environment": True}}, {
        f"{job}-enter": result("green", "verified")
    }


def test_one_jobs_green_signature_does_not_cover_another(check):
    answer, outcome = entered("alpha")
    answers = {"alpha-sign": {"signature_verified": True}, **answer}
    assert check("alpha", answers, env={SECRET: CANARY}) == {
        "alpha-sign": result("green", "verified"),
        **outcome,
    }
    env = {SECRET: CANARY}
    assert check("beta", answers, status=REFUSAL, issue="unknown-answer", env=env) == {}
    answer, outcome = entered("beta")
    assert check("beta", answer, status=1, env=env) == {
        "beta-sign": result("missing", "no-answer"),
        **outcome,
    }


def test_a_signature_does_not_cover_the_entry(check):
    answers = {"alpha-sign": {"signature_verified": True}}
    assert check("alpha", answers, status=1, env={SECRET: CANARY}) == {
        "alpha-sign": result("green", "verified"),
        "alpha-enter": result("missing", "no-answer"),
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
    answer, outcome = entered("alpha")
    answers = {"alpha-sign": {"signature_verified": True}, **answer}
    rows = check("alpha", answers, status=1, env=env)
    assert rows == {"alpha-sign": result("missing", cause), **outcome}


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


def edit(root, old, new, name="release.yml"):
    path = root / WORKFLOWS / name
    text = path.read_text(encoding="utf-8")
    assert old in text
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def token_right(key, job, step, operation, target, **overrides):
    """A read of the job's own token, as its row in the list."""
    probe, evidence = {
        "read-contents": ("repository-read", "readable-repository"),
        "read-runs": ("run-read", "readable-run"),
    }[operation]
    shown = {"probe": probe, "evidence": evidence, **overrides}
    return right(key, job, step, operation, target, "GITHUB_TOKEN", **shown)


def artifact_right(key, job, step, **overrides):
    shown = {"probe": "artifact-upload", "evidence": "stored-artifact", **overrides}
    runtime = "ACTIONS_RUNTIME_TOKEN"
    return right(key, job, step, "use-run-artifacts", "run-artifacts", runtime, **shown)


def test_entry_to_an_environment_is_a_right_beside_its_secret(cli, fixture_repo):
    root, rows = fixture_repo
    write_manifest(root / MANIFEST, [r for r in rows if r["operation"] != "enter-environment"])
    inventory(cli, root, issue="undeclared-right")


GRANT = "    permissions:\n      actions: write\n"
CALLED_DISPATCH = """
on: workflow_call
jobs:
  inner:
    runs-on: ubuntu-latest
    permissions:
      actions: write
    steps:
      - name: Dispatch docs
        env:
          GH_TOKEN: ${{ github.token }}
        run: gh workflow run docs.yml --ref main
"""


@pytest.mark.parametrize(
    ("grant", "issue"),
    [
        ("    permissions:\n      actions: read\n", "permission-not-granted"),
        ("    permissions: {}\n", "permission-not-granted"),
        ("", "undeclared-permission"),
    ],
    ids=["read", "nothing", "default"],
)
def test_a_right_needs_the_permission_of_its_job(cli, fixture_repo, grant, issue):
    root, _ = fixture_repo
    edit(root, GRANT, grant)
    place = {"workflow": "release.yml", "job": "dispatch", "step": "Dispatch docs"}
    assert inventory(cli, root, issue=issue)["where"] == [place]


def test_a_called_job_gets_no_more_than_its_callers_default(cli, fixture_repo):
    root, _ = fixture_repo
    (root / WORKFLOWS / "called.yml").write_text(CALLED_DISPATCH, encoding="utf-8")
    text = (root / WORKFLOWS / "release.yml").read_text(encoding="utf-8")
    call = "  dispatch:\n    uses: ./.github/workflows/called.yml\n"
    path = root / WORKFLOWS / "release.yml"
    path.write_text(text.partition("  dispatch:")[0] + call, encoding="utf-8")
    inventory(cli, root, issue="undeclared-permission")
    path.write_text(path.read_text(encoding="utf-8") + GRANT, encoding="utf-8")
    inventory(cli, root)


def test_a_granted_read_that_no_step_uses_is_listed(cli, fixture_repo):
    root, rows = fixture_repo
    edit(root, GRANT, GRANT + "      contents: read\n")
    inventory(cli, root, issue="undeclared-right")
    row = token_right("dispatch-read", "dispatch", "(job)", "read-contents", "repository")
    write_manifest(root / MANIFEST, [*rows, row])
    inventory(cli, root)


CALL = """    uses: ./.github/workflows/signed.yml
    secrets:
      signing: ${{ secrets.RELEASE_SIGNING_KEY }}
"""
CHECKOUT = "      - uses: actions/checkout@v4\n"


def variants(root, *, caller, environment):
    """Let the called job sign only where its caller's variant says so, and check out always."""
    edit(root, "  alpha:\n" + CALL, "  alpha:\n" + CALL + caller)
    edit(root, "  beta:\n" + CALL, "  beta:\n" + CALL + "    with: {armed: true}\n")
    edit(root, "on: workflow_dispatch\n", "on: workflow_dispatch\npermissions: {contents: read}\n")
    inputs = "  workflow_call:\n    inputs:\n      armed: {type: boolean}\n"
    edit(root, "  workflow_call:\n", inputs, name="signed.yml")
    edit(root, "environment: release", "environment: " + environment, name="signed.yml")
    edit(root, "    steps:\n", "    steps:\n" + CHECKOUT, name="signed.yml")


def variant_rows(rows, *bare):
    """The rows of both calls: everything in the environment, and ``bare`` also outside it."""
    extra = [
        token_right(f"{job}-read", job, "actions/checkout", "read-contents", "repository")
        for job in ("alpha", "beta")
    ]
    extra = [dict(row, environment="release") for row in extra]
    extra += [
        token_right(f"{job}-held", job, "(job)", "read-contents", "repository")
        for job in ("settings",)
    ]
    both = [*rows, *extra]
    copies = [r for r in both if r["job"] == "alpha" and r["operation"] in bare]
    return [*both, *(dict(r, id=r["id"] + "-bare", environment="none") for r in copies)]


ARMED = "${{ inputs.armed && 'release' || '' }}"


@pytest.mark.parametrize(
    "caller",
    [
        "    strategy: {matrix: {armed: [true, false]}}\n    with: {armed: '${{ matrix.armed }}'}\n",
        "    strategy: {matrix: {include: [{armed: true}, {armed: false}]}}\n"
        "    with: {armed: '${{ matrix.armed }}'}\n",
        "    with: {armed: '${{ github.ref_name == github.sha }}'}\n",
    ],
    ids=["axis", "include", "known-to-the-run"],
)
def test_each_variant_of_a_job_has_its_own_rows(cli, fixture_repo, caller):
    root, rows = fixture_repo
    variants(root, caller=caller, environment=ARMED)
    write_manifest(root / MANIFEST, variant_rows(rows))
    places = inventory(cli, root, issue="undeclared-right")["where"]
    assert {(place["job"], place["add"]["environment"]) for place in places} == {("alpha", "none")}
    write_manifest(root / MANIFEST, variant_rows(rows, "read-contents", "sign-checksums"))
    inventory(cli, root)


def test_a_variant_that_is_excluded_has_no_rows(cli, fixture_repo):
    root, rows = fixture_repo
    caller = (
        "    strategy: {matrix: {armed: [true, false], exclude: [{armed: false}]}}\n"
        "    with: {armed: '${{ matrix.armed }}'}\n"
    )
    variants(root, caller=caller, environment=ARMED)
    write_manifest(root / MANIFEST, variant_rows(rows))
    inventory(cli, root)


@pytest.mark.parametrize(
    ("matrix", "name"),
    [
        ("'${{ fromJSON(inputs.all) }}'", "matrix.place"),
        ("{place: ['${{ inputs.any }}']}", "matrix.place"),
        ("{place: [{name: release}]}", "matrix.place.name"),
    ],
    ids=["whole", "value", "part"],
)
def test_an_environment_that_cannot_be_worked_out_is_refused_by_name(
    cli, fixture_repo, matrix, name
):
    root, _ = fixture_repo
    place = f"    strategy: {{matrix: {matrix}}}\n    environment: ${{{{ {name} }}}}\n"
    edit(root, "    environment: release\n", place, name="signed.yml")
    payload = inventory(cli, root, issue="unresolved-workflow")
    assert payload["where"] == [{"workflow": "signed.yml", "job": "sign"}]


MSVC = "./codex/.github/actions/setup-msvc-env"
UPLOAD = "{uses: actions/upload-artifact@v4, with: {name: x, path: y}}"


def add_action(root, name, steps, using="composite"):
    folder = root / name
    folder.mkdir(parents=True)
    text = f"name: Fixture\ninputs: {{word: {{default: ''}}}}\nruns: {{using: {using}, steps: {steps}}}\n"
    (folder / "action.yml").write_text(text, encoding="utf-8")


@pytest.mark.parametrize("name", [MSVC, "./.github/actions/pack"])
def test_the_steps_of_a_local_action_belong_to_its_job(cli, fixture_repo, name):
    root, rows = fixture_repo
    edit(root, "    steps:\n", f"    steps:\n      - uses: {name}\n")
    add_action(root, name, f"[{UPLOAD}]")
    inventory(cli, root, issue="undeclared-right")
    write_manifest(root / MANIFEST, [*rows, artifact_right("settings-upload", "settings", name)])
    inventory(cli, root)


@pytest.mark.parametrize(
    ("steps", "using"),
    [
        (None, None),
        ("[{uses: someone/unknown@v1}]", "composite"),
        ("[{run: '${{ inputs.word || github.actor }}', shell: bash}]", "composite"),
        ("[{uses: ./.github/actions/pack}]", "composite"),
        ("[]", "node20"),
    ],
    ids=["absent", "unknown-action", "expression", "itself", "program"],
)
@pytest.mark.parametrize("name", [MSVC, "./.github/actions/pack"])
def test_a_local_action_that_cannot_be_read_is_refused_by_name(
    cli, fixture_repo, name, steps, using
):
    root, _ = fixture_repo
    edit(root, "    steps:\n", f"    steps:\n      - name: Pack\n        uses: {name}\n")
    if steps is not None:
        add_action(root, name, steps.replace("./.github/actions/pack", name), using)
    place = {"workflow": "release.yml", "job": "settings", "step": "Pack"}
    assert inventory(cli, root, issue="unread-action")["where"] == [place]


@pytest.fixture
def product(tmp_path):
    """A copy of the repository's own workflow files and list, to change one thing in."""
    root = tmp_path / "product"
    shutil.copytree(ROOT / WORKFLOWS, root / WORKFLOWS)
    pin = Path("dreamference/runner/codex_branded_builder.py")
    (root / pin).parent.mkdir(parents=True)
    shutil.copy(ROOT / pin, root / pin)
    return root


def test_the_recorded_action_counts_only_at_its_commit(cli, product):
    """The submodule is empty here, as in a release checkout."""
    inventory(cli, product)
    pin = product / "dreamference/runner/codex_branded_builder.py"
    text = pin.read_text(encoding="utf-8")
    start = text.index('"', text.index("CODEX_LOCKFILE_COMMIT: Final")) + 1
    pin.write_text(text[:start] + "0" * 40 + text[start + 40 :], encoding="utf-8")
    place = inventory(cli, product, issue="unread-action")["where"][0]
    assert (place["workflow"], place["job"]) == ("windows.yml", "ragon")


@pytest.mark.parametrize("image", ["image-write-gb10", "image-write-hip"])
def test_both_commands_want_both_image_rows(cli, product, image):
    rows = tomllib.loads((product / MANIFEST).read_text(encoding="utf-8"))["right"]
    write_manifest(product / MANIFEST, [row for row in rows if row["id"] != image])
    cli(READER, product / MANIFEST, status=REFUSAL)
    inventory(cli, product, issue="invalid-inventory")


STEPS = "    steps:\n"
MORE_UPLOAD = f"{STEPS}      - {UPLOAD}\n"
MORE_TOKEN = (
    f"{STEPS}      - env: {{GH_TOKEN: '${{{{ github.token }}}}'}}\n        run: ./publish.sh\n"
)
MORE_KEY = (
    f"{STEPS}      - env: {{K: '${{{{ secrets.RELEASE_SIGNING_KEY }}}}'}}\n        run: ':'\n"
)


@pytest.mark.parametrize(
    ("name", "job", "more"),
    [
        ("adapter-sign.yml", "sign", MORE_UPLOAD),
        ("adapter-sign.yml", "scratch", MORE_KEY),
        ("adapter-sign.yml", "sign", MORE_TOKEN),
        ("forge-mac.yml", "build", MORE_UPLOAD),
        ("forge-mac.yml", "conformance", MORE_TOKEN),
        ("release-dry-run.yml", "gate", MORE_UPLOAD),
        ("release-dry-run.yml", "attest", MORE_UPLOAD),
        ("release-dry-run.yml", "report", f"{STEPS}      - run: gh release create v1\n"),
    ],
)
def test_one_more_use_in_a_job_outside_the_list_is_refused(cli, product, name, job, more):
    inventory(cli, product)
    path = product / WORKFLOWS / name
    before, start, rest = path.read_text(encoding="utf-8").partition(f"\n  {job}:\n")
    assert start and STEPS in rest
    path.write_text(before + start + rest.replace(STEPS, more, 1), encoding="utf-8")
    places = inventory(cli, product, issue="unlisted-workflow")["where"]
    assert [(place["workflow"], place["job"]) for place in places] == [(name, job)]


@pytest.mark.parametrize(
    "asking",
    [ABSENT, "", "docs.yml", "signed.yml", "other-repository", "other-ref"],
)
def test_a_run_of_another_workflow_is_refused(check, asking):
    place = f"{REPOSITORY}/.github/workflows/release.yml@{REF}"
    runs_as = {
        "docs.yml": place.replace("release.yml", "docs.yml"),
        "signed.yml": place.replace("release.yml", "signed.yml"),
        "other-repository": place.replace(REPOSITORY, "example/fork"),
        "other-ref": place + "-2",
    }.get(asking, asking)
    answers = {"docs-dispatch": {"dispatchable": True}}
    env = {RUNS_AS: runs_as}
    rows = check("dispatch", answers, status=REFUSAL, issue="wrong-workflow", env=env)
    assert rows == {}


def test_a_called_job_is_refused_also_under_its_callers_name(check, fixture_repo):
    root, _ = fixture_repo
    edit(root, "  sign:\n", "  alpha:\n", name="signed.yml")
    answers = {"alpha-sign": {"signature_verified": True}}
    refused = check("alpha", answers, status=REFUSAL, issue="ambiguous-job", env={SECRET: CANARY})
    assert refused["rows"] == {}
    assert [place["workflow"] for place in refused["where"]] == ["release.yml", "signed.yml"]


def test_an_answer_read_for_another_workflow_is_refused(check):
    """The run itself is the right one here, so only the evidence can tell."""
    rows = check(
        "dispatch",
        {"docs-dispatch": {"dispatchable": True}},
        status=REFUSAL,
        issue="wrong-workflow",
        change={"workflow": "docs.yml"},
    )
    assert rows == {}


def test_an_answer_that_is_not_of_this_job_is_refused(check):
    good = {"docs-dispatch": {"dispatchable": True}}
    for extra in ("alpha-sign", "no-such-row"):
        answers = {**good, extra: {"signature_verified": True}}
        rows = check("dispatch", answers, status=REFUSAL, issue="unknown-answer")
        assert rows == {}


@pytest.mark.parametrize(
    ("field", "value"),
    [("id", "image-write-gb11"), ("grantor", "workflow-maintainer"), ("when", "night")],
)
def test_both_commands_refuse_the_same_image_row(cli, tmp_path, field, value):
    manifest = tmp_path / "rights.toml"
    rows = tomllib.loads((ROOT / MANIFEST).read_text(encoding="utf-8"))["right"]
    next(row for row in rows if row["id"] == "image-write-gb10")[field] = value
    write_manifest(manifest, rows)
    cli(READER, manifest, status=REFUSAL)
    inventory(cli, ROOT, manifest=manifest, issue="invalid-inventory")


def test_a_right_without_a_row_says_where_and_what_to_add(cli, fixture_repo):
    root, rows = fixture_repo
    write_manifest(root / MANIFEST, [row for row in rows if row["id"] != "docs-dispatch"])
    assert inventory(cli, root, issue="undeclared-right")["where"] == [
        {
            "workflow": "release.yml",
            "job": "dispatch",
            "step": "Dispatch docs",
            "add": {
                "operation": "dispatch-workflow",
                "target": "docs.yml",
                "credential": "GITHUB_TOKEN",
                "environment": "none",
            },
        }
    ]


def add_matrix(root, name, job, matrix):
    """Give a job of the repository a matrix."""
    edit(root, f"\n  {job}:\n", f"\n  {job}:\n    strategy: {{matrix: {matrix}}}\n", name=name)


def test_a_second_run_that_uploads_a_second_file_is_refused(cli, product):
    """One step with two names: the one it has today, and one more."""
    artifact = "forge-unsigned-aarch64-apple-darwin"
    add_matrix(product, "forge-mac.yml", "build", f"{{artifact: [{artifact}, forge-second]}}")
    edit(product, f"name: {artifact}", "name: ${{ matrix.artifact }}", name="forge-mac.yml")
    place = inventory(cli, product, issue="unlisted-workflow")["where"][0]
    assert (place["workflow"], place["job"], place["file"]) == (
        "forge-mac.yml",
        "build",
        "forge-mac.yml",
    )


@pytest.mark.parametrize(
    ("name", "job", "matrix"),
    [
        ("forge-mac.yml", "build", "{include: [{copy: a}, {copy: b}]}"),
        ("forge-mac.yml", "build", "{copy: [a], include: [{copy: b}]}"),
        ("forge-mac.yml", "build", "{copy: [a, b, c], exclude: [{copy: c}]}"),
        ("windows-qa.yml", "report", "{copy: [a, b]}"),
        ("release-rights.yml", "try", "{copy: [a, b]}"),
        ("cla.yml", "cla", "{copy: [a, b]}"),
    ],
    ids=["include", "added", "exclude", "issues", "packages", "contents"],
)
def test_every_run_of_a_job_outside_the_list_counts(cli, product, name, job, matrix):
    add_matrix(product, name, job, matrix)
    places = inventory(cli, product, issue="unlisted-workflow")["where"]
    assert [(place["workflow"], place["job"]) for place in places] == [(name, job)]


@pytest.mark.parametrize(
    ("name", "old", "new", "job", "file"),
    [
        ("release-build.yml", "ha, tr]", "ha, tr, xx]", "release-note-row", "release-build.yml"),
        (
            "release-dry-run.yml",
            "\n  build:\n",
            "\n  build:\n    strategy: {matrix: {copy: [a, b]}}\n",
            "desk-bundles/bundle",
            "desk-bundles.yml",
        ),
        (
            "release-build.yml",
            "      targets: ${{ inputs.client_targets }}",
            '      targets: \'["a","b","c","d"]\'',
            "ragon-clients/build",
            "build-clients.yml",
        ),
    ],
    ids=["inside", "on-the-call", "handed-in"],
)
def test_the_runs_of_a_called_workflow_count(cli, product, name, old, new, job, file):  # noqa: PLR0913
    edit(product, old, new, name=name)
    place = inventory(cli, product, issue="unlisted-workflow")["where"][0]
    assert place["workflow"] == "release-dry-run.yml"
    assert (place["job"], place["file"]) == ("build/" + job, file)


@pytest.mark.parametrize(
    "matrix",
    [
        "'${{ fromJSON(inputs.all) }}'",
        "{copy: '${{ fromJSON(inputs.all) }}'}",
        "{copy: ['${{ inputs.any }}']}",
        "{copy: [a, b], exclude: [{copy: '${{ inputs.any }}'}]}",
        "{copy: [a], include: [{copy: '${{ inputs.any }}'}]}",
        "{include: '${{ fromJSON(inputs.all) }}'}",
    ],
    ids=["whole", "axis", "value", "exclude", "include", "include-list"],
)
def test_a_matrix_that_cannot_be_counted_is_refused_by_name(cli, product, matrix):
    add_matrix(product, "forge-mac.yml", "build", matrix)
    place = inventory(cli, product, issue="unresolved-workflow")["where"]
    assert place == [{"workflow": "forge-mac.yml", "job": "build"}]


def test_a_matrix_that_was_counted_by_hand_counts_only_as_it_was_read(cli, product):
    edit(product, "inputs.version == '0.9.12'", "inputs.version == '0.9.13'", name="windows.yml")
    place = inventory(cli, product, issue="unresolved-workflow")["where"]
    assert place == [{"workflow": "windows.yml", "job": "desktop"}]


DESKTOP = {"workflow": "release-dry-run.yml", "job": "build/desktop", "file": "release-build.yml"}
RUNNER = """desktop_runner:
        description: "Runner for the Linux desktop build"
        type: string
        default: ubuntu-24.04"""


def test_the_runs_follow_the_default_of_the_called_file(cli, product):
    """The Linux desktop job starts a second time only beside a primary leg for arm64."""
    edit(product, RUNNER + "-arm", RUNNER, name="release-build.yml")
    place = inventory(cli, product, issue="unlisted-workflow")["where"][0]
    assert DESKTOP.items() <= place.items()
    assert (place["listed"], place["found"]) == ("2", "1")


def test_the_runs_follow_the_default_back_up(cli, product, tmp_path):
    """The way back, with a copy of the command whose list expects the one leg."""
    command = tmp_path / "one-leg" / COMMAND.name
    command.parent.mkdir()
    shutil.copy(READER, command.parent)
    before, mark, after = COMMAND.read_text(encoding="utf-8").partition('"build/desktop": (')
    line, end, rest = after.partition(")")
    halved = re.sub(r"\bx(\d+)\b", lambda number: f"x{int(number[1]) // 2}", line)
    command.write_text(before + mark + halved + end + rest, encoding="utf-8")
    args = ["inventory", "--root", product, "--manifest", ROOT / MANIFEST]
    edit(product, RUNNER + "-arm", RUNNER, name="release-build.yml")
    cli(command, *args)
    edit(product, RUNNER, RUNNER + "-arm", name="release-build.yml")
    refused = json.loads(cli(command, *args, status=REFUSAL).stdout)
    assert refused["issues"] == ["unlisted-workflow"]
    place = refused["where"][0]
    assert DESKTOP.items() <= place.items()
    assert (place["listed"], place["found"]) == ("1", "2")


def refused_runs(cli, root, workflow, job):
    """The command names the file and the job whose runs it cannot work out."""
    place = inventory(cli, root, issue="unresolved-workflow")["where"]
    assert place == [{"workflow": workflow, "job": job}]


@pytest.mark.parametrize(
    "line",
    ["desktop_runner: ubuntu-24.04", "Desktop_Runner: ubuntu-24.04", "build_clients: false"],
    ids=["runner", "other-case", "switch"],
)
def test_the_runs_follow_what_the_caller_hands_in(cli, product, line):
    edit(product, "      build_clients: true\n", "", name="release-dry-run.yml")
    both = f"      {line}\n" + ("" if "clients" in line else "      build_clients: true\n")
    edit(product, "      build_desk: true\n", both, name="release-dry-run.yml")
    place = inventory(cli, product, issue="unlisted-workflow")["where"][0]
    assert DESKTOP.items() <= place.items()
    assert (place["listed"], place["found"]) == ("2", "1")


def test_a_word_handed_in_for_a_switch_settles_nothing(cli, product):
    """The run turns the word into a switch or fails; neither is worked out here."""
    edit(product, "build_clients: true", "build_clients: 'true'", name="release-dry-run.yml")
    refused_runs(cli, product, "release-build.yml", "desktop")


@pytest.mark.parametrize("more", ["surplus: a", "Build_Clients: true"], ids=["unknown", "twice"])
def test_an_input_without_one_meaning_refuses_at_its_call(cli, product, more):
    one = "      build_clients: true\n"
    edit(product, one, f"{one}      {more}\n", name="release-dry-run.yml")
    refused_runs(cli, product, "release-dry-run.yml", "build")


def test_a_run_left_out_by_no_object_refuses(cli, product):
    matrix = "\n  build:\n    strategy: {matrix: {copy: [a, b], exclude: [a]}}\n"
    edit(product, "\n  build:\n", matrix, name="forge-mac.yml")
    refused_runs(cli, product, "forge-mac.yml", "build")


ONE, TWO = """'[{"copy":"a"}]'""", """'[{"copy":"a"},{"copy":"b"}]'"""


def listed_by(root, expression, before=None):
    """Let an expression make the list of runs of a job that runs once today."""
    path = root / WORKFLOWS / "forge-mac.yml"
    text = path.read_text(encoding="utf-8")
    matrix = "    strategy:\n      matrix:\n        include: ${{ %s }}\n"
    if before is None:
        text = text.replace("\n  build:\n", "\n  build:\n" + matrix % expression, 1)
    else:
        assert matrix % before in text
        text = text.replace(matrix % before, matrix % expression, 1)
    path.write_text(text, encoding="utf-8")


@pytest.mark.parametrize(
    "unsettled",
    [
        f"fromJSON(needs.a.outputs.b && {ONE} || {ONE})",
        f"fromJSON(vars.ANY == 'a' && {ONE} || {ONE})",
        f"fromJSON(inputs.sign && {ONE} || {ONE})",
        f"fromJSON(inputs.absent == '' && {ONE} || {ONE})",
        f"fromJSON('a' == true && {ONE} || {ONE})",
        f"fromJSON(contains('ab', 'a') && {ONE} || {ONE})",
        f"fromJSON(format('{{1}}', {ONE}))",
        f"fromJSON({ONE}) extra",
        f"fromJSON({ONE}",
        "fromJSON('[')",
        "fromJSON('[]')",
        "fromJSON('[1]')",
        """fromJSON('{"copy":"a"}')""",
        ONE,
    ],
)
def test_only_a_list_that_the_inputs_settle_has_a_number(cli, product, unsettled):
    """One run by an expression that is settled; then one that is not, for the same job."""
    settled = f"fromJSON(('a' != 'A' || !true) && {TWO} || format('{{0}}', {ONE}))"
    listed_by(product, settled)
    inventory(cli, product)
    listed_by(product, unsettled, before=settled)
    refused_runs(cli, product, "forge-mac.yml", "build")


NOTHING_LEFT = [
    "{copy: [a, b], exclude: [{copy: a}, {copy: b}]}",
    """{copy: [a, b], exclude: "${{ fromJSON('[{\\"copy\\":\\"a\\"},{\\"copy\\":\\"b\\"}]') }}"}""",
    "{copy: [a, b], kind: [c, d], exclude: [{copy: a}, {kind: c}, {copy: b, kind: d}]}",
    """{copy: [a, b], kind: [c], exclude: "${{ fromJSON('[{\\"kind\\":\\"c\\"}]') }}"}""",
    "{exclude: []}",
    "{}",
]


@pytest.mark.parametrize(
    "matrix",
    NOTHING_LEFT,
    ids=["one-axis", "one-axis-computed", "two-axes", "two-axes-computed", "no-axis", "nothing"],
)
def test_a_matrix_that_leaves_no_run_has_no_number(cli, product, matrix):
    """No run is made up in the place of the last one that is left out."""
    add_matrix(product, "forge-mac.yml", "build", matrix)
    refused_runs(cli, product, "forge-mac.yml", "build")


def test_a_run_that_is_added_after_all_are_left_out_counts(cli, product):
    bare = "{copy: [a, b], exclude: [{copy: a}, {copy: b}]}"
    added = bare[:-1] + ", include: [{copy: c}]}"
    add_matrix(product, "forge-mac.yml", "build", added)
    inventory(cli, product)
    edit(product, added, bare, name="forge-mac.yml")
    refused_runs(cli, product, "forge-mac.yml", "build")


@pytest.mark.parametrize(
    "rest",
    [
        "||",
        "|| 'a' &&",
        "|| 'a' ==",
        "|| 'a' !=",
        "|| !",
        "|| && || 'a'",
        "|| )",
        "|| ())",
        "|| format('a',))",
        "|| ,",
        "|| extra",
        "|| inputs.",
    ],
)
def test_a_text_that_lacks_a_part_has_no_number(cli, product, rest):
    """A name without a value may stand on the side that is not used; a part may not be missing."""
    whole = f"fromJSON({ONE}) || inputs.absent"
    listed_by(product, whole)
    inventory(cli, product)
    listed_by(product, f"fromJSON({ONE}) {rest}", before=whole)
    refused_runs(cli, product, "forge-mac.yml", "build")


@pytest.mark.parametrize(
    "rest", ["|| ()", "|| format('a',)", "|| format()", "|| 'a' extra", "|| || 'a'"]
)
def test_a_text_that_was_refused_before_stays_refused(cli, product, rest):
    listed_by(product, f"fromJSON({ONE}) {rest}")
    refused_runs(cli, product, "forge-mac.yml", "build")


def test_a_text_handed_in_that_lacks_a_part_settles_nothing(cli, product):
    one = "      build_clients: true\n"
    runner = "      desktop_runner: ${{ 'ubuntu-24.04-arm' || }}\n"
    edit(product, one, one + runner, name="release-dry-run.yml")
    refused_runs(cli, product, "release-build.yml", "desktop")


def test_an_input_that_must_be_handed_in_has_no_value_without_it(cli, product):
    edit(product, RUNNER, RUNNER + "-arm\n        required: true\n#", name="release-build.yml")
    refused_runs(cli, product, "release-build.yml", "desktop")


def test_the_event_settles_a_list_only_where_there_is_one(cli, product):
    by_event = f"fromJSON(github.event_name == 'workflow_dispatch' && {ONE} || {TWO})"
    other = by_event.replace("==", "!=")
    listed_by(product, by_event)
    inventory(cli, product)
    listed_by(product, other, before=by_event)
    place = inventory(cli, product, issue="unlisted-workflow")["where"][0]
    assert (place["job"], place["listed"], place["found"]) == ("build", "1", "2")
    listed_by(product, by_event, before=other)
    edit(product, "\non:\n", "\non:\n  push:\n", name="forge-mac.yml")
    refused_runs(cli, product, "forge-mac.yml", "build")


MADE = "version: ${{ needs.gate.outputs.version }}"


def test_a_version_that_is_written_down_settles_the_windows_apps(cli, product):
    edit(product, MADE, "version: '0.9.12'", name="release-dry-run.yml")
    place = inventory(cli, product, issue="unlisted-workflow")["where"][0]
    assert (place["job"], place["file"]) == ("build/windows/desktop", "windows.yml")
    assert (place["listed"], place["found"]) == ("2", "1")


WINDOWS_CALL = """windows.yml
    with:
      display_version: ${{ inputs.display_version }}
      sign: """


@pytest.mark.parametrize(
    ("name", "old", "new"),
    [
        ("release-build.yml", WINDOWS_CALL + "${{ inputs.sign }}", WINDOWS_CALL + "false"),
        ("release-dry-run.yml", MADE, MADE.replace(" }}", " || 'a' }}")),
        ("release-dry-run.yml", "inputs.windows_x64_runner || 'box'", "'box'"),
        ("release-dry-run.yml", "version=$base-dev.$GITHUB_RUN_NUMBER", "version=$base"),
        ("release-dry-run.yml", "${{ steps.check.outputs.version }}", "0.9.12"),
        (
            "windows.yml",
            "  workflow_call:\n    inputs:\n",
            "  workflow_call:\n    inputs:\n      more: {type: string}\n",
        ),
        ("windows.yml", "inputs.version == '0.9.12'", "inputs.version ==  '0.9.12'"),
    ],
    ids=["call", "version", "other-input", "script", "output", "new-input", "blank"],
)
def test_the_windows_apps_count_only_by_the_call_that_was_read(cli, product, name, old, new):
    """What an earlier job says settles nothing, so each part that was read is held."""
    edit(product, old, new, name=name)
    refused_runs(cli, product, "windows.yml", "desktop")


def test_an_effect_that_moves_to_another_run_keeps_the_sum(cli, product):
    """The named limit: which run has the one upload is not seen, only that there is one."""
    both = "{copy: [a, b]}"
    add_matrix(product, "forge-mac.yml", "build", both)
    inventory(cli, product, issue="unlisted-workflow")
    for left_out in "ba":
        one = f"{{copy: [a, b], exclude: [{{copy: {left_out}}}]}}"
        edit(product, f"matrix: {both}", f"matrix: {one}", name="forge-mac.yml")
        inventory(cli, product)
        both = one


ANSWER = {"docs-dispatch": {"dispatchable": True}}
MIDDLE = """
on:
  workflow_call:
    secrets: {signing: {required: true}}
jobs:
  inner:
    uses: ./.github/workflows/signed.yml
    secrets: {signing: '${{ secrets.signing }}'}
"""


def both_places(payload, *files, job="dispatch"):
    """Each place is named, with what to do about it."""
    assert [(place["workflow"], place["job"]) for place in payload["where"]] == [
        (file, job) for file in files
    ]
    assert all("rename one" in place["do"] for place in payload["where"])


@pytest.mark.parametrize("deep", [False, True], ids=["called", "two-calls-deep"])
def test_a_direct_job_with_the_name_of_a_called_one_is_refused(cli, check, fixture_repo, deep):
    root, _ = fixture_repo
    edit(root, "  sign:\n", "  dispatch:\n", name="signed.yml")
    if deep:
        (root / WORKFLOWS / "middle.yml").write_text(MIDDLE, encoding="utf-8")
        for _ in range(2):
            edit(root, "./.github/workflows/signed.yml", "./.github/workflows/middle.yml")
    refused = check("dispatch", ANSWER, status=REFUSAL, issue="ambiguous-job")
    assert refused["rows"] == {}
    both_places(refused, "release.yml", "signed.yml")
    both_places(inventory(cli, root, issue="ambiguous-job"), "release.yml", "signed.yml")


def test_a_name_in_workflows_that_no_entry_has_in_common_is_not_shared(cli, check, fixture_repo):
    root, _ = fixture_repo
    called = root / WORKFLOWS / "called.yml"
    called.write_text("on: workflow_call\njobs: {dispatch: {steps: [{run: ':'}]}}\n")
    call = "  more:\n    uses: ./.github/workflows/called.yml\n"
    edit(root, "  dispatch:\n", call + "  dispatch:\n")
    check("dispatch", ANSWER, status=REFUSAL, issue="ambiguous-job")
    edit(root, call, "")
    edit(root, "jobs:\n", "jobs:\n" + call, name="docs.yml")
    inventory(cli, root)
    assert check("dispatch", ANSWER) == {
        "docs-dispatch": result("not-tried", "lesser-evidence-passed")
    }


def test_the_names_shared_today_are_notes_and_refused_at_run_time(cli, check, product):
    """No workflow file is renamed here, so the list passes and says so."""
    notes = inventory(cli, product)["notes"]
    shared = [n["workflow"] for n in notes if (n["entry"], n["job"]) == ("release.yml", "winget")]
    assert shared == ["package-channels.yml", "release.yml"]
    refused = check("winget", {}, status=REFUSAL, issue="ambiguous-job", root=product)
    both_places(refused, *shared, job="winget")
    one_more = "\njobs:\n  winget: {permissions: {}, steps: [{run: ':'}]}\n"
    edit(product, "\njobs:\n", one_more, name="desk-bundles.yml")
    inventory(cli, product, issue="ambiguous-job")
