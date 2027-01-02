"""Only the candidate can produce packages. Promotion consumes a pinned inventory."""

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"


def jobs(name):
    return yaml.safe_load((WORKFLOWS / name).read_text())["jobs"]


def test_release_cannot_build():
    dispatch = jobs("release.yml")
    assert (
        dispatch["promote"]["if"]
        == "inputs.version == '0.9.12' && !inputs.winget_refresh && !inputs.prerelease"
    )
    assert dispatch["promote"]["uses"] == "./.github/workflows/release-promote.yml"
    assert (
        dispatch["validate"]["if"] == "${{ !inputs.winget_refresh && inputs.version != '0.9.12' }}"
    )
    assert dispatch["mac-clients"]["needs"] == "validate"
    assert "validate" in dispatch["build"]["needs"]
    assert "if" not in dispatch["build"] and "if" not in dispatch["mac-clients"]
    release = jobs("release-promote.yml")
    assert set(release) == {
        "verify",
        "publish",
        "previous-package-release",
        "package-channels",
        "jetbrains-input",
        "jetbrains-smoke",
        "open-vsx",
        "winget",
        "jetbrains-marketplace",
    }
    assert release["publish"]["needs"] == "verify"
    assert "!inputs.rehearsal" in release["publish"]["if"]
    assert release["publish"]["environment"] == "release"
    assert "environment" not in release["verify"]
    # New executable steps, transitive scripts and reusable build workflows must be reviewed.
    # Pin the complete executable plan, including step env, with and helper contents.
    digest = hashlib.sha256(json.dumps(release, sort_keys=True).encode())
    for name in (
        "verify_promotion.sh",
        "promote_engine_tags.sh",
        "promotion_checksums.py",
        "release_workflow_files.py",
        "release_asset_plan.py",
        "stable_release_channel.sh",
        "messenger_release_gate.py",
    ):
        data = (ROOT / "scripts" / name).read_bytes()
        if (
            sys.platform == "win32"
        ):  # A checkout there may hold CRLF; the pin is of the committed text.
            data = data.replace(b"\r\n", b"\n")
        digest.update(data)
    assert digest.hexdigest() == "8e53dc1cd47de3146c43ff61a1e4a9af4624014ee82ea08fc4578c7c2bd49815"


@pytest.mark.skipif(
    sys.platform == "win32", reason="the promotion job's bash script, run on Linux only"
)
@pytest.mark.parametrize(
    "mutate", ["none", "asset", "manifest", "both", "extra", "wrong-head", "public"]
)
def test_verify_private_draft(tmp_path, mutate):
    head = "b" * 40
    tag = "candidate-0.9.12-" + head[:12]
    fixture = tmp_path / "fixture"
    fixture.mkdir()
    asset = fixture / "client.gz"
    asset.write_bytes(b"packaged client")
    sums = fixture / "SHA256SUMS"
    sums.write_text(f"{hashlib.sha256(asset.read_bytes()).hexdigest()}  client.gz\n")
    proof = hashlib.sha256(sums.read_bytes()).hexdigest()
    if mutate in ("asset", "both"):
        asset.write_bytes(b"changed")
    if mutate in ("manifest", "both"):
        sums.write_text(f"{hashlib.sha256(b'changed').hexdigest()}  client.gz\n")
    if mutate == "extra":
        (fixture / "extra").write_bytes(b"extra")
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\ncase "$2" in\n view) printf "%s" "$METADATA";;\n'
        ' download) cp "$FIXTURE"/* "$7/";;\n *) exit 9;;\nesac\n'
    )
    gh.chmod(0o755)
    metadata = {
        "targetCommitish": "a" * 40 if mutate == "wrong-head" else head,
        "tagName": tag,
        "isDraft": mutate != "public",
    }
    result = subprocess.run(
        ["bash", ROOT / "scripts/verify_promotion.sh", "draft", tmp_path / "download"],
        env={
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "METADATA": json.dumps(metadata),
            "GH_REPO": "test/fixture",
            "RELEASE_VERSION": "0.9.12",
            "PROVEN_SUMS": proof,
            "CANDIDATE_SHA": head,
            "FIXTURE": str(fixture),
        },
        check=False,
    )
    assert (result.returncode == 0) == (mutate == "none")


@pytest.mark.skipif(
    sys.platform == "win32", reason="the promotion job's bash script, run on Linux only"
)
@pytest.mark.parametrize("phase", ["draft", "sealed", "published", "ambiguous", "foreign"])
def test_resume_requires_one_release_at_the_proven_commit(tmp_path, phase):
    head = "b" * 40
    candidate = "candidate-0.9.12-" + head[:12]
    tag = "v0.9.12" if phase == "published" else candidate
    draft = phase != "published"
    assets = tmp_path / "assets"
    assets.mkdir()
    (assets / "cli.gz").write_bytes(b"packaged")
    manifest = f"{hashlib.sha256(b'packaged').hexdigest()}  cli.gz\n".encode()
    (assets / "SHA256SUMS").write_bytes(manifest)
    if phase in ("sealed", "published"):
        (assets / "SHA256SUMS.sig").write_bytes(b"detached")
    listing = {
        "tag_name": tag,
        "draft": draft,
        "target_commitish": "a" * 40 if phase == "foreign" else head,
        "assets": [{"name": f.name} for f in assets.iterdir()],
    }
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\ncase "$*" in\n'
        "  *matching-refs*) exit 0;;\n"
        '  *commits/v0.9.12*) echo "$CANDIDATE_SHA";;\n'
        '  api*) echo "$LISTING";;\n'
        '  "release view"*) echo "$METADATA";;\n'
        '  "release download"*) cp "$FIXTURE"/* "$7/";;\n'
        "  *) exit 99;;\nesac\n"
    )
    gh.chmod(0o755)
    output = tmp_path / "outputs"
    result = subprocess.run(
        ["bash", ROOT / "scripts/verify_promotion.sh", "resume", tmp_path / "download"],
        env={
            **os.environ,
            "PATH": f"{tmp_path}:{os.environ['PATH']}",
            "GH_REPO": "test/fixture",
            "RELEASE_VERSION": "0.9.12",
            "CANDIDATE_SHA": head,
            "PROVEN_SUMS": hashlib.sha256(manifest).hexdigest(),
            "GITHUB_OUTPUT": str(output),
            "FIXTURE": str(assets),
            "LISTING": json.dumps([[listing] * (2 if phase == "ambiguous" else 1)]),
            "METADATA": json.dumps(
                {"targetCommitish": head, "tagName": tag, "isDraft": draft, "isPrerelease": False}
            ),
        },
        check=False,
    )
    if phase in ("foreign", "ambiguous"):
        assert result.returncode != 0
        assert not output.exists()
    else:
        assert result.returncode == 0
        assert output.read_text().strip() == f"phase={phase}"


def test_the_plan_pin_holds_in_a_checkout_with_crlf(tmp_path, monkeypatch):
    """#5088: a Windows checkout can end the hashed helpers with CRLF."""
    (tmp_path / "scripts").mkdir()
    for path in (ROOT / "scripts").iterdir():
        if path.is_file():
            data = path.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
            (tmp_path / "scripts" / path.name).write_bytes(data)
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setitem(globals(), "ROOT", tmp_path)
    test_release_cannot_build()


@pytest.mark.parametrize(
    "name",
    [
        "test_verify_private_draft",
        "test_resume_requires_one_release_at_the_proven_commit",
    ],
)
def test_a_windows_machine_skips_the_linux_promotion_script_tests(monkeypatch, name):
    """#5088: the bash promotion tests skip on Windows even when jq is installed."""
    import runpy
    import shutil

    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(shutil, "which", lambda _cmd: r"C:\Program Files\jq\jq.exe")
    loaded = runpy.run_path(__file__)
    marks = [mark for mark in loaded[name].pytestmark if mark.name == "skipif"]
    assert len(marks) == 1 and marks[0].args == (True,)


_STAGE_GH = """import json, os, shutil, subprocess, sys
from pathlib import Path

state_file = Path(os.environ["GH_STATE_FILE"])
store = state_file.parent / "store"
releases = json.loads(state_file.read_text(encoding="utf-8"))
args = sys.argv[1:]


def emit(payload):
    text = json.dumps(payload)
    if "--jq" in args:
        expr = args[args.index("--jq") + 1]
        sys.exit(subprocess.run(["jq", "-r", expr], input=text, text=True, check=False).returncode)
    print(text)


if args[0] == "api":
    emit(releases)
elif args[:2] == ["release", "view"]:
    positional = [
        a for i, a in enumerate(args[2:], 2)
        if not a.startswith("-") and args[i - 1] not in ("-R", "--repo", "--json", "--jq")
    ]
    found = (
        next((r for r in releases if r["tag_name"] == positional[0]), None)
        if positional
        else next((r for r in releases if not r["draft"]), None)
    )
    if found is None:
        sys.exit(1)
    emit(found)
elif args[:2] == ["release", "create"]:
    tag = args[2]
    if any(r["tag_name"] == tag for r in releases):
        print(f"release {tag} already exists", file=sys.stderr)
        sys.exit(1)
    draft = "--draft" in args
    target = args[args.index("--target") + 1] if "--target" in args else ""
    skip = {"--draft"}
    valued = {"-R", "--repo", "--target", "--title", "--notes-file", "--notes"}
    files, idx = [], 3
    while idx < len(args):
        if args[idx] in valued:
            idx += 2
        elif args[idx] in skip or args[idx].startswith("-"):
            idx += 1
        else:
            files.append(Path(args[idx]))
            idx += 1
    dest = store / tag
    dest.mkdir(parents=True, exist_ok=True)
    for f in files:
        shutil.copy2(f, dest / f.name)
    releases.append({
        "tag_name": tag,
        "tagName": tag,
        "draft": draft,
        "isDraft": draft,
        "target_commitish": target,
        "targetCommitish": target,
        "assets": [{"name": f.name} for f in files],
    })
    state_file.write_text(json.dumps(releases), encoding="utf-8")
elif args[:2] == ["release", "download"]:
    tag = args[2]
    out_dir = Path(args[args.index("-D") + 1]) if "-D" in args else Path.cwd()
    out_dir.mkdir(parents=True, exist_ok=True)
    pattern = args[args.index("-p") + 1] if "-p" in args else None
    for f in (store / tag).iterdir():
        if pattern in (None, f.name):
            shutil.copy2(f, out_dir / f.name)
elif args[:2] == ["release", "delete"]:
    tag = args[2]
    releases = [r for r in releases if r["tag_name"] != tag]
    state_file.write_text(json.dumps(releases), encoding="utf-8")
else:
    sys.exit(99)
"""


def _prepare_stage_attempt(work: Path) -> None:
    builds = work / "builds"
    builds.mkdir(parents=True)
    required = [
        "ragon-glm53-pair-aarch64-unknown-linux-gnu.gz",
        "ragon-rescue-aarch64-unknown-linux-gnu.gz",
        "ragon-rescue-x86_64-unknown-linux-gnu.gz",
        "ragon-sidecars-0.9.12-windows-x86_64.zip",
        "plugins-mirror.tar.zst",
        "ragon-desktop-0.9.12-windows-arm64.files",
        "ragon-desktop-0.9.12-windows-x64.files",
    ]
    for target in ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc"):
        required.extend([f"ragon-rescue-{target}.gz", f"ragon-telemetry-export-{target}.gz"])
    for name in required:
        (builds / name).write_bytes(name.encode("utf-8"))
    rescue = builds / "ragon-rescue-aarch64-unknown-linux-gnu.gz"
    rescue_digest = hashlib.sha256(rescue.read_bytes()).hexdigest()
    (builds / "ragon-aarch64-unknown-linux-gnu.sha256sums").write_text(
        f"{rescue_digest}  {rescue.name}\n", encoding="utf-8"
    )
    (work / "scripts").symlink_to(ROOT / "scripts")
    vectors = work / "ragon-rs" / "vectors"
    vectors.mkdir(parents=True)
    (vectors / "model-registry.json").symlink_to(ROOT / "ragon-rs/vectors/model-registry.json")


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu stage_candidate.sh bash script")
def test_stage_rerun_after_a_failed_attempt_says_how_to_recover(tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    gh = bin_dir / "gh"
    gh.write_text(f"#!{sys.executable}\n{_STAGE_GH}", encoding="utf-8")
    gh.chmod(0o755)
    state_file = tmp_path / "releases.json"
    state_file.write_text(
        json.dumps(
            [
                {
                    "tag_name": "v0.9.11",
                    "tagName": "v0.9.11",
                    "draft": False,
                    "isDraft": False,
                    "target_commitish": "a" * 40,
                    "targetCommitish": "a" * 40,
                    "assets": [{"name": "plugins-mirror.tar.zst"}],
                }
            ]
        ),
        encoding="utf-8",
    )
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "GH_STATE_FILE": str(state_file),
        "GITHUB_REPOSITORY": "test/fixture",
        "GITHUB_SHA": "b" * 40,
        "RELEASE_VERSION": "0.9.12",
    }
    first_dir = tmp_path / "attempt-1"
    _prepare_stage_attempt(first_dir)
    first = subprocess.run(
        ["bash", str(ROOT / "scripts/stage_candidate.sh")],
        cwd=first_dir,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert first.returncode == 0, first.stdout + first.stderr

    second_dir = tmp_path / "attempt-2"
    _prepare_stage_attempt(second_dir)
    rerun = subprocess.run(
        ["bash", str(ROOT / "scripts/stage_candidate.sh")],
        cwd=second_dir,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    said = rerun.stdout + rerun.stderr
    runbook = (ROOT / "docs/dev/release-on-green.md").read_text(encoding="utf-8")
    recovered = rerun.returncode == 0 or ("delete" in said.lower() and "delete" in runbook.lower())
    assert recovered, said


_GH_TOKEN = re.compile(r"\s*(?:(&&|\|\||==|!=|!|\(|\)|,)|'([^']*)'|([A-Za-z_][A-Za-z0-9_.-]*))")


def _tokenize_gh(expr: str) -> list[tuple[str, str]]:
    body = expr.strip()
    if body.startswith("${{") and body.endswith("}}"):
        body = body[3:-2].strip()
    tokens: list[tuple[str, str]] = []
    pos = 0
    while pos < len(body):
        match = _GH_TOKEN.match(body, pos)
        assert match is not None, f"unparsed expression at {body[pos:]!r}"
        op, string, ident = match.groups()
        if op is not None:
            tokens.append(("OP", op))
        elif string is not None:
            tokens.append(("STR", string))
        elif ident is not None:
            tokens.append(("ID", ident))
        pos = match.end()
    return tokens


def _gh_equal(left: object, right: object) -> bool:
    if isinstance(left, str) and isinstance(right, str):
        return left.lower() == right.lower()
    return left == right


def _gh_call(name: str, args: list[object], dep_results: list[str]) -> object:
    handlers = {
        "always": lambda: True,
        "cancelled": lambda: False,
        "failure": lambda: "failure" in dep_results,
        "success": lambda: all(r == "success" for r in dep_results),
        "contains": lambda: str(args[1]).lower() in str(args[0]).lower(),
        "startsWith": lambda: str(args[0]).lower().startswith(str(args[1]).lower()),
    }
    return handlers[name]()


def _gh_atom(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    kind, value = tokens[idx]
    idx += 1
    if kind == "STR":
        return value, idx
    if (kind, value) == ("OP", "("):
        inner, idx = _gh_or(tokens, idx, context, dep_results)
        assert tokens[idx] == ("OP", ")")
        return inner, idx + 1
    if idx < len(tokens) and tokens[idx] == ("OP", "("):
        idx += 1
        call_args: list[object] = []
        while tokens[idx] != ("OP", ")"):
            arg, idx = _gh_or(tokens, idx, context, dep_results)
            call_args.append(arg)
            if tokens[idx] == ("OP", ","):
                idx += 1
        return _gh_call(value, call_args, dep_results), idx + 1
    if value in ("true", "false"):
        return value == "true", idx
    return context.get(value, ""), idx


def _gh_unary(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    if idx < len(tokens) and tokens[idx] == ("OP", "!"):
        val, next_idx = _gh_unary(tokens, idx + 1, context, dep_results)
        return not bool(val), next_idx
    return _gh_atom(tokens, idx, context, dep_results)


def _gh_eq(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    val, idx = _gh_unary(tokens, idx, context, dep_results)
    while idx < len(tokens) and tokens[idx][0] == "OP" and tokens[idx][1] in ("==", "!="):
        op = tokens[idx][1]
        rhs, idx = _gh_unary(tokens, idx + 1, context, dep_results)
        eq = _gh_equal(val, rhs)
        val = eq if op == "==" else not eq
    return val, idx


def _gh_and(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    val, idx = _gh_eq(tokens, idx, context, dep_results)
    while idx < len(tokens) and tokens[idx] == ("OP", "&&"):
        rhs, idx = _gh_eq(tokens, idx + 1, context, dep_results)
        val = rhs if bool(val) else val
    return val, idx


def _gh_or(
    tokens: list[tuple[str, str]], idx: int, context: dict[str, object], dep_results: list[str]
) -> tuple[object, int]:
    val, idx = _gh_and(tokens, idx, context, dep_results)
    while idx < len(tokens) and tokens[idx] == ("OP", "||"):
        rhs, idx = _gh_and(tokens, idx + 1, context, dep_results)
        val = val if bool(val) else rhs
    return val, idx


def _job_should_run(job: dict, dep_outcomes: dict[str, str], inputs: dict[str, object]) -> bool:
    dep_results = list(dep_outcomes.values())
    raw = str(job.get("if", ""))
    if not raw:
        return all(r == "success" for r in dep_results)
    status_funcs = ("always()", "failure()", "cancelled()", "success()")
    if (
        dep_results
        and not any(fn in raw for fn in status_funcs)
        and not all(r == "success" for r in dep_results)
    ):
        return False
    context: dict[str, object] = {
        **{f"inputs.{k}": v for k, v in inputs.items()},
        **{f"needs.{name}.result": outcome for name, outcome in dep_outcomes.items()},
    }
    tokens = _tokenize_gh(raw)
    val, end = _gh_or(tokens, 0, context, dep_results)
    assert end == len(tokens)
    return bool(val)


def _expand_step_env(raw_env: dict[str, object], inputs: dict[str, object]) -> dict[str, str]:
    expanded: dict[str, str] = {}
    for key, raw_val in raw_env.items():
        text = str(raw_val).strip()
        if text.startswith("${{") and text.endswith("}}"):
            expr = text[3:-2].strip()
            if expr.startswith("inputs."):
                val = inputs[expr.removeprefix("inputs.")]
                expanded[key] = str(val).lower() if isinstance(val, bool) else str(val)
                continue
        expanded[key] = text
    return expanded


def _run_job_steps(spec: dict, repo: Path, inputs: dict[str, object]) -> tuple[str, str]:
    assert "uses" not in spec, "reusable workflow job ran instead of failing fast"
    for step in spec.get("steps", []):
        if "run" not in step:
            continue
        step_env = {
            **os.environ,
            "VERSION": "0.9.12",
            "TAG": "v0.9.12",
            **_expand_step_env(step.get("env", {}), inputs),
        }
        done = subprocess.run(
            ["bash", "-eo", "pipefail", "-c", step["run"]],
            cwd=repo,
            env=step_env,
            capture_output=True,
            text=True,
            check=False,
        )
        if done.returncode != 0:
            return "failure", done.stdout + done.stderr
    return "success", ""


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu release.yml bash steps")
def test_prerelease_of_the_promoted_version_fails_with_a_message(tmp_path):
    workflow = yaml.safe_load((WORKFLOWS / "release.yml").read_text(encoding="utf-8"))
    declared = workflow.get("on", workflow.get(True))["workflow_dispatch"]["inputs"]
    inputs = {name: spec.get("default", "") for name, spec in declared.items()}
    inputs.update({"version": "0.9.12", "prerelease": True, "winget_refresh": False})

    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "init", "-q", str(repo)], check=True)

    all_jobs: dict[str, dict] = workflow["jobs"]
    outcomes: dict[str, str] = {}
    messages: list[str] = []
    while len(outcomes) < len(all_jobs):
        for name, spec in all_jobs.items():
            if name in outcomes:
                continue
            needs = spec.get("needs", [])
            deps = [needs] if isinstance(needs, str) else list(needs)
            if any(d not in outcomes for d in deps):
                continue
            if not _job_should_run(spec, {d: outcomes[d] for d in deps}, inputs):
                outcomes[name] = "skipped"
                continue
            outcome, said = _run_job_steps(spec, repo, inputs)
            outcomes[name] = outcome
            if said:
                messages.append(said)

    executed = [name for name, state in outcomes.items() if state != "skipped"]
    assert executed, "every job was skipped"
    assert any(outcomes[name] == "failure" for name in executed), outcomes
    combined = "\n".join(messages)
    assert "0.9.12" in combined
    assert "pre-release" in combined.lower() or "full version" in combined.lower()
    for forbidden in ("promote", "build", "release"):
        assert outcomes[forbidden] == "skipped"


SERVED = ["0.9.12", "0.9.13"]
linux_only = pytest.mark.skipif(sys.platform == "win32", reason="bash release steps, run on Linux")


def program(folder, name, body):
    path = folder / name
    path.write_text("#!/bin/sh\n" + body)
    path.chmod(0o755)


def bash(command, cwd, version, **env):
    return subprocess.run(
        ["bash", *command],
        cwd=cwd,
        env={
            **os.environ,
            "PATH": f"{cwd}:{os.environ['PATH']}",
            "GH_REPO": "dreamference/ragon",
            "RELEASE_VERSION": version,
            "CANDIDATE_SHA": "b" * 40,
            "GITHUB_SHA": "b" * 40,
            "GITHUB_OUTPUT": str(cwd / "outputs"),
            **env,
        },
        capture_output=True,
        text=True,
        check=False,
    )


def step_text(workflow, job, name):
    [found] = [step for step in jobs(workflow)[job]["steps"] if step.get("name") == name]
    return found["run"]


@linux_only
@pytest.mark.parametrize(
    ("response", "api_exit", "allowed"),
    [
        ('{"visibility":"private"}', 0, True),
        ('{"visibility":"public"}', 0, False),
        ('{"visibility":"internal","private":true}', 0, False),
        ('{"private":true}', 0, False),
        ('{"visibility":""}', 0, False),
        ("", 0, False),
        ("invalid JSON", 0, False),
        ('{"visibility":"private"}', 1, False),
    ],
)
def test_candidate_trial_requires_private_repository(tmp_path, response, api_exit, allowed):
    """Run the actual first workflow step with a stand-in for the repository API."""
    candidate = jobs("release-candidate.yml")
    assert next(iter(candidate)) == "identity"
    step = candidate["identity"]["steps"][0]
    assert step.get("id") == "trial-privacy", "The first job lacks a trial privacy check"
    assert step["if"] == "inputs.trial"
    assert step["shell"] == "bash"
    program(
        tmp_path,
        "gh",
        'test "$*" = "api repos/example/product" || exit 9\n'
        'printf "%s" "$REPOSITORY_RESPONSE"\n'
        'exit "$API_EXIT"\n',
    )
    done = bash(
        ["--noprofile", "--norc", "-eo", "pipefail", "-c", step["run"]],
        tmp_path,
        "0.9.13",
        GITHUB_REPOSITORY="example/product",
        REPOSITORY_RESPONSE=response,
        API_EXIT=str(api_exit),
    )
    output = tmp_path / "outputs"
    if allowed:
        assert done.returncode == 0, done.stderr
        assert output.read_text() == "allowed=true\n"
    else:
        assert done.returncode != 0
        assert done.stdout + done.stderr == (
            "Candidate trials can run only in a private rehearsal repository.\n"
        )
        assert not output.exists()


def test_candidate_jobs_require_the_privacy_check_before_building():
    candidate = jobs("release-candidate.yml")
    assert candidate["identity"]["outputs"].get("trial_allowed") == (
        "${{ steps.trial-privacy.outputs.allowed }}"
    )
    for name in candidate.keys() - {"identity"}:
        pending = [name]
        seen = set()
        while pending:
            job_name = pending.pop()
            if job_name in seen:
                continue
            seen.add(job_name)
            job = candidate[job_name]
            assert not re.search(r"\b(?:always|cancelled|failure)\s*\(", job.get("if", ""))
            needs = job.get("needs", [])
            pending.extend([needs] if isinstance(needs, str) else needs)
        assert "identity" in seen, name


@linux_only
@pytest.mark.parametrize(
    ("trial", "result", "proof", "reachable"),
    [
        (True, "success", "true", True),
        (True, "success", "", False),
        (True, "skipped", "true", False),
        (True, "failure", "true", False),
        (True, "cancelled", "true", False),
        (False, "success", "true", False),
    ],
)
def test_candidate_trial_upload_requires_a_passed_privacy_check(
    tmp_path, trial, result, proof, reachable
):
    stage = jobs("release-candidate.yml")["stage-trial"]
    assert "identity" in stage["needs"], "Trial upload does not require the privacy job"
    assert any(
        step.get("uses", "").startswith("actions/upload-artifact@") for step in stage["steps"]
    )
    condition = stage["if"].removeprefix("${{").removesuffix("}}").strip()
    # Evaluate the workflow's equality/conjunction expression with the given job result.
    condition = (
        condition.replace("inputs.trial", '"$TRIAL" == true')
        .replace("needs.identity.result", '"$GATE_RESULT"')
        .replace("needs.identity.outputs.trial_allowed", '"$GATE_PROOF"')
    )
    done = bash(
        ["-c", f"[[ {condition} ]]"],
        tmp_path,
        "0.9.13",
        TRIAL=str(trial).lower(),
        GATE_RESULT=result,
        GATE_PROOF=proof,
    )
    assert done.returncode == (0 if reachable else 1), done.stderr


def test_ordinary_candidate_keeps_the_base_jobs_and_permissions():
    workflow = yaml.safe_load((WORKFLOWS / "release-candidate.yml").read_text())
    candidate = workflow["jobs"]
    del candidate["stage-trial"]
    identity = candidate["identity"]
    if identity["steps"][0].get("id") == "trial-privacy":
        assert identity["steps"].pop(0)["if"] == "inputs.trial"
        del identity["outputs"]["trial_allowed"]
    # Compare every ordinary job, including its needs, permissions and steps, to the base.
    candidate["build"]["with"]["sign"] = candidate_signing(False, "0.9.12")
    steps = candidate["stage"]["steps"]
    candidate["stage"]["steps"] = [
        s
        for s in steps
        if s.get("id") != "signed-plugin" or _job_should_run(s, {}, {"version": "0.9.12"})
    ]
    plan = [workflow["permissions"], candidate]
    digest = hashlib.sha256(json.dumps(plan, sort_keys=True).encode()).hexdigest()
    assert digest == "9902b5e90538ad1790243a2c1691dd3a139497e078a7816bd941a1b401a02fdd"


@linux_only
@pytest.mark.parametrize("version", SERVED)
@pytest.mark.parametrize("phase", ["draft", "published"])
def test_the_same_verifier_serves_a_version(tmp_path, version, phase):
    """#6786: a second version needs no other copy of the release files."""
    tag = f"v{version}" if phase == "published" else f"candidate-{version}-{'b' * 12}"
    assets = tmp_path / "assets"
    assets.mkdir()
    (assets / "cli.gz").write_bytes(b"packaged")
    manifest = f"{hashlib.sha256(b'packaged').hexdigest()}  cli.gz\n".encode()
    (assets / "SHA256SUMS").write_bytes(manifest)
    if phase == "published":
        (assets / "SHA256SUMS.sig").write_bytes(b"detached")
        if version != "0.9.12":
            (assets / "SHA256SUMS.digest").write_text(
                hashlib.sha256(manifest).hexdigest() + "  SHA256SUMS\n"
            )
            (assets / "SHA256SUMS.digest.sig").write_bytes(b"detached digest")
    draft = phase == "draft"
    listing = {
        "tag_name": tag,
        "draft": draft,
        "target_commitish": "b" * 40,
        "assets": [{"name": f.name} for f in assets.iterdir()],
    }
    program(
        tmp_path,
        "gh",
        'case "$*" in\n'
        "  *matching-refs*) ;;\n"
        f"  *commits/v{version}*) echo $CANDIDATE_SHA;;\n"
        '  api*) echo "$LISTING";;\n'
        f'  "release view {tag} "*) echo "$METADATA";;\n'
        f'  "release download {tag} "*) cp assets/* "$7/";;\n'
        "  *) exit 99;;\nesac\n",
    )
    done = bash(
        [ROOT / "scripts/verify_promotion.sh", "resume", "download"],
        tmp_path,
        version,
        PROVEN_SUMS=hashlib.sha256(manifest).hexdigest(),
        LISTING=json.dumps([[listing]]),
        METADATA=json.dumps(
            {"targetCommitish": "b" * 40, "tagName": tag, "isDraft": draft, "isPrerelease": False}
        ),
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tmp_path / "outputs").read_text() == f"phase={phase}\n"


def publish(folder, version, latest):
    """Run the publish step; ``latest`` is the stable channel's release, empty when GitHub fails."""
    program(
        folder,
        "gh",
        'case "$*" in\n'
        '  "api repos/dreamference/ragon/releases/latest "*) [ "$LATEST" ] && echo "$LATEST";;\n'
        '  "release edit "*) echo "$*" > published-as;;\n'
        "  *) exit 99;;\nesac\n",
    )
    (folder / "scripts").symlink_to(ROOT / "scripts", target_is_directory=True)
    text = step_text("release-promote.yml", "publish", "Publish the verified draft")
    return bash(["-e", "-c", text], folder, version, LATEST=latest)


@linux_only
@pytest.mark.parametrize("version", SERVED)
def test_the_same_publish_step_names_a_version(tmp_path, version):
    done = publish(tmp_path, version, "v0.9.11.1")
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tmp_path / "published-as").read_text() == (
        f"release edit candidate-{version}-{'b' * 12} --tag v{version} --target {'b' * 40} "
        f"--title Ragon v{version} --draft=false --latest\n"
    )


@linux_only
@pytest.mark.parametrize(
    ("version", "latest", "flag"),
    [
        ("0.9.13", "v0.9.12", "--latest"),
        ("0.9.10", "v0.9.9", "--latest"),
        ("0.9.12.1", "v0.9.12", "--latest"),
        ("0.9.12", "v0.9.13", "--latest=false"),
        ("0.9.12.1", "v0.9.13", "--latest=false"),
        ("0.9.9", "v0.9.10", "--latest=false"),
    ],
)
def test_an_older_version_never_takes_the_stable_channel(tmp_path, version, latest, flag):
    """#6786: it is published all the same; installs and updates keep the newer release."""
    done = publish(tmp_path, version, latest)
    assert done.returncode == 0, done.stdout + done.stderr
    published = (tmp_path / "published-as").read_text().split()
    assert published[2] == f"candidate-{version}-{'b' * 12}"
    assert "--draft=false" in published
    assert [word for word in published if word.startswith("--latest")] == [flag]


@linux_only
@pytest.mark.parametrize("latest", ["", "nightly"])
def test_an_unknown_stable_release_stops_the_publish_step(tmp_path, latest):
    assert publish(tmp_path, "0.9.13", latest).returncode != 0
    assert not (tmp_path / "published-as").exists()


@linux_only
@pytest.mark.parametrize("version", SERVED)
def test_the_same_engine_step_tags_a_version(tmp_path, version):
    registry = ROOT / "ragon-rs/vectors/model-registry.json"
    engine = json.loads(registry.read_text())["model"]["engines"]["ragon"]
    (tmp_path / "ragon-rs/vectors").mkdir(parents=True)
    (tmp_path / "ragon-rs/vectors/model-registry.json").write_bytes(registry.read_bytes())
    (tmp_path / "published/assets").mkdir(parents=True)
    # The script's own jq filter writes the file it compares with.
    with (tmp_path / "published/assets/engine-images.json").open("w") as out:
        query = ".model.engines.ragon | {engine_commit, images}"
        subprocess.run(["jq", query, registry], stdout=out, check=True)
    hip = engine["images"]["strix-halo-linux"].split("@")[1]
    plain = engine["images"]["gb10"].split("@")[1]
    program(
        tmp_path,
        "skopeo",
        'case "$1" in\n'
        "  login) cat > /dev/null;;\n"  # Unread, the token's printf dies of SIGPIPE now and then.
        '  copy) echo "$7" >> copied;;\n'
        f'  inspect) case "$*" in *ragon-serve-hip:*) echo {hip};; *) echo {plain};; esac;;\n'
        "  manifest-digest) cat;;\nesac\n",
    )
    done = bash(
        [ROOT / "scripts/promote_engine_tags.sh", "publish"],
        tmp_path,
        version,
        GH_TOKEN="none",
        GITHUB_ACTOR="nobody",
        RUNNER_TEMP=str(tmp_path),
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tmp_path / "copied").read_text().split() == [
        f"docker://ghcr.io/dreamference/ragon-serve:{version}",
        f"docker://ghcr.io/dreamference/ragon-serve-hip:{version}",
    ]


@linux_only
@pytest.mark.parametrize("version", SERVED)
def test_the_same_candidate_workflow_identifies_a_version(tmp_path, version):
    """The identity step in a repository whose engine pins are of that version."""
    engine = "c" * 40
    (tmp_path / ".github").mkdir()
    for name in ("macos", "windows"):
        pin = {"version": version, "engine_commit": engine}
        (tmp_path / f".github/release-engine-{name}.json").write_text(json.dumps(pin))
    (tmp_path / ".github/release-advisor-spark.json").write_text(
        json.dumps({"engine_commit": engine})
    )
    (tmp_path / "ragon-rs/vectors").mkdir(parents=True)
    (tmp_path / "ragon-rs/vectors/model-registry.json").write_text(
        json.dumps({"model": {"engines": {"ragon": {"engine_commit": engine}}}})
    )
    program(tmp_path, "git", f"echo '160000 commit {engine}\tragon-engine'\n")
    program(tmp_path, "python3", 'echo "$*" > notes-of\n')
    text = step_text(
        "release-candidate.yml", "identity", "Require final engine pins and release notes"
    )
    done = bash(["-e", "-c", text], tmp_path, version)
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tmp_path / "outputs").read_text() == f"display={version}+g{'b' * 12}\n"
    assert (
        tmp_path / "notes-of"
    ).read_text() == f"scripts/release_notes.py --check-translations {version}\n"


def test_the_workflows_take_the_version_from_their_input():
    for name in ("release-candidate.yml", "release-promote.yml"):
        data = yaml.safe_load((WORKFLOWS / name).read_text())
        assert data["env"]["RELEASE_VERSION"] == "${{ inputs.version }}"
        for trigger in data[True].values():
            assert trigger["inputs"]["version"]["default"] == "0.9.12"  # Runs as before.
        # Input text never becomes part of a script: it arrives in a variable.
        for job in data["jobs"].values():
            assert not [s for s in job.get("steps", []) if "inputs." in s.get("run", "")]
            assert "0.9.12" not in json.dumps(job).replace("inputs.version == '0.9.12'", "")
    promote = jobs("release.yml")["promote"]
    assert promote["with"]["version"] == "${{ inputs.version }}"


@pytest.mark.parametrize("value", ["HEAD", "SUMS"])
def test_each_version_has_its_own_approval(value):
    """0.9.12 reads its variables as before; no other version ever reads those."""
    data = yaml.safe_load((WORKFLOWS / "release-promote.yml").read_text())
    texts = [data["env"]["PROVEN_SUMS"], data["jobs"]["verify"]["steps"][0]["env"]["APPROVED_HEAD"]]
    name = "RELEASE_{0}PROVEN_" + value
    lookup = f"vars[format('{name}', inputs.version == '0.9.12' && '0912_' || '')]"
    assert "${{ " + lookup + " }}" in texts


@linux_only
@pytest.mark.parametrize(
    ("version", "approved", "passes"),
    [
        ("0.9.13", "b" * 40, True),
        ("0.9.13", "", False),
        ("0.9.13", "a" * 40, False),
        ("", "b" * 40, False),
        ("0.9.13-rc.1", "b" * 40, False),
        ("0.9.13 --latest", "b" * 40, False),
    ],
)
def test_promotion_needs_a_version_and_its_approved_head(tmp_path, version, approved, passes):
    text = step_text("release-promote.yml", "verify", "Check destination and proof receipt")
    done = bash(
        ["-e", "-c", text],
        tmp_path,
        version,
        APPROVED_HEAD=approved,
        REHEARSAL="false",
        GITHUB_REF="refs/heads/main",
    )
    assert (done.returncode == 0) == passes


@linux_only
@pytest.mark.parametrize(
    ("macos", "windows", "passes"),
    [("0.9.13", "0.9.13", True), ("0.9.12", "0.9.13", False), ("0.9.13", "0.9.12", False)],
)
def test_promotion_refuses_a_version_the_commit_does_not_pin(tmp_path, macos, windows, passes):
    (tmp_path / ".github").mkdir()
    for name, version in (("macos", macos), ("windows", windows)):
        pin = tmp_path / f".github/release-engine-{name}.json"
        pin.write_text(json.dumps({"version": version}))
    text = step_text(
        "release-promote.yml", "verify", "Require the version the approved commit pins"
    )
    done = bash(["-e", "-c", text], tmp_path, "0.9.13")
    assert (done.returncode == 0) == passes


@linux_only
@pytest.mark.parametrize("version", ["", "0.9", "v0.9.13", "0.9.13\n0.9.12", "0.9.13/x"])
@pytest.mark.parametrize(
    "command",
    [
        ("stage_candidate.sh",),
        ("verify_promotion.sh", "draft", "download"),
        ("promote_engine_tags.sh", "publish"),
    ],
)
def test_the_release_scripts_refuse_a_malformed_version(tmp_path, command, version):
    done = bash(
        [ROOT / "scripts" / command[0], *command[1:]],
        tmp_path,
        version,
        PROVEN_SUMS="0" * 64,
    )
    assert done.returncode != 0
    assert not [p for p in ("payload", "download") if (tmp_path / p).exists()]


def test_stable_publishers_hold_one_lock():
    publishers = {"release.yml": "release", "release-promote.yml": "publish"}
    locks = [jobs(file)[job].get("concurrency") for file, job in publishers.items()]
    assert all(locks) and locks[0] == locks[1]
    assert locks[0]["cancel-in-progress"] is False
    assert "${{" not in locks[0]["group"]
    for file in publishers:
        assert (
            locks[0]["group"]
            != yaml.safe_load((WORKFLOWS / file).read_text())["concurrency"]["group"]
        )


@linux_only
@pytest.mark.parametrize("promotion_first", [False, True])
def test_second_stable_publisher_cannot_move_latest_back(tmp_path, promotion_first):
    """Run both real publish steps against the same release channel."""
    release_steps = jobs("release.yml")["release"]["steps"]
    checkout = next(
        step["with"] for step in release_steps if step.get("with", {}).get("path") == "source"
    )
    for name in checkout["sparse-checkout"].splitlines():
        if (ROOT / name).is_file():
            path = tmp_path / "source" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(ROOT / name)
    (tmp_path / "scripts").symlink_to(ROOT / "scripts", target_is_directory=True)
    (tmp_path / "artifacts").mkdir()
    latest = tmp_path / "latest"
    latest.write_text("v0.9.9\n")
    program(
        tmp_path,
        "gh",
        'case "$1 $2" in\n'
        '  "api repos/example/product/releases/latest") cat latest;;\n'
        '  "release create"|"release edit")\n'
        '    case " $* " in *" --latest=false "*) ;; *) echo "v$VERSION" > latest;; esac\n'
        '    echo "$*" >> published;;\n'
        "  *) exit 99;;\nesac\n",
    )
    ordinary = step_text("release.yml", "release", "Publish GitHub release")
    for expression in ("inputs.prerelease", "inputs.draft"):
        ordinary = ordinary.replace("${{ " + expression + " }}", "false")
    promotion = step_text("release-promote.yml", "publish", "Publish the verified draft")
    newer, older = (
        ((promotion, "0.9.12"), (ordinary, "0.9.11"))
        if promotion_first
        else ((ordinary, "0.9.13"), (promotion, "0.9.12"))
    )
    for source, version in (newer, older):
        done = bash(
            ["-e", "-c", source],
            tmp_path,
            version,
            GITHUB_REPOSITORY="example/product",
            GH_REPO="example/product",
            VERSION=version,
            TAG=f"v{version}",
            SKIP_RELEASE_NOTES="true",
        )
        assert done.returncode == 0, done.stdout + done.stderr
    assert latest.read_text().strip() == f"v{newer[1]}"
    assert "--latest=false" in (tmp_path / "published").read_text().splitlines()[-1]


@linux_only
@pytest.mark.parametrize("latest", ["", "nightly"])
def test_ordinary_stable_publish_stops_without_readable_latest(tmp_path, latest):
    (tmp_path / "source").symlink_to(ROOT, target_is_directory=True)
    (tmp_path / "artifacts").mkdir()
    program(
        tmp_path,
        "gh",
        'case "$1" in api) test -n "$LATEST" && echo "$LATEST";; '
        "release) touch published;; *) exit 99;; esac\n",
    )
    source = step_text("release.yml", "release", "Publish GitHub release")
    for expression in ("inputs.prerelease", "inputs.draft"):
        source = source.replace("${{ " + expression + " }}", "false")
    done = bash(
        ["-e", "-c", source],
        tmp_path,
        "0.9.13",
        VERSION="0.9.13",
        TAG="v0.9.13",
        GITHUB_REPOSITORY="example/product",
        LATEST=latest,
        SKIP_RELEASE_NOTES="true",
    )
    assert done.returncode != 0
    assert not (tmp_path / "published").exists()


@linux_only
def test_ordinary_inventory_uses_the_closest_lower_stable_version(tmp_path):
    (tmp_path / "source").symlink_to(ROOT, target_is_directory=True)
    (tmp_path / "artifacts").mkdir()
    program(
        tmp_path,
        "gh",
        'case "$1 $2" in\n'
        '  "release list"|"api --paginate") printf "%s\\n" v0.9.13 v0.9.12 v0.9.9 v0.9.10;;\n'
        '  "release view") echo "$3" > compared;;\n'
        "  *) exit 99;;\nesac\n",
    )
    program(tmp_path, "python3", "exit 0\n")
    source = step_text("release.yml", "release", "Check the assets against the previous release")
    done = bash(
        ["-e", "-c", source.replace("${{ inputs.allow_fewer_assets }}", "false")],
        tmp_path,
        "0.9.12",
        VERSION="0.9.12",
        GITHUB_REPOSITORY="example/product",
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tmp_path / "compared").read_text().strip() == "v0.9.10"


@linux_only
def test_prerelease_and_draft_keep_their_publish_and_predecessor_rules(tmp_path):
    (tmp_path / "source").symlink_to(ROOT, target_is_directory=True)
    (tmp_path / "artifacts").mkdir()
    program(
        tmp_path,
        "gh",
        'case "$1 $2" in\n'
        '  "release create") echo "$*" >> created;;\n'
        '  "api --paginate") printf "%s\\n" v0.9.13 v0.9.12 v0.9.9 v0.9.10;;\n'
        '  "release view") echo "$3" > compared;;\n'
        "  *) exit 99;;\nesac\n",
    )
    program(tmp_path, "python3", "exit 0\n")
    publish_step = step_text("release.yml", "release", "Publish GitHub release")
    for prerelease, draft, version, expected in (
        ("true", "false", "0.9.13-beta.1", ["--prerelease", "--latest=false"]),
        ("false", "true", "0.9.13", ["--draft"]),
    ):
        source = publish_step.replace("${{ inputs.prerelease }}", prerelease).replace(
            "${{ inputs.draft }}", draft
        )
        done = bash(
            ["-e", "-c", source],
            tmp_path,
            version,
            VERSION=version,
            TAG=f"v{version}",
            GITHUB_REPOSITORY="example/product",
            SKIP_RELEASE_NOTES="true",
        )
        assert done.returncode == 0, done.stdout + done.stderr
        words = (tmp_path / "created").read_text().splitlines()[-1].split()
        assert [
            w for w in words if w in ("--prerelease", "--draft") or w.startswith("--latest")
        ] == expected
    check_step = step_text(
        "release.yml", "release", "Check the assets against the previous release"
    ).replace("${{ inputs.allow_fewer_assets }}", "false")
    done = bash(
        ["-e", "-c", check_step],
        tmp_path,
        "0.9.12-beta.1",
        VERSION="0.9.12-beta.1",
        PRERELEASE="true",
        GITHUB_REPOSITORY="example/product",
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tmp_path / "compared").read_text().strip() == "v0.9.10"


@pytest.fixture
def promotion_runner(tmp_path):
    """Run the workflow shell against a persistent draft and an ephemeral test signing key."""
    (tmp_path / "scripts").symlink_to(ROOT / "scripts")
    signing = tmp_path / "ragon-rs"
    signing.mkdir()
    key = tmp_path / "key"
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], check=True)
    (signing / "release-signing.pub").write_bytes(key.with_suffix(".pub").read_bytes())
    remote = tmp_path / "remote"
    remote.mkdir()
    names = {
        "cli.gz",
        "ragon-engine-0.9.13-windows-gfx1151.zip",
        "ragon-engine-macos-arm64-0.9.13.tar.gz",
        "ragon-sidecars-0.9.13-windows-x86_64.zip",
        "ragon_0.9.13_amd64.deb",
        "ragon_0.9.13_arm64.deb",
    }
    for arch in ("aarch64", "x86_64"):
        names.add(f"ragon-rescue-{arch}-unknown-linux-gnu.gz")
    for target in ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc"):
        names.update(f"ragon-{tool}-{target}.gz" for tool in ("rescue", "telemetry-export"))
    for name in names:
        (remote / name).write_bytes(b"packaged")
    manifest = tmp_path / "manifest"
    subprocess.run(
        [sys.executable, ROOT / "scripts/promotion_checksums.py", "write", remote, manifest],
        check=True,
    )
    (remote / "SHA256SUMS").write_bytes(manifest.read_bytes())
    tag = "candidate-0.9.13-" + "b" * 12
    program(
        tmp_path,
        "gh",
        """
set -eu
case "$1 $2" in
  'release upload')
    shift 3
    for file do
      dest=remote/${file##*/}
      test ! -e "$dest"
      cp "$file" "$dest"
      test "$(ls remote | wc -l)" != "${STOP_AT:-0}" || exit 78
    done;;
  'attestation verify') echo "$3" >> verified; test -s "$3";;
  'release edit')
    case "$4" in
      --tag) test ! -f public; touch public;;
      --notes-file) cp "$5" notes-on-release;;
      *) exit 99;;
    esac;;
  'api repos/example/product/releases/latest') echo v0.9.12;;
  'api repos/example/product/commits/v0.9.13') echo "$CANDIDATE_SHA";;
  'release download') cp remote/* "$7/" ;;
  'release view')
    case "$*" in
      *--jq*.assets*) echo cli.gz;;
      *--json*body*) if test -f notes-on-release; then cat notes-on-release; fi;;
      *) echo "$METADATA";;
    esac;;
  'api --paginate') case "$*" in *matching-refs*) ;; *--slurp*) echo "$LISTING";; *) echo v0.9.12;; esac;;
  *) exit 99;;
esac
""",
    )
    publish = jobs("release-promote.yml")["publish"]["steps"]

    def run(command, **extra):
        draft = not (tmp_path / "public").exists()
        current = tag if draft else "v0.9.13"
        listing = {
            "tag_name": current,
            "target_commitish": "b" * 40,
            "draft": draft,
            "assets": [{"name": p.name} for p in remote.iterdir()],
        }
        return bash(
            ["-ec", command],
            tmp_path,
            "0.9.13",
            GH_REPO="example/product",
            GITHUB_REPOSITORY="example/product",
            VERSION="0.9.13",
            LISTING=json.dumps([[listing]]),
            METADATA=json.dumps(
                {
                    "targetCommitish": "b" * 40,
                    "tagName": current,
                    "isDraft": draft,
                    "isPrerelease": False,
                }
            ),
            RELEASE_SIGNING_KEY=key.read_text(),
            PROVEN_SUMS=hashlib.sha256(manifest.read_bytes()).hexdigest(),
            **extra,
        )

    def step(name, **extra):
        return run(next(s["run"] for s in publish if s.get("name") == name), **extra)

    return run, step


def _assert_promotion_subjects(tmp_path, publish, sums):
    attestation = next(s for s in publish if s.get("name") == "Attest the final candidate")
    assert attestation["uses"] == next(
        s["uses"]
        for s in jobs("release.yml")["release"]["steps"]
        if s.get("name") == "Attest build provenance"
    )
    subjects = tmp_path / attestation["with"]["subject-checksums"]
    hashes = {
        name: digest
        for digest, name in (line.split() for line in subjects.read_text().splitlines())
    }
    for name in sums:
        assert (
            hashes[name] == hashlib.sha256((tmp_path / "candidate" / name).read_bytes()).hexdigest()
        )


@linux_only
@pytest.mark.parametrize("uploaded", [0, 1])
def test_interrupted_digest_publication(tmp_path, uploaded, promotion_runner):
    """Resume with a fresh runner and a draft holding zero or one added asset."""
    run, step = promotion_runner
    publish = jobs("release-promote.yml")["publish"]["steps"]
    remote = tmp_path / "remote"
    for attempt in range(2):
        result = run("bash scripts/verify_promotion.sh resume candidate")
        assert result.returncode == 0, result.stderr
        assert step("Sign missing checksum files").returncode == 0
        result = step("Verify the detached signature against the trusted release key")
        assert result.returncode == 0, result.stderr
        result = step("Verify the signed manifest digest")
        assert result.returncode == 0, result.stderr
        sums = {"SHA256SUMS" + suffix for suffix in ("", ".sig", ".digest", ".digest.sig")}
        _assert_promotion_subjects(tmp_path, publish, sums)
        assert step("Check the assets against the previous release").returncode == 0
        if attempt or uploaded:
            result = step(
                "Upload missing checksum files",
                STOP_AT=str(1 + len(list(remote.iterdir()))) if not attempt else "0",
            )
            assert result.returncode == (0 if attempt else 78), result.stderr
        if not attempt:
            (tmp_path / "candidate").rename(tmp_path / "interrupted")
    assert sums <= {p.name for p in remote.iterdir()}
    assert step("Confirm the attached signature").returncode == 0
    signed_bytes = {p.name: p.read_bytes() for p in remote.iterdir()}
    receipt = "AMD_LINUX_RELEASE_RECEIPT PASS version=0.9.13 head=" + "b" * 40 + " install=ok"
    assert step("Require AMD install proof", AMD_RECEIPT=receipt).returncode == 0
    assert (
        step("Reserve the single attestation or verify the prior one", PHASE="draft").returncode
        == 0
    )
    assert (tmp_path / "outputs").read_text().splitlines()[-1] == "create=true"
    assert step("Publish the verified draft").returncode == 0
    assert step("Verify the published downloads").returncode == 0
    assert run("bash scripts/verify_promotion.sh resume completed").returncode == 0
    assert (tmp_path / "outputs").read_text().splitlines()[-1] == "phase=published"
    assert signed_bytes == {p.name: p.read_bytes() for p in remote.iterdir()}
    assert (
        step("Reserve the single attestation or verify the prior one", PHASE="published").returncode
        == 0
    )
    assert step("Verify the remaining signing files against the prior attestation").returncode == 0
    assert {Path(f).name for f in (tmp_path / "verified").read_text().splitlines()} == sums
    attach = next(s for s in publish if s.get("name") == "Upload missing checksum files")
    assert "steps.receipt.outputs.phase == 'draft'" in attach["if"]
    for index, name in enumerate(sorted(sums)):
        asset = remote / name
        asset.unlink()
        assert run(f"bash scripts/verify_promotion.sh resume incomplete-{index}").returncode != 0
        asset.write_bytes(signed_bytes[name])
    # A changed signature and a changed digest both fail verification before publication.
    signature = tmp_path / "candidate/SHA256SUMS.digest.sig"
    signature.write_bytes(b"invalid")
    assert step("Verify the signed manifest digest").returncode != 0
    signature.write_bytes(signed_bytes[signature.name])
    digest = tmp_path / "candidate/SHA256SUMS.digest"
    digest.write_bytes(b"changed\n")
    assert step("Verify the signed manifest digest").returncode != 0


@linux_only
@pytest.mark.parametrize("receipt", ["valid", "", "version", "head", "failed", "unreadable"])
def test_separate_promotion_requires_exact_amd_install(tmp_path, receipt):
    steps = jobs("release-promote.yml")["publish"]["steps"]
    names = [s.get("name") for s in steps]
    name = "Require AMD install proof"
    assert name in names[: names.index("Publish the verified draft")]
    step = steps[names.index(name)]
    assert step["run"] == step_text("release.yml", "validate", name)
    assert step["env"]["AMD_RECEIPT"] == "${{ vars.AMD_LINUX_RELEASE_RECEIPT }}"
    version, head = "0.9.13", "b" * 40
    good = f"AMD_LINUX_RELEASE_RECEIPT PASS version={version} head={head} install=ok"
    values = {
        "valid": good,
        "": "",
        "version": good.replace(version, "0.9.12"),
        "head": good.replace(head, "0" * 40),
        "failed": good.replace("PASS", "FAIL"),
        "unreadable": "unreadable",
    }
    result = bash(
        ["-ec", step["run"]], tmp_path, version, AMD_RECEIPT=values[receipt], VERSION=version
    )
    assert (result.returncode == 0) == (receipt == "valid")


@linux_only
@pytest.mark.parametrize(
    ("version", "state", "rehearsal", "expected"),
    [
        ("0.9.13", "success", False, True),
        ("0.9.13-beta.1", "success", False, False),
        ("0.9.13", "skipped", False, False),
        ("0.9.13", "failure", False, False),
        ("0.9.13", "cancelled", False, False),
        ("0.9.13", "success", True, False),
        ("0.9.12", "success", False, False),
    ],
)
def test_separate_promotion_package_checks(tmp_path, version, state, rehearsal, expected):
    main = jobs("release.yml")
    promotion = jobs("release-promote.yml")
    previous = promotion["previous-package-release"]
    assert previous["needs"] == "publish"
    assert (
        _job_should_run(previous, {"publish": state}, {"version": version, "rehearsal": rehearsal})
        == expected
    )
    assert previous["steps"] == main["previous-package-release"]["steps"]
    assert promotion["package-channels"] == main["package-channels"]
    program(tmp_path, "gh", "printf '%s\\n' v0.9.9 v0.9.12 v0.9.14")
    done = bash(["-ec", previous["steps"][0]["run"]], tmp_path, version, TAG="v0.9.13")
    assert done.returncode == 0 and (tmp_path / "outputs").read_text().strip() == "version=0.9.12"


@linux_only
@pytest.mark.parametrize(
    "name", ["Check the benchmark entry", "Check the assets against the previous release"]
)
def test_separate_promotion_runs_main_prepublication_checks(tmp_path, name):
    steps = jobs("release-promote.yml")["publish"]["steps"]
    names = [s.get("name") for s in steps]
    assert name in names[: names.index("Publish the verified draft")]
    step = steps[names.index(name)]
    if name == "Check the benchmark entry":
        assert step["run"] == step_text("release.yml", "validate", name)
        (tmp_path / "scripts").mkdir()
        (tmp_path / "scripts/release_benchmark.py").write_text("raise SystemExit(19)\n")
    else:
        (tmp_path / "scripts").symlink_to(ROOT / "scripts")
        (tmp_path / ".github").symlink_to(ROOT / ".github")
        (tmp_path / "candidate/assets").mkdir(parents=True)
        for suffix in ("", ".sig", ".digest", ".digest.sig"):
            (tmp_path / f"candidate/SHA256SUMS{suffix}").write_text("fixture")
        program(
            tmp_path,
            "gh",
            'case "$1" in api) echo v0.9.12;; release) echo omitted.bin;; *) exit 99;; esac',
        )
    result = bash(
        ["-ec", step["run"]],
        tmp_path,
        "0.9.13",
        VERSION="0.9.13",
        GITHUB_REPOSITORY="example/product",
    )
    assert result.returncode != 0
    if name == "Check the assets against the previous release":
        assert "omitted.bin" in result.stdout + result.stderr


@pytest.mark.parametrize("job", ["open-vsx", "jetbrains-marketplace", "winget"])
def test_separate_promotion_runs_stable_publishers(job):
    main = jobs("release.yml")[job]
    new = jobs("release-promote.yml")["jetbrains-input" if job == "jetbrains-marketplace" else job]
    assert new["needs"] == "publish"
    for status in ("success", "failure", "skipped", "cancelled"):
        assert _job_should_run(
            new, {"publish": status}, {"version": "0.9.13", "rehearsal": False}
        ) == (status == "success")
    assert not _job_should_run(new, {"publish": "success"}, {"version": "0.9.12"})
    assert not _job_should_run(new, {"publish": "success"}, {"version": "0.9.13-beta.1"})
    if job == "open-vsx":
        publisher = jobs("ide-extension.yml")["open-vsx"]
        assert new["uses"] == publisher["uses"]
        assert new["with"]["version"] == publisher["with"]["version"]
        assert new["secrets"] == publisher["secrets"]
    elif job == "jetbrains-marketplace":
        assert new["environment"] == "release"
        assert new["permissions"] == {"contents": "read"}
        assert "uses" not in new
    elif "uses" in main:
        assert (new["uses"], new["with"], new["secrets"]) == (
            main["uses"],
            main["with"],
            main["secrets"],
        )
    else:
        generate = next(s for s in main["steps"] if s.get("id") == "winget-manifests")
        assert generate["env"]["WINGET_REFRESH"] == "${{ inputs.winget_refresh }}"
        generate["env"]["WINGET_REFRESH"] = "false"
        assert new["steps"] == main["steps"]


@pytest.mark.parametrize("name", ["Publish Homebrew formula", "Publish Scoop manifest"])
def test_separate_promotion_updates_channels_after_publication(name):
    steps = jobs("release-promote.yml")["publish"]["steps"]
    names = [s.get("name") for s in steps]
    assert name in names[names.index("Verify the published downloads") + 1 :]
    step = steps[names.index(name)]
    assert step["continue-on-error"]
    assert step["run"].replace("scripts/", "source/scripts/") == step_text(
        "release.yml", "release", name
    )


@linux_only
@pytest.mark.parametrize("metadata", [True, None, "false"])
def test_separate_promotion_refuses_prerelease_metadata(tmp_path, metadata):
    """A stable-looking tag cannot turn an actual prerelease into a stable publication."""
    tag = "candidate-0.9.13-" + "b" * 12
    response = {
        "tagName": tag,
        "isDraft": True,
        "targetCommitish": "b" * 40,
        "isPrerelease": metadata,
    }
    program(
        tmp_path,
        "gh",
        'case "$1 $2" in "release view") echo "$METADATA";; '
        '"release download") touch download-attempted; exit 97;; *) exit 99;; esac',
    )
    result = bash(
        [ROOT / "scripts/verify_promotion.sh", "draft", "candidate"],
        tmp_path,
        "0.9.13",
        PROVEN_SUMS="a" * 64,
        METADATA=json.dumps(response),
    )
    assert result.returncode != 0
    assert not (tmp_path / "download-attempted").exists()


def test_standalone_marketplace_permissions_fit_the_legacy_caller():
    caller = jobs("release.yml")["promote"]["permissions"]
    for job in jobs("release-promote.yml").values():
        for scope, right in job.get("permissions", {}).items():
            assert right == "none" or caller.get(scope) in {right, "write"}


def test_legacy_dispatch_keeps_the_base_jobs_rights_and_steps():
    """Compare every job reachable for 0.9.12, including rejection and WinGet refresh."""
    main = jobs("release.yml")
    # These are all the base jobs that can run when validate is skipped for this version.
    names = (
        "reject-promoted-prerelease",
        "promote",
        "previous-package-release",
        "package-channels",
        "winget",
    )
    legacy = {key: main[key] for key in names}
    assert legacy["promote"]["with"].pop("version") == "${{ inputs.version }}"
    plan = json.dumps(legacy, sort_keys=True).encode()
    assert (
        hashlib.sha256(plan).hexdigest()
        == "b6e8f7be3c52a14a5e1d4b08e0ab8713ce4dab892914a348e5fd33e3c802e8b3"
    )
    for job in (
        "validate",
        "mac-clients",
        "advisor-program",
        "build",
        "suites",
        "release",
        "open-vsx",
        "jetbrains-marketplace",
    ):
        assert not _job_should_run(
            main[job],
            dict.fromkeys(
                [main[job]["needs"]]
                if isinstance(main[job].get("needs"), str)
                else main[job].get("needs", []),
                "skipped",
            ),
            {"version": "0.9.12", "prerelease": False, "draft": False, "winget_refresh": False},
        )


def test_legacy_promotion_keeps_the_carried_jobs_rights_and_steps():
    # The carried #6786 plan includes its shared lock, pin check and Latest protection.
    workflow = yaml.safe_load((WORKFLOWS / "release-promote.yml").read_text())
    plan = {key: workflow["jobs"][key] for key in ("verify", "publish")}
    for job in plan.values():
        steps = []
        for step in job["steps"]:
            condition = step.get("if", "")
            if "!(inputs.version == '0.9.12')" in condition:
                continue
            prefix = "${{ inputs.version == '0.9.12' && "
            if condition.startswith(prefix) and condition.endswith(" }}"):
                step["if"] = condition[len(prefix) : -3]
            steps.append(step)
        job["steps"] = steps
    data = json.dumps([workflow["permissions"], plan], sort_keys=True).encode()
    assert (
        hashlib.sha256(data).hexdigest()
        == "a9b9c39c8a6b6b2bbb4085cc16dd23e5603cc3450217e3b6e448ccba1674fd6a"
    )


def candidate_signing(trial, version):
    value = jobs("release-candidate.yml")["build"]["with"]["sign"]
    if isinstance(value, bool):
        return value
    return _job_should_run({"if": value}, {}, {"trial": trial, "version": version})


@pytest.mark.parametrize("trial,version", [(False, "0.9.13"), (True, "0.9.13"), (False, "0.9.12")])
def test_platform_signing_before_the_candidate_is_sealed(trial, version):
    main = jobs("release.yml")["build"]
    assert main["with"]["sign"] is True
    assert candidate_signing(trial, version) is (not trial and version != "0.9.12")
    for child in ("windows", "ragon-clients", "mac-engine", "desktop-mac"):
        assert jobs("release-build.yml")[child]["with"]["sign"] == "${{ inputs.sign }}"


@linux_only
@pytest.mark.parametrize("case", ["approved", "missing", "other-head", "other-version", "changed"])
def test_marketplace_checks_the_separately_approved_signed_zip(tmp_path, case):
    job = jobs("release-promote.yml")["jetbrains-marketplace"]
    assert "uses" not in job, "promotion must consume the approved zip without rebuilding it"
    steps = job["steps"]
    step = next(
        s
        for s in jobs("release-promote.yml")["jetbrains-input"]["steps"]
        if s.get("id") == "approved"
    )
    download = b"signed plugin" if case != "changed" else b"different plugin"
    (tmp_path / "download").write_bytes(download)
    program(
        tmp_path,
        "gh",
        'test "$*" = "release download v0.9.13 --repo dreamference/ragon '
        '--pattern ragon-jetbrains-0.9.13-signed.zip --output plugin-signed.zip" || exit 3\n'
        'cat download > "$9"',
    )
    sha = hashlib.sha256(b"signed plugin").hexdigest()
    version = "0.9.12" if case == "other-version" else "0.9.13"
    head = ("a" if case == "other-head" else "b") * 40
    result = bash(
        ["-ec", step["run"]],
        tmp_path,
        "0.9.13",
        APPROVAL="" if case == "missing" else f"{version} {head} 17 {sha}",
        VERSION="0.9.13",
        TAG="v0.9.13",
    )
    assert (result.returncode == 0) == (case == "approved"), result.stderr
    if case == "approved":
        assert (tmp_path / "plugin-signed.zip").read_bytes() == download
    commands = "\n".join(s.get("run", "") for s in steps)
    assert " verify -in plugin-signed.zip" in commands
    assert 'publish plugin-signed.zip --version "$VERSION" --upload' in commands
    assert " sign -in " not in commands


def test_marketplace_smokes_the_approved_input_on_each_platform_before_upload():
    publish = jobs("release-promote.yml")
    smoke = publish["jetbrains-smoke"]
    main = jobs("jetbrains-plugin.yml")["smoke"]
    assert smoke["strategy"] == main["strategy"]
    assert smoke["runs-on"] == main["runs-on"]
    assert smoke["needs"] == "jetbrains-input"
    assert smoke["if"] == "needs.jetbrains-input.outputs.enabled == 'true'"
    assert publish["jetbrains-marketplace"]["needs"] == ["jetbrains-input", "jetbrains-smoke"]
    for job in (smoke, publish["jetbrains-marketplace"]):
        download = next(s for s in job["steps"] if "download-artifact@" in s.get("uses", ""))
        assert download["with"]["artifact-ids"] == "${{ needs.jetbrains-input.outputs.artifact }}"
    assert smoke["steps"][-1]["run"] == main["steps"][-1]["run"].replace(
        '"dist/ragon-jetbrains-$VERSION.zip"', "plugin-signed.zip"
    )


@linux_only
@pytest.mark.parametrize(
    "case", ["approved", "wrong-bytes", "wrong-head", "wrong-version", "empty"]
)
def test_candidate_collects_only_the_approved_signed_plugin(tmp_path, case):
    candidate = jobs("release-candidate.yml")
    step = next(s for s in candidate["stage"]["steps"] if s.get("id") == "signed-plugin")
    assert step["if"] == "${{ !(inputs.version == '0.9.12') }}"
    assert step not in candidate["stage-trial"]["steps"]
    assert candidate["stage"]["steps"].index(step) < next(
        i
        for i, s in enumerate(candidate["stage"]["steps"])
        if "stage_candidate.sh" in s.get("run", "")
    )
    (tmp_path / "builds").mkdir()
    program(
        tmp_path,
        "gh",
        'test "$*" = "api -H Accept:application/octet-stream '
        'repos/example/product/releases/assets/17" || exit 3\n'
        "printf plugin",
    )
    version = "0.9.12" if case == "wrong-version" else "0.9.13"
    head = ("a" if case == "wrong-head" else "b") * 40
    digest = hashlib.sha256(b"wrong" if case == "wrong-bytes" else b"plugin").hexdigest()
    result = bash(
        ["-ec", step["run"]],
        tmp_path,
        "0.9.13",
        GITHUB_REPOSITORY="example/product",
        APPROVAL="" if case == "empty" else f"{version} {head} 17 {digest}",
    )
    assert (result.returncode == 0) == (case in {"approved", "empty"})
    zip_path = tmp_path / "builds/approved-plugin/ragon-jetbrains-0.9.13-signed.zip"
    assert zip_path.is_file() == (case == "approved")
